//! Keep a slow JSON or SSE reply open at the HTTP edge. The response body
//! owns the same routing future after commitment, so dropping either cancels it.
use super::*;
use crate::proxy_stream::{ResponseFields, stream_error_frame};
use axum::http::request::Parts;
use futures_util::{future::BoxFuture, stream::BoxStream};
use std::sync::OnceLock;
use tokio::time::{Instant, sleep_until};

// Allow 30s beyond the Client's 300s default for tunnel upload and account setup.
pub(super) const STREAM_START: Duration = Duration::from_secs(330);

#[derive(Debug)]
pub(super) struct StreamWait {
    protocol: ProxyStreamProtocol,
    received: Instant,
    image_tool: bool,
    pub(super) model: OnceLock<Option<String>>,
    waited: StdMutex<Duration>,
}

impl StreamWait {
    pub(super) fn new(protocol: ProxyStreamProtocol, received: Instant, image_tool: bool) -> Self {
        Self {
            protocol,
            received,
            image_tool,
            model: OnceLock::new(),
            waited: StdMutex::default(),
        }
    }

    pub(super) fn exclude(&self, waited: Duration) {
        *self.waited.lock().unwrap() += waited;
    }

    pub(super) fn last_budget(
        &self,
        config: &ProxyStreamConfig,
        old: Option<Duration>,
    ) -> Duration {
        self.remaining(config)
            .max(old.unwrap_or_default())
            .min(Duration::from_secs(config.max_request_lifetime_secs))
    }

    fn elapsed(&self) -> Duration {
        self.received
            .elapsed()
            .saturating_sub(*self.waited.lock().unwrap())
    }

    pub(super) fn remaining(&self, config: &ProxyStreamConfig) -> Duration {
        Duration::from_secs(config.response_header_timeout_secs)
            .max(STREAM_START)
            .min(Duration::from_secs(config.max_request_lifetime_secs))
            .saturating_sub(self.elapsed())
    }

    pub(super) fn exhausted(&self, parts: &Parts) -> Response {
        let language = Language::from(parts.headers.get(header::ACCEPT_LANGUAGE));
        let status = StatusCode::GATEWAY_TIMEOUT;
        let body = serde_json::json!({
            "code": "budget_exhausted",
            "message": crate::proxy_stream::no_answer(self.elapsed(), language),
        });
        json_response(
            status,
            crate::key_errors::protocol_body(parts.uri.path(), status, body),
        )
    }
}

const START: Duration = Duration::from_secs(90);
pub(crate) const INTERVAL: Duration = Duration::from_secs(15);
pub(crate) const CACHE: &str = "no-store, no-transform";

/// Marks the early 200, so that later header layers keep [`CACHE`] on it.
#[derive(Clone, Copy)]
pub(crate) struct Open;

#[derive(Debug, Default)]
pub(crate) struct Wait {
    deadline: OnceLock<Option<Instant>>,
    stream: OnceLock<StreamWait>,
    ready: Notify,
    sent: AtomicBool,
}

impl Wait {
    // Only JSON commitment restricts retries and requires a buffered reply.
    pub(super) fn enabled(&self) -> bool {
        self.stream.get().is_none() && self.deadline.get().is_some_and(Option::is_some)
    }

    pub(super) fn sent(&self) -> bool {
        self.stream.get().is_none() && self.sent.load(Ordering::Acquire)
    }

    pub(super) fn stream_open(&self) -> bool {
        self.stream.get().is_some() && self.sent.load(Ordering::Acquire)
    }

    pub(super) fn check_stream(&self, headers: &HeaderMap) -> bool {
        self.stream_open()
            || (self.stream.get().is_some_and(|s| !s.image_tool)
                && is_event_stream_response(headers)
                && headers.contains_key(header::CONTENT_ENCODING))
    }

