//! Buyer HTTP edge only. The order future stays on the request or its body.
use super::*;
use crate::{
    ServerState,
    proxy::long_answer,
    proxy_stream::{ProxyStreamDetector, ProxyStreamProtocol, ResponseFields, stream_error_frame},
    server_state::DashboardSnapshotCache,
};
use axum::{
    body::{Body, Bytes, to_bytes},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, future::BoxFuture};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::time::Instant;

pub(super) type Call = BoxFuture<'static, Result<Response>>;

/// Marks a reply as private without dropping the `no-transform` of a reply that is kept open.
pub(super) fn no_store(response: &mut Response) {
    if response.extensions().get::<long_answer::Open>().is_some() {
        return;
    }
    let kept = response.headers().get(header::CACHE_CONTROL);
    let cache = if kept.is_some_and(|h| h == long_answer::CACHE || h == PRIVATE_KEPT) {
        PRIVATE_KEPT
    } else {
        "private, no-store"
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static(cache),
    );
}
const PRIVATE_KEPT: &str = "private, no-store, no-transform";

pub(super) enum Entry {
    Share,
    Buyer {
        received: Instant,
        origin: String,
        zh: bool,
        dashboard: Option<Arc<DashboardSnapshotCache>>,
    },
}

pub(super) struct Progress {
    received: Instant,
    wait: long_answer::Wait,
    order: OnceLock<Order>,
}

impl Progress {
    pub(super) fn admit(&self, order: Order) -> &Order {
        let order = self.order.get_or_init(|| order);
        if !order.stream || order.protocol().is_some() {
            self.wait.schedule(Some(self.received));
        }
        order
    }
}

pub(super) struct Order {
    api: Api,
    stream: bool,
    id: String,
    model: String,
    fields: String,
    removed: Mutex<(String, String)>,
}

impl Order {
    pub(super) fn new(api: Api, stream: bool, id: &str, fields: String, model: &str) -> Self {
        Self {
            api,
            stream,
            id: id.into(),
            model: model.into(),
            fields,
            removed: Mutex::default(),
        }
    }

    fn protocol(&self) -> Option<ProxyStreamProtocol> {
        // Google SDKs match data: at the start of the buffer, so even one comment breaks Gemini.
        if !self.stream || self.api == Api::Gemini {
            return None;
        }
        ProxyStreamProtocol::from_path(&self.api.path("", true))
    }

    // A replacement seller may support a different set of tools and files.
    pub(super) fn removed(&self, tools: String, files: String) {
        *self.removed.lock().unwrap() = (tools, files);
    }

    pub(super) fn add_headers(&self, response: &mut Response) {
        response
            .headers_mut()
            .insert("x-tokenswitch-order-id", self.id.parse().unwrap());
        if response.status().is_server_error() {
            // Retrying could create a second order with the first still running.
            response
                .headers_mut()
                .insert("x-should-retry", header::HeaderValue::from_static("false"));
        }
        let (tools, files) = &*self.removed.lock().unwrap();
        for (name, value) in [
            ("x-tokenswitch-removed-tools", tools),
            ("x-tokenswitch-removed-fields", &self.fields),
            ("x-tokenswitch-removed-files", files),
        ] {
            if !value.is_empty()
                && let Ok(v) = value.parse()
            {
                response.headers_mut().insert(name, v);
            }
        }
    }
}

impl Entry {
    pub(super) fn buyer(
        state: &ServerState,
        h: &HeaderMap,
        received: Instant,
        preview: bool,
    ) -> Self {
        Self::Buyer {
            received,
            origin: state.config.web_origin(),
            zh: crate::proxy::chinese(h.get(header::ACCEPT_LANGUAGE)),
            dashboard: preview.then(|| state.dashboard_cache.clone()),
        }
    }

