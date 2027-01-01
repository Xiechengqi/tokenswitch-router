use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use bytes::Bytes;
use http::{HeaderValue, Method, Request, StatusCode, Version, header};
use http_body::{Body as HttpBody, Frame, SizeHint};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use hyper_util::server::conn::auto::Builder;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tower::Service;

use crate::fd::{AcceptBackoff, ListenerOperation};
use crate::metrics::MetricsRegistry;
use crate::shutdown;

const KEEP_ALIVE_IDLE: Duration = Duration::from_secs(60);

// Bound discarded HTTP/1 uploads by remaining bytes, silence between frames,
// total time and concurrent readers across all connections. Never queue a reply.
const DRAIN_BYTES: usize = 64 * 1024 * 1024;
const DRAIN_IDLE: Duration = Duration::from_secs(5);
const DRAIN_TOTAL: Duration = Duration::from_secs(30);
static DRAIN_SLOTS: Semaphore = Semaphore::const_new(256);

pub fn connection_budget(soft_limit: u64, ceiling: usize) -> usize {
    // Other sockets (including both ends of loopback forwards), databases and
    // process overhead share RLIMIT_NOFILE with the public listener.
    ceiling
        .min(usize::try_from(soft_limit / 2).unwrap_or(usize::MAX))
        .max(1)
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpConnectionStatus {
    pub limit: usize,
    pub idle: usize,
    pub active: usize,
    pub upgraded: usize,
    pub idle_closed_total: u64,
}

#[derive(Default, Debug)]
pub struct HttpConnectionMetrics(Mutex<HttpConnectionStatus>);

impl HttpConnectionMetrics {
    pub fn snapshot(&self) -> HttpConnectionStatus {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn update(&self, change: impl FnOnce(&mut HttpConnectionStatus)) {
        change(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

#[derive(Clone, Copy)]
enum Usage {
    Idle(Instant),
    Active(usize),
    Upgraded,
    Closed,
}

impl Usage {
    fn gauge(self, metrics: &mut HttpConnectionStatus) -> Option<&mut usize> {
        match self {
            Self::Idle(_) => Some(&mut metrics.idle),
            Self::Active(_) => Some(&mut metrics.active),
            Self::Upgraded => Some(&mut metrics.upgraded),
            Self::Closed => None,
        }
    }
}

struct Connection {
    activity: Arc<Activity>,
    _slot: OwnedSemaphorePermit,
}

struct Activity {
    usage: watch::Sender<Usage>,
    metrics: Arc<HttpConnectionMetrics>,
    http1: AtomicBool,
    flushing: Mutex<Option<Arc<shutdown::Request>>>,
}

impl Connection {
    fn new(metrics: Arc<HttpConnectionMetrics>, slot: OwnedSemaphorePermit) -> Self {
        let (usage, _) = watch::channel(Usage::Idle(Instant::now()));
        metrics.update(|s| s.idle += 1);
        Self {
            activity: Arc::new(Activity {
                usage,
                metrics,
                http1: AtomicBool::new(false),
                flushing: Mutex::default(),
            }),
            _slot: slot,
        }
    }
}

impl Activity {
    fn change(&self, next: impl FnOnce(Usage) -> Usage) {
        self.usage.send_if_modified(|state| {
            let previous = *state;
            if matches!(previous, Usage::Closed) {
                return false;
            }
            *state = next(previous);
            let changed = std::mem::discriminant(state) != std::mem::discriminant(&previous);
            if changed {
                self.metrics.update(|s| {
                    if let Some(count) = previous.gauge(s) {
                        *count -= 1;
                    }
                    if let Some(count) = state.gauge(s) {
                        *count += 1;
                    }
                });
            }
            changed
        });
    }

    fn start(self: &Arc<Self>, upload: Upload) -> Arc<RequestActivity> {
        self.change(|state| match state {
            Usage::Idle(_) => Usage::Active(1),
            Usage::Active(n) => Usage::Active(n + 1),
            Usage::Upgraded | Usage::Closed => state,
        });
        Arc::new(RequestActivity {
            connection: self.clone(),
            upload: Mutex::new(upload),
        })
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.activity.change(|_| Usage::Closed);
    }
}

struct RequestActivity {
    connection: Arc<Activity>,
    upload: Mutex<Upload>,
}

// Only a dropped HTTP/1 upload can hand its body back before the reply.
// Taking the slot also disables handoff by a late streaming task.
enum Upload {
    Reading { expect_continue: bool },
    Drain(Body),
    Close,
    Done,
}

/// Hyper runs multiplexed streams and CONNECT upgrade bridges on its executor.
/// A CONNECT stream can outlive both HTTP bodies without taking over the TCP socket.
#[derive(Clone)]
struct Http2Executor(Arc<Activity>, shutdown::Connection);

impl<F> hyper::rt::Executor<F> for Http2Executor
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    fn execute(&self, future: F) {
        let activity = self.0.start(Upload::Done);
        tokio::spawn(self.1.stream(async move {
            let _activity = activity;
            future.await;
        }));
    }
}

impl Drop for RequestActivity {
    fn drop(&mut self) {
        self.connection.change(|state| match state {
            Usage::Active(1) => Usage::Idle(Instant::now()),
            Usage::Active(n) => Usage::Active(n - 1),
            _ => state,
        });
    }
}

impl RequestActivity {
    fn track(self: &Arc<Self>, body: Body) -> Body {
        if body.is_end_stream() {
            return body;
        }
        Body::new(TrackedBody {
            body,
            activity: Some(self.clone()),
            polled: false,
        })
    }
}

/// Keep both upload and response streams active until EOF, error or cancellation.
/// Poll the original body directly to preserve trailers, backpressure and size hints.
struct TrackedBody {
    body: Body,
    activity: Option<Arc<RequestActivity>>,
    polled: bool,
}

impl Drop for TrackedBody {
    fn drop(&mut self) {
        if let Some(activity) = &self.activity {
            let mut upload = activity.upload.lock().unwrap();
            if let Upload::Reading { expect_continue } = *upload {
                *upload = if expect_continue && !self.polled {
                    // Polling Incoming would ask the peer to start uploading.
                    Upload::Close
                } else {
                    Upload::Drain(std::mem::take(&mut self.body))
                };
            }
        }
    }
}

impl HttpBody for TrackedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.polled = true;
        let frame = Pin::new(&mut self.body).poll_frame(cx);
        if matches!(frame, Poll::Ready(None | Some(Err(_)))) || self.body.is_end_stream() {
            self.activity.take();
        }
        frame
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

// Hyper can close the read side after a single unsuccessful drain poll. Finish
// the upload first so a still-writing proxy doesn't lose our response to a reset.
async fn drain_upload(mut body: Body, mut remaining: usize) -> bool {
    let Ok(_slot) = DRAIN_SLOTS.try_acquire() else {
        return false;
    };
    let deadline = Instant::now() + DRAIN_TOTAL;
    while !body.is_end_stream() {
        let next = deadline.min(Instant::now() + DRAIN_IDLE);
        let frame = tokio::select! {
            biased;
            _ = tokio::time::sleep_until(next) => return false,
            frame = body.frame() => frame,
        };
        match frame {
            None => return true,
            Some(Err(_)) => return false,
            Some(Ok(frame)) => {
                let len = frame.data_ref().map_or(0, Bytes::len);
                let Some(left) = remaining.checked_sub(len) else {
                    return false;
                };
                remaining = left;
            }
        }
    }
    true
}

/// Hyper hands the transport to the application on an HTTP/1 upgrade.
/// Keep its connection slot until the upgraded socket closes as well.
struct HttpSocket {
    stream: TcpStream,
    connection: Connection,
}

impl HttpSocket {
    fn written(&self, result: Poll<io::Result<usize>>) -> Poll<io::Result<usize>> {
        let activity = &self.connection.activity;
        // Hyper can still be flushing the final HTTP/1 body bytes after the
        // producer reaches EOF. Progress on those bytes restarts the idle timer.
        // HTTP/2 PING acknowledgements do not represent active streams.
        if matches!(result, Poll::Ready(Ok(n)) if n > 0)
            && activity.http1.load(Ordering::Relaxed)
            && matches!(*activity.usage.borrow(), Usage::Idle(_))
        {
            activity.usage.send_if_modified(|state| {
                if let Usage::Idle(since) = state {
                    *since = Instant::now();
                    return true;
                }
                false
            });
        }
        result
    }
}

impl AsyncRead for HttpSocket {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for HttpSocket {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.written(result)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write_vectored(cx, bufs);
        self.written(result)
    }
    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let flushed = Pin::new(&mut self.stream).poll_flush(cx);
        let activity = &self.connection.activity;
        if matches!(flushed, Poll::Ready(Ok(())))
            && activity.http1.load(Ordering::Relaxed)
            && matches!(*activity.usage.borrow(), Usage::Idle(_))
        {
            activity.flushing.lock().unwrap().take();
        }
        flushed
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

async fn wait_idle(usage: &mut watch::Receiver<Usage>, interval: Duration) {
    loop {
        let current = *usage.borrow_and_update();
        if let Usage::Idle(since) = current {
            tokio::select! {
                biased;
                changed = usage.changed() => if changed.is_err() { return; },
                () = tokio::time::sleep_until(since + interval) => return,
            }
        } else if usage.changed().await.is_err() {
            return;
        }
    }
}

async fn serve_connection(
    stream: TcpStream,
    peer: SocketAddr,
    app: Router,
    admitted: Connection,
    draining: shutdown::Connection,
    drain_bytes: usize,
) {
    let activity = admitted.activity.clone();
    let mut usage = activity.usage.subscribe();
    let io = TokioIo::new(HttpSocket {
        stream,
        connection: admitted,
    });
    let metrics = activity.metrics.clone();
    let builder = Builder::new(Http2Executor(activity.clone(), draining.clone()));
    let shutdown = draining.drain.clone();
    let service = service_fn(move |mut req: Request<Incoming>| {
        req.extensions_mut().insert(ConnectInfo(peer));
        let http1 = matches!(req.version(), Version::HTTP_10 | Version::HTTP_11);
        let has_upload = http1 && !req.body().is_end_stream();
        let guard = activity.start(if has_upload {
            Upload::Reading {
                expect_continue: req
                    .headers()
                    .get_all(header::EXPECT)
                    .iter()
                    .any(|value| value.as_bytes().eq_ignore_ascii_case(b"100-continue")),
            }
        } else {
            Upload::Done
        });
        let request = http1.then(|| draining.request());
        if http1 {
            activity.http1.store(true, Ordering::Relaxed);
        }
        let connect = req.method() == Method::CONNECT;
        let reply = app
            .clone()
            .call(req.map(|body| guard.track(Body::new(body))));
        async move {
            // HTTP/1 holds the request through both bodies. Hyper runs each
            // HTTP/2 stream in its own scoped executor task above.
            let response = if let Some(request) = request {
                let mut response = request.scope(reply).await?;
                let upload = if has_upload {
                    std::mem::replace(&mut *guard.upload.lock().unwrap(), Upload::Done)
                } else {
                    Upload::Done
                };
                if response.status() == StatusCode::SWITCHING_PROTOCOLS
                    || (connect && response.status().is_success())
                {
                    guard.connection.change(|_| Usage::Upgraded);
                } else {
                    let close = match upload {
                        Upload::Drain(body) => !drain_upload(body, drain_bytes).await,
                        Upload::Close => true,
                        _ => false,
                    };
                    if close {
                        response
                            .headers_mut()
                            .insert(header::CONNECTION, HeaderValue::from_static("close"));
                    }
                }
                if request.is_inference() {
                    // EOF can precede the last socket write.
                    *guard.connection.flushing.lock().unwrap() = Some(request);
                }
                response
            } else {
                reply.await?
            };
            Ok::<_, Infallible>(response.map(|body| guard.track(body)))
        }
    });
    let connection = builder.serve_connection_with_upgrades(io, service);
    tokio::pin!(connection);
    let result = tokio::select! {
        biased;
        result = &mut connection => result,
        () = shutdown.stop.cancelled() => {
            connection.as_mut().graceful_shutdown();
            connection.await
        }
        () = wait_idle(&mut usage, KEEP_ALIVE_IDLE) => {
            metrics.update(|s| s.idle_closed_total += 1);
            connection.as_mut().graceful_shutdown();
            // Let Hyper flush queued bytes / GOAWAY. A silent peer must not
            // retain a slot indefinitely. Streams admitted at the boundary drain.
            tokio::select! {
                result = &mut connection => result,
                () = async {
                    let grace = Duration::from_secs(5);
                    tokio::time::sleep(grace).await;
                    wait_idle(&mut usage, grace).await;
                } => return,
            }
        }
    };
    if let Err(error) = result {
        tracing::trace!(%peer, %error, "HTTP connection closed");
    }
}

pub async fn serve(
    listener: TcpListener,
    app: Router,
    limit: usize,
    metrics: Arc<MetricsRegistry>,
) {
    let slots = Arc::new(Semaphore::new(limit));
    metrics.http_connections.update(|s| s.limit = limit);
    let mut tasks = JoinSet::new();
    let mut backoff = AcceptBackoff::default();
    let drain = &metrics.run_health.drain;
    let stop = drain.stop.cancelled();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            biased;
            () = &mut stop => break,
            Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                if let Err(error) = result { tracing::warn!(%error, "HTTP connection task failed"); }
            }
            accepted = async {
                let slot = slots.clone().acquire_owned().await.expect("HTTP connection semaphore remains open");
                backoff.accept(&listener).await.map(|(stream, peer)| (stream, peer, slot))
            } => match accepted {
                Ok((stream, peer, slot)) => {
                    backoff.reset();
                    let activity = Connection::new(metrics.http_connections.clone(), slot);
                    let conn = drain.connection();
                    tasks.spawn(conn.run(Box::pin(serve_connection(stream, peer, app.clone(), activity, conn.clone(), DRAIN_BYTES))));
                }
                Err(error) => {
                    let op = ListenerOperation::HttpAccept;
                    backoff.retry(op, &error, metrics.listener_error(op, &error));
                }
            },
        }
    }
    drop(listener);
    while tasks.join_next().await.is_some() {}
    drain.wait().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::time::timeout;

    struct Peer {
        socket: BufReader<TcpStream>,
        activity: Arc<Activity>,
        drain: Arc<shutdown::Drain>,
        server: tokio::task::JoinHandle<Option<()>>,
    }

    impl Peer {
        async fn connect(app: Router, limit: usize) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let socket = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (stream, peer) = listener.accept().await.unwrap();
            let slot = Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap();
            let admitted = Connection::new(Default::default(), slot);
            let activity = admitted.activity.clone();
            let drain = Arc::new(shutdown::Drain::default());
            let conn = drain.connection();
            let server = tokio::spawn(conn.run(serve_connection(
                stream,
                peer,
                app,
                admitted,
                conn.clone(),
                limit,
            )));
            Self {
                socket: BufReader::new(socket),
                activity,
                drain,
                server,
            }
        }

        async fn send(&mut self, request: &str) {
            self.socket.write_all(request.as_bytes()).await.unwrap();
        }

        async fn active(&self) {
            let mut usage = self.activity.usage.subscribe();
            usage
                .wait_for(|s| matches!(s, Usage::Active(_)))
                .await
                .unwrap();
            assert_eq!(self.activity.metrics.snapshot().active, 1);
        }

        async fn expect(&mut self, status: u16, body: &str, close: bool) {
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert_ne!(self.socket.read_line(&mut head).await.unwrap(), 0, "{head}");
            }
            assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
            assert_eq!(
                head.to_ascii_lowercase()
                    .contains("\r\nconnection: close\r\n"),
                close,
                "{head}"
            );
            let mut bytes = vec![0; body.len()];
            self.socket.read_exact(&mut bytes).await.unwrap();
            assert_eq!(bytes, body.as_bytes());
            if close {
                assert_eq!(self.socket.read(&mut [0]).await.unwrap(), 0);
            }
        }

        async fn echo(&mut self) {
            self.send("POST /echo HTTP/1.1\r\nHost: local\r\nContent-Length: 4\r\n\r\nping")
                .await;
            self.expect(200, "ping", false).await;
        }
    }

    fn app() -> Router {
        Router::new()
            .route(
                "/",
                post(|| async { (StatusCode::UNAUTHORIZED, "invalid key") }),
            )
            .route("/echo", post(|body: Bytes| async move { body }))
    }

    #[tokio::test]
    async fn early_rejection_drains_slow_upload_before_reusing_connection() {
        let mut peer = Peer::connect(app(), DRAIN_BYTES).await;
        peer.send("POST / HTTP/1.1\r\nHost: local\r\nContent-Length: 3145728\r\n\r\n")
            .await;
        peer.active().await;
        let chunk = [b'x'; 64 * 1024];
        for _ in 0..48 {
            tokio::time::sleep(Duration::from_millis(1)).await;
            peer.socket.write_all(&chunk).await.unwrap();
        }
        peer.expect(401, "invalid key", false).await;
        assert_eq!(peer.activity.metrics.snapshot().idle, 1);
        peer.echo().await;
    }

    #[tokio::test]
    async fn discarded_chunks_share_one_byte_limit() {
        let mut peer = Peer::connect(app(), 7).await;
        peer.send("POST / HTTP/1.1\r\nHost: local\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcd\r\n4\r\nefgh\r\n0\r\n\r\n").await;
        peer.expect(401, "invalid key", true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_upload_closes_after_idle_limit() {
        let mut peer = Peer::connect(app(), DRAIN_BYTES).await;
        peer.send("POST / HTTP/1.1\r\nHost: local\r\nContent-Length: 8\r\n\r\nhalf")
            .await;
        peer.active().await;
        let start = Instant::now();
        timeout(DRAIN_IDLE + Duration::from_millis(10), &mut peer.server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(start.elapsed() >= DRAIN_IDLE);
        peer.expect(401, "invalid key", true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_counts_inference_while_draining_but_does_not_wait_for_the_peer() {
        let app = Router::new().route(
            "/",
            post(|| async {
                shutdown::mark_inference();
                StatusCode::UNAUTHORIZED
            }),
        );
        let mut peer = Peer::connect(app, DRAIN_BYTES).await;
        peer.send("POST / HTTP/1.1\r\nHost: local\r\nContent-Length: 8\r\n\r\nhalf")
            .await;
        peer.active().await;
        peer.drain.begin();
        assert_eq!(peer.drain.summary(), (1, false));
        let start = Instant::now();
        peer.server.await.unwrap().unwrap();
        peer.drain.wait().await;
        assert!(start.elapsed() <= DRAIN_IDLE + Duration::from_millis(10));
        assert_eq!(peer.activity.metrics.snapshot().active, 0);
    }

    #[tokio::test]
    async fn untouched_expect_returns_only_the_final_response() {
        let mut peer = Peer::connect(app(), DRAIN_BYTES).await;
        peer.send(
            "POST / HTTP/1.1\r\nHost: local\r\nContent-Length: 8\r\nExpect: 100-Continue\r\n\r\n",
        )
        .await;
        timeout(
            Duration::from_secs(2),
            peer.expect(401, "invalid key", true),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn consumed_upload_needs_no_drain_budget() {
        let mut peer = Peer::connect(app(), 0).await;
        peer.echo().await;
        peer.echo().await;
    }

    #[tokio::test]
    async fn streaming_reply_leaves_the_upload_with_its_reader() {
        let app = app().route(
            "/stream",
            post(|body: Body| async move {
                let reader = tokio::spawn(axum::body::to_bytes(body, 4));
                let response = Body::from_stream(async_stream::stream! {
                    yield Ok::<_, Infallible>(Bytes::from_static(b"ready"));
                    yield Ok(reader.await.unwrap().unwrap());
                });
                ([(header::CONTENT_LENGTH, "9")], response)
            }),
        );
        let mut peer = Peer::connect(app, 0).await;
        peer.send("POST /stream HTTP/1.1\r\nHost: local\r\nContent-Length: 4\r\n\r\n")
            .await;
        timeout(Duration::from_secs(2), peer.expect(200, "ready", false))
            .await
            .unwrap();
        peer.send("ping").await;
        let mut reply = [0; 4];
        peer.socket.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"ping");
        peer.echo().await;
    }

    #[tokio::test(start_paused = true)]
    async fn silent_response_and_overlapping_requests_keep_the_connection_active() {
        let metrics = Arc::new(HttpConnectionMetrics::default());
        let slots = Arc::new(Semaphore::new(1));
        let conn = Connection::new(metrics.clone(), slots.clone().try_acquire_owned().unwrap());
        let activity = conn.activity.clone();
        let mut usage = activity.usage.subscribe();
        let first = activity.start(Upload::Done);
        let other = activity.start(Upload::Done);
        let body = first.track(Body::from_stream(futures_util::stream::pending::<
            Result<Bytes, Infallible>,
        >()));
        drop(first);
        drop(other);
        assert_eq!(metrics.snapshot().active, 1);
        assert!(
            tokio::time::timeout(KEEP_ALIVE_IDLE * 2, wait_idle(&mut usage, KEEP_ALIVE_IDLE))
                .await
                .is_err()
        );
        drop(body);
        assert_eq!(metrics.snapshot().idle, 1);
        let start = Instant::now();
        wait_idle(&mut usage, KEEP_ALIVE_IDLE).await;
        assert!(start.elapsed() >= KEEP_ALIVE_IDLE);
        activity.change(|_| Usage::Upgraded);
        assert_eq!(metrics.snapshot().upgraded, 1);
        assert_eq!(slots.available_permits(), 0);
        assert!(
            tokio::time::timeout(KEEP_ALIVE_IDLE * 2, wait_idle(&mut usage, KEEP_ALIVE_IDLE))
                .await
                .is_err()
        );
        drop(conn);
        drop(activity.start(Upload::Done)); // An outliving handler cannot retain or recreate a socket slot.
        assert_eq!(slots.available_permits(), 1);
        assert_eq!(metrics.snapshot().upgraded, 0);
    }

    #[test]
    fn budget_preserves_shared_fd_headroom_on_small_and_large_hosts() {
        assert_eq!(connection_budget(1024, 8192), 512);
        assert_eq!(connection_budget(65_536, 8192), 8192);
        assert_eq!(connection_budget(65_536, 64), 64);
    }
}