    // First successful upload only. All candidates share the ingress cache.
    pub(super) fn inspect<'a>(
        &'a self,
        state: &'a ServerState,
        context: &'a BodyContext,
        headers: &'a HeaderMap,
        wire: &'a Bytes,
        path: &'a str,
        surface: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.deadline.get().is_some() {
                return;
            }
            let received = Instant::now();
            let config = &state.config.proxy_stream;
            let decoded = context
                .decoded(
                    wire,
                    headers,
                    proxy_request_body_limit(path, config),
                    config,
                    &state.proxy.request_body_budget,
                    surface,
                )
                .await;
            let output = decoded.ok().and_then(|bytes| text_output(&bytes));
            if let Some((true, image_tool)) = output
                && let Some(protocol) = ProxyStreamProtocol::from_path(path)
                && matches!(
                    protocol,
                    ProxyStreamProtocol::OpenAiResponses
                        | ProxyStreamProtocol::OpenAiChat
                        | ProxyStreamProtocol::AnthropicMessages
                )
            {
                let _ = self
                    .stream
                    .set(StreamWait::new(protocol, received, image_tool));
            }
            let open =
                output == Some((false, false)) || self.stream.get().is_some_and(|s| !s.image_tool);
            self.schedule(open.then_some(received));
        })
    }

    pub(crate) fn schedule(&self, received: Option<Instant>) {
        let _ = self.deadline.set(received.map(|at| at + START));
        if received.is_some() {
            self.ready.notify_one();
        }
    }

    // Keep polling the same future through admission and the deadline. It
    // might already be queued for a lock when the notification arrives.
    pub(crate) async fn before_open<T>(&self, forward: &mut BoxFuture<'_, T>) -> Option<T> {
        tokio::select! {
            biased;
            response = forward => Some(response),
            _ = async {
                self.ready.notified().await;
                if let Some(Some(deadline)) = self.deadline.get() {
                    sleep_until(*deadline).await;
                }
            } => {
                self.sent.store(true, Ordering::Release);
                None
            }
        }
    }
}

// Read only output controls, borrowing tool definitions and skipping prompts.
// A typed boolean rejects null, duplicate fields and ambiguous stream values.
fn text_output(bytes: &[u8]) -> Option<(bool, bool)> {
    use serde_json::value::RawValue;
    #[derive(serde::Deserialize)]
    struct Generation<'a> {
        #[serde(borrow, alias = "responseModalities")]
        response_modalities: Option<&'a RawValue>,
    }
    #[derive(serde::Deserialize)]
    struct Output<'a> {
        #[serde(default)]
        stream: bool,
        #[serde(borrow)]
        modalities: Option<&'a RawValue>,
        audio: Option<serde::de::IgnoredAny>,
        #[serde(borrow, alias = "generationConfig")]
        generation_config: Option<Generation<'a>>,
        #[serde(borrow)]
        tools: Option<&'a RawValue>,
    }
    let json = std::str::from_utf8(bytes).ok()?;
    let out = serde_json::from_str::<Output>(json).ok()?;
    let text = |m: &RawValue| {
        serde_json::from_str::<[&str; 1]>(m.get())
            .is_ok_and(|[kind]| kind.eq_ignore_ascii_case("text"))
    };
    (json.trim_start().starts_with('{')
        && out.audio.is_none()
        && out.modalities.is_none_or(text)
        && out
            .generation_config
            .and_then(|c| c.response_modalities)
            .is_none_or(text))
    .then(|| {
        (
            out.stream,
            out.tools
                .is_some_and(|v| v.get().contains(r#""image_generation""#)),
        )
    })
}

pub(super) fn stream(parts: &Parts) -> Option<&StreamWait> {
    wait(parts)?.stream.get()
}

pub(super) fn wait(parts: &Parts) -> Option<&Wait> {
    parts
        .extensions
        .get::<Arc<BodyContext>>()?
        .answer_wait
        .get()
        .map(Arc::as_ref)
}

/// A JSON prefix restricts routing. An SSE comment commits no Share or answer.
pub(super) fn committed(parts: &Parts) -> bool {
    wait(parts).is_some_and(Wait::sent)
}

pub(super) fn user_text(parts: &Parts, peer: SocketAddr) -> bool {
    let path = parts.uri.path();
    is_text_metric_request(&parts.method, path)
        && !is_token_count_path(path)
        && parts
            .extensions
            .get::<crate::token_market::Dispatch>()
            .is_none()
        && parts.extensions.get::<DashboardProbe>().is_none()
        && parts.extensions.get::<responses_ws::Turn>().is_none()
        && parts.extensions.get::<responses_ws::Probe>().is_none()
        && !dashboard_test(peer, &parts.headers)
        && !crate::api::extract_router_api_token(&parts.headers)
            .is_some_and(|t| t.starts_with(diagnostic::PREFIX))
        && (json_app(path).is_some()
            || matches!(
                ProxyStreamProtocol::from_path(path),
                Some(ProxyStreamProtocol::OpenAiResponses | ProxyStreamProtocol::Gemini)
            )
            || path.trim_end_matches('/').ends_with("/completions"))
}

// Only create endpoints whose non-streaming response is a JSON document.
// Responses compact, retrieval and legacy completions are deliberately absent.
pub(super) fn json_app(path: &str) -> Option<&'static str> {
    let path = path.trim_end_matches('/');
    match ProxyStreamProtocol::from_path(path) {
        Some(ProxyStreamProtocol::OpenAiResponses) if path.ends_with("/responses") => Some("codex"),
        Some(ProxyStreamProtocol::OpenAiChat) => Some("codex"),
        Some(ProxyStreamProtocol::AnthropicMessages) => Some("claude"),
        _ if path.ends_with(":generateContent")
            && infer_user_model_request_app(path).as_deref() == Some("gemini") =>
        {
            Some("gemini")
        }
        _ => None,
    }
}