    pub(super) fn run(self, execute: impl FnOnce(Option<Arc<Progress>>) -> Call) -> Call {
        let Self::Buyer {
            received,
            origin,
            zh,
            dashboard,
        } = self
        else {
            // continue_share already has the Share or gateway HTTP edge.
            return execute(None);
        };
        let progress = Arc::new(Progress {
            received,
            wait: Default::default(),
            order: OnceLock::new(),
        });
        let mut forward = execute(Some(progress.clone()));
        Box::pin(async move {
            if let Some(result) = progress.wait.before_open(&mut forward).await {
                let mut response = result?;
                if let Some(protocol) = progress.order.get().and_then(Order::protocol)
                    && response.status().is_success()
                {
                    response.headers_mut().insert(
                        header::CACHE_CONTROL,
                        header::HeaderValue::from_static(long_answer::CACHE),
                    );
                    let body = std::mem::replace(response.body_mut(), Body::empty());
                    *response.body_mut() = sse(protocol, std::future::ready(body), false);
                }
                return Ok(response);
            }
            let order = progress.order.get().unwrap();
            let api = order.api;
            let id = order.id.clone();
            let model = order.model.clone();
            let protocol = order.protocol();
            let result = async move {
                let r = forward.await.unwrap_or_else(IntoResponse::into_response);
                if r.status().is_success() {
                    if let Some(cache) = dashboard {
                        cache.invalidate();
                    }
                    return r.into_body();
                }
                Body::from(failure(r, api, protocol, &id, &origin, zh, model).await)
            };
            let mut response = match protocol {
                Some(protocol) => {
                    long_answer::open_response("text/event-stream", sse(protocol, result, true))
                }
                None => long_answer::open_json(async move {
                    to_bytes(result.await, inference::MAX_RESPONSE)
                        .await
                        .map_err(std::io::Error::other)
                }),
            };
            order.add_headers(&mut response);
            Ok(response)
        })
    }
}

// Downstream of relay and its delivery observer. No channel, no queued ticks.
// The same pending future is polled before each timer, including before headers.
fn sse(
    protocol: ProxyStreamProtocol,
    result: impl Future<Output = Body> + Send + 'static,
    early: bool,
) -> Body {
    const COMMENT: Bytes = Bytes::from_static(b": keepalive\n\n");
    let mut next = Instant::now() + long_answer::INTERVAL;
    Body::from_stream(async_stream::stream! {
        let chunks = futures_util::stream::once(result).map(Body::into_data_stream).flatten();
        tokio::pin!(chunks);
        if early {
            next = Instant::now() + long_answer::INTERVAL;
            yield Ok(COMMENT);
        }
        let mut detector = Some(ProxyStreamDetector::new(protocol));
        loop {
            let item = tokio::select! {
                biased;
                item = chunks.next() => item,
                _ = tokio::time::sleep_until(next), if detector.as_ref().is_some_and(ProxyStreamDetector::between_events) => {
                    next = Instant::now() + long_answer::INTERVAL;
                    yield Ok(COMMENT);
                    continue;
                }
            };
            let Some(chunk) = item else { break };
            if let Ok(bytes) = &chunk && !bytes.is_empty() {
                next = Instant::now() + long_answer::INTERVAL;
                if let Some(d) = &mut detector
                    && !d.push(bytes).is_ok_and(|o| o.terminal_chunk_end.is_none())
                {
                    // After a terminal or an oversized event, only pass through.
                    detector = None;
                }
            }
            yield chunk;
        }
    })
}