fn direct_reply(
    state: ServerState,
    peer: SocketAddr,
    req: Request,
) -> BoxFuture<'static, Response> {
    Box::pin(async move {
        let response = proxy_handler_inner(state.clone(), peer, req).await;
        Box::pin(refusals::finish(&state, peer, response)).await
    })
}

pub(super) fn run(
    state: ServerState,
    peer: SocketAddr,
    req: Request,
    unified: bool,
) -> BoxFuture<'static, Response> {
    let (parts, body) = req.into_parts();
    let app = json_app(parts.uri.path()).filter(|_| user_text(&parts, peer));
    let context = parts.extensions.get::<Arc<BodyContext>>().unwrap().clone();
    let language = parts.headers.get(header::ACCEPT_LANGUAGE).cloned();
    let config = state.config.proxy_stream.clone();
    let budget = state.proxy.request_body_budget.clone();
    let req = Request::from_parts(parts, body);
    let forward = if unified {
        user_model_proxy_handler_inner(state, peer, req)
    } else {
        direct_reply(state, peer, req)
    };
    match app {
        Some(app) => Box::pin(keep_open(forward, context, app, language, config, budget)),
        None => forward,
    }
}

async fn keep_open(
    mut forward: BoxFuture<'static, Response>,
    context: Arc<BodyContext>,
    app: &'static str,
    language: Option<HeaderValue>,
    config: ProxyStreamConfig,
    budget: Arc<BodyBudget>,
) -> Response {
    let wait = context.answer_wait.get_or_init(Default::default);
    if let Some(mut response) = wait.before_open(&mut forward).await {
        if let Some(stream) = wait.stream.get()
            && !stream.image_tool
            && response.status().is_success()
            && is_event_stream_response(response.headers())
            && !response.headers().contains_key(header::CONTENT_ENCODING)
        {
            let body = std::mem::take(response.body_mut());
            *response.body_mut() = sse(
                stream.protocol,
                std::future::ready(body),
                Comments::IfSilent(stream.received + START),
            );
        }
        return response;
    }
    if let Some(stream) = wait.stream.get() {
        let wait = wait.clone();
        let result = async move {
            let response = forward.await;
            let stream = wait.stream.get().unwrap();
            late_stream(response, stream, &config, &budget).await
        };
        return open_response(
            "text/event-stream",
            sse(stream.protocol, result, Comments::Now),
        );
    }
    open_json(
        async move { late_body(forward.await, app, language.as_ref(), &config, &budget).await },
    )
}

// Only the final response reaches this HTTP edge. Keep the original refusal
// through routing, observers and any authorized continuation.
async fn late_stream(
    response: Response,
    stream: &StreamWait,
    config: &ProxyStreamConfig,
    budget: &Arc<BodyBudget>,
) -> Body {
    let (parts, body) = response.into_parts();
    let mut status = parts.status;
    let mut error = Value::Null;
    if status.is_success() {
        if is_event_stream_response(&parts.headers)
            && !parts.headers.contains_key(header::CONTENT_ENCODING)
        {
            return body;
        }
        status = StatusCode::BAD_GATEWAY;
    } else if let Ok(wire) = axum::body::to_bytes(body, MAX_PROXY_ERROR_RESPONSE_BODY_BYTES).await
        && let Ok(bytes) = crate::proxy_request_body::decode_body(
            &wire,
            &parts.headers,
            MAX_PROXY_ERROR_RESPONSE_BODY_BYTES,
            config,
            budget,
        )
        .await
    {
        error = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            if parts
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| {
                    v.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("text/plain")
                })
                && let Ok(message) = std::str::from_utf8(&bytes)
            {
                return Value::String(message.to_owned());
            }
            Value::Null
        });
    }
    let nested = &error["error"];
    let header = |name: &'static str| parts.headers.get(name).and_then(|v| v.to_str().ok());
    let number = nested["code"]
        .as_i64()
        .or_else(|| error["code"].as_i64())
        .map(|n| n.to_string());
    let code = nested["code"]
        .as_str()
        .or_else(|| error["code"].as_str())
        .or(number.as_deref())
        .or_else(|| header("x-tokenswitch-error-code"))
        .or_else(|| nested["type"].as_str())
        .or_else(|| header("x-share-router-error-reason"))
        .unwrap_or(status.as_str());
    let message = nested["message"]
        .as_str()
        .or_else(|| error["message"].as_str())
        .or_else(|| nested.as_str())
        .or_else(|| error.as_str())
        .or_else(|| header("x-share-router-error-reason"))
        .unwrap_or_else(|| status.canonical_reason().unwrap_or("Share request failed"));
    Body::from(stream_error_frame(
        Some(stream.protocol),
        code,
        message,
        status.as_u16(),
        &ResponseFields::new(stream.model.get().cloned().flatten()),
    ))
}

pub(crate) fn open_json(
    result: impl Future<Output = std::io::Result<Bytes>> + Send + 'static,
) -> Response {
    let body = async_stream::stream! {
        let mut ticks = tokio::time::interval_at(Instant::now() + INTERVAL, INTERVAL);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        yield Ok::<_, std::io::Error>(Bytes::from_static(b"\n"));
        tokio::pin!(result);
        loop {
            tokio::select! {
                biased;
                bytes = &mut result => { yield bytes; break; }
                _ = ticks.tick() => yield Ok(Bytes::from_static(b" \n")),
            }
        }
    };
    open_response("application/json", Body::from_stream(body))
}

pub(crate) enum Comments {
    Now,
    Idle,
    IfSilent(Instant),
}

// Downstream of relay and its delivery observer. No channel, no queued ticks.
// The same pending future is polled before each timer, including before headers.
pub(crate) fn sse(
    protocol: ProxyStreamProtocol,
    result: impl Future<Output = Body> + Send + 'static,
    start: Comments,
) -> Body {
    const COMMENT: Bytes = Bytes::from_static(b": keepalive\n\n");
    let mut opening = match start {
        Comments::IfSilent(deadline) => Some(deadline),
        _ => None,
    };
    let mut next = opening.unwrap_or_else(|| Instant::now() + INTERVAL);
    Body::from_stream(async_stream::stream! {
        let chunks = futures_util::stream::once(result).map(Body::into_data_stream).flatten();
        tokio::pin!(chunks);
        if matches!(start, Comments::Now) {
            next = Instant::now() + INTERVAL;
            yield Ok(COMMENT);
        }
        let mut detector = ProxyStreamDetector::new(protocol);
        loop {
            let item = tokio::select! {
                biased;
                item = chunks.next() => item,
                _ = sleep_until(next), if detector.between_events() => {
                    opening = None;
                    next = Instant::now() + INTERVAL;
                    yield Ok(COMMENT);
                    continue;
                }
            };
            let Some(chunk) = item else { break };
            if let Ok(bytes) = &chunk && !bytes.is_empty() {
                next = Instant::now() + INTERVAL;
                let keep_watching = if let Some(deadline) = opening {
                    next = next.max(deadline);
                    detector.push_opening(bytes)
                } else {
                    detector.push(bytes).is_ok_and(|o| o.terminal_chunk_end.is_none())
                };
                if !keep_watching {
                    // The stream can need no more comments. Release any parse buffer.
                    drop(detector);
                    yield chunk;
                    while let Some(chunk) = chunks.next().await { yield chunk; }
                    break;
                }
            }
            yield chunk;
        }
    })
}