async fn failure(
    r: Response,
    api: Api,
    protocol: Option<ProxyStreamProtocol>,
    id: &str,
    origin: &str,
    zh: bool,
    model: String,
) -> Bytes {
    // Only the Router's machine code survives. Never forward a message or details.
    let (parts, body) = r.into_parts();
    let raw = to_bytes(body, inference::MAX_RESPONSE)
        .await
        .unwrap_or_default();
    let v = serde_json::from_slice::<Value>(&raw).unwrap_or_default();
    let code = parts
        .headers
        .get("x-tokenswitch-error-code")
        .and_then(|v| v.to_str().ok())
        .or_else(|| v["code"].as_str())
        .or_else(|| v["error"]["code"].as_str())
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
        .unwrap_or("api_error");
    let link = format!("{origin}/token-market/?view=usage&order={id}");
    let message = if zh {
        format!("这次回答没有完成。是否收费以订单 {id} 为准：{link}")
    } else {
        format!("This answer didn't finish. See order {id} for any charge: {link}")
    };
    if protocol.is_some() {
        return stream_error_frame(
            protocol,
            code,
            &message,
            parts.status.as_u16(),
            &ResponseFields::new(Some(model)),
        );
    }
    crate::key_errors::protocol_body(
        &api.path("", false),
        parts.status,
        json!({"code":code,"message":message}),
    )
    .to_string()
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::to_bytes, http::StatusCode, response::IntoResponse};
    use std::time::Duration;
    use tokio::time::{advance, sleep};

    const OK: &str = " { \"answer\":42 }\n";
    const URL: &str = "https://router.test/token-market/?view=usage&order=o1";

    fn buyer(zh: bool) -> Entry {
        Entry::Buyer {
            received: Instant::now(),
            origin: "https://router.test".into(),
            zh,
            dashboard: None,
        }
    }

    fn delayed(entry: Entry, api: Api, stream: bool, seconds: u64, reply: Response) -> Call {
        entry.run(move |progress| {
            Box::pin(async move {
                if let Some(p) = progress {
                    let order = p.admit(Order::new(api, stream, "o1", "extra".into(), "requested"));
                    order.removed("web_search".into(), "1".into());
                }
                sleep(Duration::from_secs(seconds)).await;
                Ok(reply)
            })
        })
    }

    async fn bytes(r: Response) -> Bytes {
        to_bytes(r.into_body(), 8192).await.unwrap()
    }

    fn rejected() -> Response {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({
                "code":"model_temporarily_unavailable", "message":"private upstream",
                "details":{"host":"http://internal"}
            })),
        )
            .into_response()
    }

    #[test]
    fn private_replies_keep_no_transform_only_when_they_are_kept_open() {
        for (before, after) in [
            (None, "private, no-store"),
            (Some("no-store"), "private, no-store"),
            (Some(long_answer::CACHE), PRIVATE_KEPT),
            // The web trial passes both the inference entry and the console layer.
            (Some(PRIVATE_KEPT), PRIVATE_KEPT),
        ] {
            let mut r = StatusCode::OK.into_response();
            if let Some(h) = before {
                r.headers_mut()
                    .insert(header::CACHE_CONTROL, header::HeaderValue::from_static(h));
            }
            no_store(&mut r);
            assert_eq!(r.headers()[header::CACHE_CONTROL], after);
        }
        let mut early = StatusCode::OK.into_response();
        early.extensions_mut().insert(long_answer::Open);
        early.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static(long_answer::CACHE),
        );
        no_store(&mut early);
        assert_eq!(early.headers()[header::CACHE_CONTROL], long_answer::CACHE);
    }

    #[tokio::test(start_paused = true)]
    async fn first_89_seconds_preserve_exact_reply_and_retry_advice() {
        for api in Api::ALL {
            for status in [200, 402, 429, 503] {
                let r = Response::builder()
                    .status(status)
                    .header("x-should-retry", "false")
                    .header("retry-after", "7")
                    .header("content-length", OK.len())
                    .body(Body::from(OK))
                    .unwrap();
                let headers = r.headers().clone();
                let r = delayed(buyer(false), api, false, 89, r).await.unwrap();
                assert_eq!(r.status(), status);
                assert_eq!(r.headers(), &headers);
                assert_eq!(bytes(r).await, OK);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn slow_json_has_only_known_headers_blanks_and_original_document() {
        for api in Api::ALL {
            let mut call = delayed(buyer(false), api, false, 123, OK.into_response());
            assert!(futures_util::poll!(&mut call).is_pending());
            advance(Duration::from_secs(91)).await;
            let r = call.await.unwrap();
            assert_eq!(r.status(), 200);
            let h = r.headers();
            assert_eq!(h[header::CONTENT_TYPE], "application/json");
            assert_eq!(h[header::CACHE_CONTROL], "no-store, no-transform");
            assert_eq!(h["x-accel-buffering"], "no");
            assert_eq!(h["x-tokenswitch-order-id"], "o1");
            assert_eq!(h["x-tokenswitch-removed-tools"], "web_search");
            assert_eq!(h["x-tokenswitch-removed-fields"], "extra");
            assert_eq!(h["x-tokenswitch-removed-files"], "1");
            assert!(!h.contains_key(header::CONTENT_LENGTH));
            assert!(!h.contains_key(header::CONTENT_ENCODING));
            let mut body = r.into_body().into_data_stream();
            let mut all = Vec::new();
            let start = Instant::now();
            for (s, expected) in [(0, "\n"), (15, " \n"), (30, " \n"), (32, OK)] {
                let chunk = body.next().await.unwrap().unwrap();
                assert_eq!(chunk, expected);
                assert_eq!(start.elapsed().as_secs(), s);
                all.extend_from_slice(&chunk);
            }
            assert!(body.next().await.is_none());
            assert_eq!(serde_json::from_slice::<Value>(&all).unwrap()["answer"], 42);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn wait_for_admission_even_past_deadline_but_do_not_restart_the_clock() {
        for admitted in [false, true] {
            let start = Instant::now();
            let r = buyer(false)
                .run(move |progress| {
                    Box::pin(async move {
                        sleep(Duration::from_secs(101)).await;
                        if admitted {
                            progress.unwrap().admit(Order::new(
                                Api::Responses,
                                false,
                                "o1",
                                String::new(),
                                "requested",
                            ));
                            sleep(Duration::from_secs(40)).await;
                        }
                        Ok(rejected())
                    })
                })
                .await
                .unwrap();
            assert_eq!(start.elapsed().as_secs(), 101);
            assert_eq!(r.status(), if admitted { 200 } else { 503 });
        }
    }

    #[tokio::test(start_paused = true)]
    async fn late_json_keeps_only_protocol_code_and_localized_order_link() {
        for api in Api::ALL {
            for zh in [false, true] {
                let r = delayed(buyer(zh), api, false, 91, rejected())
                    .await
                    .unwrap();
                assert_eq!(r.status(), 200);
                let raw = bytes(r).await;
                let v = serde_json::from_slice::<Value>(&raw).unwrap();
                let message = if zh {
                    format!("这次回答没有完成。是否收费以订单 o1 为准：{URL}")
                } else {
                    format!("This answer didn't finish. See order o1 for any charge: {URL}")
                };
                assert_eq!(v["message"], message);
                assert_eq!(v["error"]["message"], message);
                assert_eq!(v["code"], "model_temporarily_unavailable");
                match api {
                    Api::Messages => assert_eq!(v["error"]["type"], "overloaded_error"),
                    Api::Gemini => assert_eq!(v["error"]["code"], 503),
                    _ => assert_eq!(v["error"]["code"], v["code"]),
                }
                assert!(!v.to_string().contains("private"));
                assert!(!v.to_string().contains("internal"));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn queued_lock_is_polled_across_the_deadline_and_each_tick() {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let held = lock.clone().lock_owned().await;
        let mut call = buyer(false).run(move |p| {
            Box::pin(async move {
                p.unwrap().admit(Order::new(
                    Api::Responses,
                    false,
                    "o1",
                    String::new(),
                    "requested",
                ));
                let _guard = lock.lock().await;
                Ok(OK.into_response())
            })
        });
        assert!(futures_util::poll!(&mut call).is_pending());
        advance(Duration::from_secs(91)).await;
        let mut body = call.await.unwrap().into_body().into_data_stream();
        assert_eq!(body.next().await.unwrap().unwrap(), "\n");
        assert_eq!(body.next().await.unwrap().unwrap(), " \n");
        drop(held);
        assert_eq!(body.next().await.unwrap().unwrap(), OK);
    }

    #[tokio::test(start_paused = true)]
    async fn continue_share_has_only_the_share_wait() {
        let mut call = delayed(Entry::Share, Api::Responses, false, 108, OK.into_response());
        let wait = long_answer::Wait::default();
        wait.schedule(Some(Instant::now()));
        assert!(wait.before_open(&mut call).await.is_none());
        let outer = long_answer::open_json(async move {
            let inner = call.await.unwrap();
            assert!(inner.extensions().get::<long_answer::Open>().is_none());
            Ok(bytes(inner).await)
        });
        assert_eq!(bytes(outer).await, format!("\n \n{OK}"));
    }

    const PING: &str = ": keepalive\n\n";

    fn stream() -> (tokio::sync::mpsc::Sender<&'static str>, Response) {
        let (tx, rx) = tokio::sync::mpsc::channel::<&'static str>(1);
        let chunks = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|s| {
                (
                    Ok::<_, std::io::Error>(Bytes::from_static(s.as_bytes())),
                    rx,
                )
            })
        });
        let r = (
            [
                (header::CONTENT_TYPE, "text/event-stream"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            Body::from_stream(chunks),
        )
            .into_response();
        (tx, r)
    }

    #[tokio::test(start_paused = true)]
    async fn comments_only_between_complete_events_and_never_after_terminal() {
        for (api, end) in [
            (
                Api::Responses,
                "data: {\"type\":\"response.completed\"}\n\n",
            ),
            (Api::Chat, "data: [DONE]\n\n"),
            (Api::Messages, "event: message_stop\ndata: {}\r\n\r\n"),
        ] {
            let (tx, r) = stream();
            let r = delayed(buyer(false), api, true, 1, r).await.unwrap();
            assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store, no-transform");
            let mut body = r.into_body().into_data_stream();
            let start = Instant::now();
            assert_eq!(body.next().await.unwrap().unwrap(), PING);
            assert_eq!(start.elapsed().as_secs(), 15);
            let mut data = Vec::new();
            for (chunk, boundary) in [
                ("data: {", false),
                ("}\n", false),
                ("\n", true),
                ("data: {}\r\n\r", false),
                ("\n", true),
                ("data: {}\n\ndata: ", false),
                ("{}\r\n\r\n", true),
                (end, false),
                (": upstream\n\n", false),
            ] {
                tx.send(chunk).await.unwrap();
                let got = body.next().await.unwrap().unwrap();
                assert_eq!(got, chunk);
                data.extend_from_slice(&got);
                advance(Duration::from_secs(14)).await;
                assert!(futures_util::poll!(body.next()).is_pending());
                advance(Duration::from_secs(1)).await;
                if boundary {
                    assert_eq!(body.next().await.unwrap().unwrap(), PING);
                } else {
                    advance(Duration::from_secs(40)).await;
                    assert!(futures_util::poll!(body.next()).is_pending());
                }
            }
            drop(tx);
            assert!(body.next().await.is_none());
            assert_eq!(data,format!("data: {{}}\n\ndata: {{}}\r\n\r\ndata: {{}}\n\ndata: {{}}\r\n\r\n{end}: upstream\n\n").into_bytes());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn late_stream_resumes_without_a_backlog_and_a_partial_stream_just_ends() {
        let (tx, r) = stream();
        let start = Instant::now();
        let r = delayed(buyer(false), Api::Responses, true, 125, r)
            .await
            .unwrap();
        assert_eq!(start.elapsed().as_secs(), 90);
        assert_eq!(r.status(), 200);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "text/event-stream");
        assert_eq!(r.headers()["x-tokenswitch-order-id"], "o1");
        let mut body = r.into_body().into_data_stream();
        assert_eq!(body.next().await.unwrap().unwrap(), PING);
        assert_eq!(body.next().await.unwrap().unwrap(), PING);
        assert_eq!(start.elapsed().as_secs(), 105);
        advance(Duration::from_secs(200)).await;
        assert_eq!(body.next().await.unwrap().unwrap(), PING);
        assert!(futures_util::poll!(body.next()).is_pending());
        advance(Duration::from_secs(13)).await;
        tx.send("data: {}\n\n").await.unwrap();
        assert_eq!(body.next().await.unwrap().unwrap(), "data: {}\n\n");
        advance(Duration::from_secs(3)).await;
        assert!(futures_util::poll!(body.next()).is_pending());
        drop(tx);
        assert!(body.next().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn late_stream_failure_uses_the_callers_error_frame_and_ends_normally() {
        for (api, zh) in [
            (Api::Responses, false),
            (Api::Responses, true),
            (Api::Chat, true),
            (Api::Messages, true),
        ] {
            let r = delayed(buyer(zh), api, true, 106, rejected())
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
            let data = String::from_utf8(bytes(r).await.to_vec()).unwrap();
            let frame = data.strip_prefix(&PING.repeat(2)).unwrap();
            assert_eq!(frame.starts_with("event: error\n"), api == Api::Messages);
            assert_eq!(
                frame.starts_with("event: response.failed\n"),
                api == Api::Responses
            );
            assert_eq!(frame.ends_with("data: [DONE]\n\n"), api == Api::Chat);
            let line = frame
                .lines()
                .find_map(|l| l.strip_prefix("data: "))
                .unwrap();
            let v: Value = serde_json::from_str(line).unwrap();
            let error = if api == Api::Responses {
                assert_eq!(frame.matches("data: ").count(), 1);
                assert_eq!(v["type"], "response.failed");
                assert_eq!(v["sequence_number"], 0);
                let r = &v["response"];
                assert!(!r["id"].as_str().unwrap().is_empty());
                assert!(r["created_at"].is_u64());
                assert_eq!(r["object"], "response");
                assert_eq!(r["status"], "failed");
                assert_eq!(r["model"], "requested");
                assert_eq!(r["output"], json!([]));
                &r["error"]
            } else {
                &v["error"]
            };
            assert_eq!(error["code"], "model_temporarily_unavailable");
            assert_eq!(
                error["message"],
                if zh {
                    format!("这次回答没有完成。是否收费以订单 o1 为准：{URL}")
                } else {
                    format!("This answer didn't finish. See order o1 for any charge: {URL}")
                }
            );
            assert!(!frame.contains("private") && !frame.contains("internal"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn gemini_and_share_streams_never_open_early_or_inject_comments() {
        for (entry, api) in [(buyer(false), Api::Gemini), (Entry::Share, Api::Chat)] {
            let (tx, r) = stream();
            let headers = r.headers().clone();
            let start = Instant::now();
            let r = delayed(entry, api, true, 150, r).await.unwrap();
            assert_eq!(start.elapsed().as_secs(), 150);
            assert_eq!(r.headers(), &headers);
            let mut body = r.into_body().into_data_stream();
            for chunk in ["data: {}\n\n", "data: {}\n\n"] {
                advance(Duration::from_secs(180)).await;
                assert!(futures_util::poll!(body.next()).is_pending());
                tx.send(chunk).await.unwrap();
                assert_eq!(body.next().await.unwrap().unwrap(), chunk);
            }
            drop(tx);
            assert!(body.next().await.is_none());
        }
    }
}