pub(crate) fn open_response(content_type: &'static str, body: Body) -> Response {
    (
        axum::Extension(Open),
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, CACHE),
            (HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        body,
    )
        .into_response()
}

// An invalid success must be rejected before observers, quota recovery or
// session assignment see a 2xx. Bound the buffer like a Responses terminal event.
const MAX_JSON: usize = crate::proxy_stream::MAX_PROXY_RESPONSES_STREAM_EVENT_BYTES;

#[derive(Clone, Copy)]
pub(super) enum Failure {
    Invalid,
    Timeout,
    Broken,
}

type Chunks = BoxStream<'static, std::io::Result<Bytes>>;

pub(super) fn validated<'a>(
    state: &'a ServerState,
    wait: &'a Wait,
    stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + Unpin + 'static,
    headers: &'a mut HeaderMap,
    permit: &'a ShareConcurrencyPermit,
    timeouts: &'a mut ProxyResponseTimeouts,
) -> BoxFuture<'a, Result<Chunks, Failure>> {
    Box::pin(async move {
        let stream = if wait.sent() {
            let bytes = read_json(state, stream, headers, permit, *timeouts).await?;
            futures_util::stream::iter([Ok(bytes)]).boxed()
        } else {
            if !is_event_stream_response(headers) {
                return Err(Failure::Invalid);
            }
            let first = Instant::now() + timeouts.first_event;
            let hard = permit.hard_deadline(timeouts.max_lifetime);
            let stream = stream.map(|r| r.map_err(std::io::Error::other)).boxed();
            // An encoded reply needs its original headers if it starts on
            // time. Once we send a comment, only decoded SSE can follow.
            let mut stream = if wait.stream_open() {
                stream
            } else {
                let stream = prefetched(stream, permit, first.min(hard), false).await?;
                if !wait.stream_open() {
                    timeouts.first_event = first.saturating_duration_since(Instant::now());
                    return Ok(stream);
                }
                stream
            };
            if headers.contains_key(header::CONTENT_ENCODING) {
                stream = decoded_stream(stream, headers)?;
            }
            let stream = prefetched(stream, permit, first.min(hard), true).await?;
            timeouts.first_event = first.saturating_duration_since(Instant::now());
            stream
        };
        headers.remove(header::CONTENT_ENCODING);
        headers.remove(header::CONTENT_LENGTH);
        Ok(stream)
    })
}

async fn prefetched(
    mut stream: Chunks,
    permit: &ShareConcurrencyPermit,
    deadline: Instant,
    require_data: bool,
) -> Result<Chunks, Failure> {
    let first = tokio::select! {
        biased;
        _ = permit.cancellation.cancelled() => return Err(if permit.watchdog_timeout.load(Ordering::Acquire) {
            Failure::Timeout
        } else { Failure::Broken }),
        _ = sleep_until(deadline) => return Err(Failure::Timeout),
        chunk = stream.next() => chunk,
    };
    if require_data && !matches!(first, Some(Ok(_))) {
        return Err(Failure::Invalid);
    }
    Ok(futures_util::stream::iter(first).chain(stream).boxed())
}

fn decoded_stream(stream: Chunks, headers: &HeaderMap) -> Result<Chunks, Failure> {
    use async_compression::tokio::bufread::{BrotliDecoder, GzipDecoder, ZlibDecoder, ZstdDecoder};
    use tokio_util::io::{ReaderStream, StreamReader};
    let mut encodings = headers.get_all(header::CONTENT_ENCODING).iter();
    let encoding = encodings
        .next()
        .and_then(|v| v.to_str().ok())
        .ok_or(Failure::Invalid)?;
    if encodings.next().is_some() {
        return Err(Failure::Invalid);
    }
    let input = StreamReader::new(stream);
    let decoder: Box<dyn tokio::io::AsyncRead + Unpin + Send> =
        match encoding.trim().to_ascii_lowercase().as_str() {
            "identity" => Box::new(input),
            "gzip" => Box::new(GzipDecoder::new(input)),
            "deflate" => Box::new(ZlibDecoder::new(input)),
            "zstd" => Box::new(ZstdDecoder::with_params(
                input,
                &[async_compression::codecs::zstd::params::DParameter::window_log_max(23)],
            )),
            "br" => Box::new(BrotliDecoder::new(input)),
            _ => return Err(Failure::Invalid),
        };
    Ok(ReaderStream::new(decoder).boxed())
}

async fn read_json(
    state: &ServerState,
    mut stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Unpin,
    headers: &HeaderMap,
    permit: &ShareConcurrencyPermit,
    timeouts: ProxyResponseTimeouts,
) -> Result<Bytes, Failure> {
    let config = &state.config.proxy_stream;
    let budget = &state.proxy.request_body_budget;
    let memory = config.request_memory_budget_bytes();
    let mut wire =
        crate::proxy_request_body::Buffer::new(budget, 0, memory).map_err(|_| Failure::Invalid)?;
    let mut progress = Instant::now() + timeouts.first_event;
    let hard = permit.hard_deadline(timeouts.max_lifetime);
    loop {
        let next = tokio::select! {
            biased;
            _ = permit.cancellation.cancelled() => return Err(Failure::Broken),
            _ = sleep_until(hard) => {
                state.metrics.record_proxy_request_hard_timeout();
                return Err(if wire.as_ref().is_empty() { Failure::Timeout } else { Failure::Broken });
            }
            _ = sleep_until(progress) => {
                if wire.as_ref().is_empty() {
                    state.metrics.record_proxy_stream_first_event_timeout();
                } else {
                    state.metrics.record_proxy_stream_idle_timeout();
                }
                return Err(if wire.as_ref().is_empty() { Failure::Timeout } else { Failure::Broken });
            }
            chunk = stream.next() => chunk,
        };
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|_| {
            state.metrics.record_proxy_stream_upstream_error();
            if wire.as_ref().is_empty() {
                Failure::Invalid
            } else {
                Failure::Broken
            }
        })?;
        if !chunk.is_empty() {
            permit.record_progress();
            progress = Instant::now() + timeouts.idle;
            wire.append(&chunk, MAX_JSON, memory)
                .map_err(|_| Failure::Invalid)?;
        }
    }
    let bytes =
        crate::proxy_request_body::decode_body(&wire.bytes(), headers, MAX_JSON, config, budget)
            .await
            .map_err(|_| Failure::Invalid)?;
    serde_json::from_slice::<&serde_json::value::RawValue>(&bytes).map_err(|_| Failure::Invalid)?;
    Ok(bytes)
}

fn protocol_error(app: &str, status: StatusCode, bytes: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let error = &v["error"];
    error["message"].is_string()
        && match app {
            "claude" => v["type"] == "error" && error["type"].is_string(),
            "gemini" => error["code"] == status.as_u16() && error["status"].is_string(),
            // Compatible upstreams often leave out the type or the code.
            _ => true,
        }
}

async fn late_body(
    response: Response,
    app: &str,
    language: Option<&HeaderValue>,
    config: &ProxyStreamConfig,
    budget: &Arc<BodyBudget>,
) -> std::io::Result<Bytes> {
    let (parts, body) = response.into_parts();
    if matches!(parts.extensions.get::<Failure>(), Some(Failure::Broken)) {
        return Err(std::io::Error::other("incomplete Share response"));
    }
    let status = parts.status;
    let limit = if status.is_success() {
        MAX_JSON
    } else {
        MAX_PROXY_ERROR_RESPONSE_BODY_BYTES
    };
    let wire = match axum::body::to_bytes(body, limit).await {
        Ok(wire) => wire,
        Err(e)
            if std::error::Error::source(&e)
                .is_some_and(|s| s.is::<http_body_util::LengthLimitError>()) =>
        {
            return Ok(refusals::late_error(app, status, language));
        }
        Err(e) => return Err(std::io::Error::other(e)),
    };
    if let Ok(bytes) =
        crate::proxy_request_body::decode_body(&wire, &parts.headers, limit, config, budget).await
        && (if status.is_success() {
            serde_json::from_slice::<&serde_json::value::RawValue>(&bytes).is_ok()
        } else {
            protocol_error(app, status, &bytes)
        })
    {
        return Ok(bytes);
    }
    Ok(refusals::late_error(app, status, language))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn stream_commitment_does_not_close_any_routing_or_purchase_gate() {
        let mut req = Request::new(Body::empty());
        let context = BodyContext::attach(&mut req, "127.0.0.1:1".parse().unwrap());
        let (parts, _) = req.into_parts();
        let w = context.answer_wait.get_or_init(Default::default);
        w.stream
            .set(StreamWait::new(
                ProxyStreamProtocol::OpenAiChat,
                Instant::now(),
                false,
            ))
            .unwrap();
        w.schedule(Some(Instant::now()));
        let mut pending: BoxFuture<'_, ()> = Box::pin(std::future::pending());
        assert!(w.before_open(&mut pending).await.is_none());
        assert!(w.stream_open());
        assert!(!committed(&parts));
        assert!(!w.sent());
    }

    #[tokio::test(start_paused = true)]
    async fn early_headers_wait_until_90_and_fast_bytes_disable_all_comments() {
        for first in [89, 200] {
            let chunks = async_stream::stream! {
                tokio::time::sleep(Duration::from_secs(first)).await;
                yield Ok::<_, std::io::Error>("data: {}\n\n");
                tokio::time::sleep(Duration::from_secs(31)).await;
                yield Ok("data: [DONE]\n\n");
            };
            let start = Instant::now();
            let body = sse(
                ProxyStreamProtocol::OpenAiChat,
                std::future::ready(Body::from_stream(chunks)),
                Comments::IfSilent(start + START),
            );
            let bytes = axum::body::to_bytes(body, 1024).await.unwrap();
            let ping = ": keepalive\n\n";
            let (before, after) = if first == 89 { (0, 0) } else { (8, 2) };
            assert_eq!(
                bytes,
                format!(
                    "{}data: {{}}\n\n{}data: [DONE]\n\n",
                    ping.repeat(before),
                    ping.repeat(after)
                )
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn sse_ticks_only_at_complete_boundaries_and_stops_at_terminal() {
        for (protocol, end) in [
            (
                ProxyStreamProtocol::OpenAiResponses,
                "data: {\"type\":\"response.completed\"}\n\n",
            ),
            (ProxyStreamProtocol::OpenAiChat, "data: [DONE]\n\n"),
            (
                ProxyStreamProtocol::AnthropicMessages,
                "event: message_stop\ndata: {}\n\n",
            ),
        ] {
            let result = async move {
                let chunks = async_stream::stream! {
                    for part in ["data: {", "}\r\n\r", "\n", end] {
                        yield Ok::<_, std::io::Error>(part);
                        tokio::time::sleep(INTERVAL + Duration::from_secs(1)).await;
                    }
                };
                Body::from_stream(chunks)
            };
            let bytes = axum::body::to_bytes(sse(protocol, result, Comments::Now), 1024)
                .await
                .unwrap();
            assert_eq!(
                bytes,
                format!(": keepalive\n\ndata: {{}}\r\n\r\n: keepalive\n\n{end}")
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ready_reply_wins_the_deadline_and_blanks_use_the_same_future() {
        let wait = Wait::default();
        wait.schedule(Some(Instant::now()));
        let mut on_time: BoxFuture<'_, _> = Box::pin(tokio::time::sleep(START));
        assert_eq!(wait.before_open(&mut on_time).await, Some(()));
        assert!(!wait.sent());

        let wait = Wait::default();
        wait.schedule(Some(Instant::now()));
        let mut later: BoxFuture<'_, _> = Box::pin(async {
            tokio::time::sleep(START + INTERVAL * 2).await;
            Ok(Bytes::from_static(b" { }"))
        });
        assert!(wait.before_open(&mut later).await.is_none());
        assert!(wait.sent());
        let r = with_unified_api_cors(open_json(later));
        assert_eq!(r.headers()[header::CACHE_CONTROL], CACHE);
        assert!(r.extensions().get::<Open>().is_some());
        let data = axum::body::to_bytes(r.into_body(), 64).await.unwrap();
        assert_eq!(data, "\n \n { }");
    }
}
