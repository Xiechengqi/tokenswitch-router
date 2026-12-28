//! Terminate the downstream Responses socket at the edge. Every generation
//! is a fresh, bounded POST through the regular routing and settlement path.
use super::*;
use crate::proxy_request_body::{Buffer, Lease};
use axum::extract::{
    FromRequestParts, WebSocketUpgrade,
    ws::{Message, WebSocket},
};
use futures_util::{SinkExt, stream::SplitSink};
use serde_json::json;
use tokio::time::{Instant as WsInstant, sleep_until, timeout};

pub(super) const HEADER: &str = "x-tokenswitch-responses-websocket";
const MAX_FRAME: usize = 8 * 1024 * 1024;
const MAX_EVENT: usize = crate::proxy_stream::MAX_PROXY_RESPONSES_STREAM_EVENT_BYTES;
const PING_PERIOD: Duration = Duration::from_secs(30);
const WARM_TTL: Duration = Duration::from_secs(120);
type Writer = SplitSink<WebSocket, Message>;

#[derive(Clone)]
pub(super) struct Probe;

#[derive(Clone)]
struct Identity(Option<String>);

pub(super) fn probe_response(user_id: Option<String>) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.extensions_mut().insert(Identity(user_id));
    response
}

#[derive(Clone)]
pub(super) struct Turn(pub(super) Option<DirectBinding>);

#[derive(Clone, PartialEq, Eq)]
pub(super) struct DirectBinding(String, String);

impl DirectBinding {
    pub(super) fn from_route(route: &RouteEntry) -> Option<Self> {
        Some(Self(
            route.share_id()?.into(),
            route.installation_id()?.into(),
        ))
    }
}

pub(super) fn requested(req: &Request) -> bool {
    req.method() == axum::http::Method::GET
        && matches!(req.uri().path(), "/v1/responses" | "/responses")
        && req
            .headers()
            .get(header::UPGRADE)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
}

struct Session {
    state: ServerState,
    peer: SocketAddr,
    client_ip: std::net::IpAddr,
    unified: bool,
    direct: Option<DirectBinding>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    limit: usize,
}

impl Session {
    async fn dispatch(&self, mut req: Request) -> Response {
        let context = BodyContext::attach(&mut req, self.peer);
        let response = if self.unified {
            user_model_proxy_handler_inner(self.state.clone(), self.peer, req).await
        } else {
            let response = proxy_handler_inner(self.state.clone(), self.peer, req).await;
            Box::pin(refusals::finish(&self.state, self.peer, response)).await
        };
        context.finish(response)
    }

    fn turn(&self, body: Vec<u8>) -> impl Stream<Item = (String, bool)> + '_ {
        async_stream::stream! {
            let mut req = Request::new(Body::from(body));
            *req.method_mut() = axum::http::Method::POST;
            *req.uri_mut() = self.uri.clone();
            *req.headers_mut() = self.headers.clone();
            req.extensions_mut().insert(Turn(self.direct.clone()));
            let response = self.dispatch(req).await;
            let status = response.status();
            if !status.is_success() {
                let detail = axum::body::to_bytes(response.into_body(), 64 * 1024)
                    .await
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
                let mut event = error(status.as_u16(), "request_failed");
                if let Some(e) = detail
                    .as_ref()
                    .and_then(|v| v.get("error"))
                    .filter(|v| v.is_object())
                {
                    event["error"] = e.clone();
                }
                yield (event.to_string(), true);
                return;
            }
            if !is_event_stream_response(response.headers()) {
                yield (error(502, "expected_responses_stream").to_string(), true);
                return;
            }
            let mut stream = response.into_body().into_data_stream();
            let memory = self.state.config.proxy_stream.request_memory_budget_bytes();
            let budget = &self.state.proxy.request_body_budget;
            let Ok(mut buffer) = Buffer::new(budget, 0, memory) else {
                yield (error(503, "responses_buffer_limit").to_string(), true);
                return;
            };
            let mut scan = 0;
            while let Some(Ok(chunk)) = stream.next().await {
                if buffer.append(&chunk, MAX_EVENT, memory).is_err() {
                    yield (error(503, "responses_buffer_limit").to_string(), true);
                    return;
                }
                let mut consumed = 0;
                while let Some((end, sep)) =
                    crate::proxy_stream::next_event_boundary(buffer.as_ref(), scan)
                {
                    let Ok(event) = frame(&buffer.as_ref()[consumed..end]) else {
                        yield (error(502, "invalid_responses_stream").to_string(), true);
                        return;
                    };
                    consumed = end + sep;
                    scan = consumed;
                    if let Some((text, terminal)) = event {
                        yield (text, terminal);
                        if terminal {
                            return;
                        }
                    }
                }
                buffer.discard_prefix(consumed);
                scan = buffer.as_ref().len().saturating_sub(3);
            }
            yield (error(502, "incomplete_responses_stream").to_string(), true);
        }
    }

    async fn run(self, socket: WebSocket) -> Result<(), ()> {
        let (mut writer, mut reader) = socket.split();
        let mut warm: Option<(String, Value, Lease)> = None;
        let idle = Duration::from_secs(
            self.state
                .config
                .proxy_stream
                .responses_ws_idle_timeout_secs,
        );
        let mut deadline = WsInstant::now() + idle;
        let mut warm_deadline = deadline;
        let mut ping = tokio::time::interval_at(WsInstant::now() + PING_PERIOD, PING_PERIOD);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            // Prioritize deadlines even when control frames are always ready.
            let message = tokio::select! {
                biased;
                _ = sleep_until(deadline) => {
                    drop(warm);
                    write(&mut writer, Message::Close(Some(axum::extract::ws::CloseFrame {
                        code: axum::extract::ws::close_code::NORMAL,
                        reason: "idle timeout".into(),
                    }))).await?;
                    break;
                }
                _ = sleep_until(warm_deadline), if warm.is_some() => {
                    warm = None;
                    continue;
                }
                _ = ping.tick() => {
                    write(&mut writer, Message::Ping(Vec::new())).await?;
                    continue;
                }
                incoming = reader.next() => match incoming {
                    Some(Ok(message)) => message,
                    _ => break,
                }
            };
            let raw = match message {
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Text(text) => text.into_bytes(),
                Message::Binary(bytes) => bytes,
            };
            deadline = WsInstant::now() + idle;
            // Per-message dispatch enters below the HTTP middleware. A
            // dynamic IP block must also apply to already open connections.
            if self
                .state
                .dynamic
                .read()
                .await
                .is_ip_blacklisted(self.client_ip)
            {
                self.state
                    .ip_blacklist_stats
                    .record(self.client_ip, self.uri.path());
                send(&mut writer, error(403, "ip_blacklisted").to_string()).await?;
                continue;
            }
            let Ok(lease) = self.state.proxy.request_body_budget.reserve(
                raw.len().saturating_mul(3),
                self.state.config.proxy_stream.request_memory_budget_bytes(),
            ) else {
                send(&mut writer, error(503, "request_memory_limit").to_string()).await?;
                continue;
            };
            let Ok(envelope) = serde_json::from_slice::<Value>(&raw) else {
                send(&mut writer, error(400, "invalid_json").to_string()).await?;
                continue;
            };
            drop(raw);
            let Some(mut body) = create_payload(envelope) else {
                send(
                    &mut writer,
                    error(400, "expected_response_create").to_string(),
                )
                .await?;
                continue;
            };
            // generate:false is a connection warmup, never a billable POST.
            // An immediate continuation may reference its input exactly once.
            if body["generate"] == false {
                if body["model"].as_str().is_none_or(|m| m.trim().is_empty())
                    || !body["previous_response_id"].is_null()
                    || !body["input"].is_null() && !body["input"].is_array()
                {
                    send(&mut writer, error(400, "unsupported_prewarm").to_string()).await?;
                    continue;
                }
                let id = format!("resp_warm_{}", Uuid::new_v4().simple());
                for (seq, status) in ["in_progress", "completed"].into_iter().enumerate() {
                    let kind = if seq == 0 {
                        "response.created"
                    } else {
                        "response.completed"
                    };
                    let event = json!({
                        "type": kind, "sequence_number": seq,
                        "response": {
                            "id": id, "object": "response", "created_at": Utc::now().timestamp(),
                            "status": status, "model": body["model"], "output": []
                        }
                    });
                    send(&mut writer, event.to_string()).await?;
                }
                warm_deadline = WsInstant::now() + WARM_TTL;
                warm = Some((id, body, lease));
                continue;
            }
            if let Some((id, mut pre, _lease)) = warm.take()
                && WsInstant::now() < warm_deadline
                && body["previous_response_id"].as_str() == Some(id.as_str())
            {
                if !body["input"].is_array()
                    || !body["model"].is_null() && body["model"] != pre["model"]
                {
                    send(
                        &mut writer,
                        error(400, "invalid_prewarm_continuation").to_string(),
                    )
                    .await?;
                    continue;
                }
                let mut input = pre["input"].take();
                if input.is_null() {
                    input = json!([]);
                }
                input
                    .as_array_mut()
                    .unwrap()
                    .append(body["input"].as_array_mut().unwrap());
                body["input"] = input;
                body.as_object_mut().unwrap().remove("previous_response_id");
                pre.as_object_mut()
                    .unwrap()
                    .extend(std::mem::take(body.as_object_mut().unwrap()));
                body = pre;
            }
            if body["previous_response_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("resp_warm_"))
            {
                let mut event = error(409, "previous_response_not_found");
                event["error"]["param"] = "previous_response_id".into();
                send(&mut writer, event.to_string()).await?;
                continue;
            }
            body.as_object_mut().unwrap().remove("generate");
            body["stream"] = true.into();
            let bytes = serde_json::to_vec(&body).map_err(|_| ())?;
            drop(body);
            drop(lease);
            if bytes.len() > self.limit {
                send(&mut writer, error(413, "request_too_large").to_string()).await?;
                continue;
            }
            // Keep polling the reader even for a continuously ready stream.
            // Drop the accepted turn before acknowledging cancellation.
            let cancelled = {
                let turn = self.turn(bytes);
                tokio::pin!(turn);
                loop {
                    tokio::select! {
                        _ = ping.tick() => write(&mut writer, Message::Ping(Vec::new())).await?,
                        event = turn.next() => {
                            let Some((text, terminal)) = event else { break false };
                            send(&mut writer, text).await?;
                            if terminal {
                                break false;
                            }
                        },
                        incoming = reader.next() => {
                            let cancel = match incoming {
                                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                                Some(Ok(Message::Text(text))) => is_cancel(text.as_bytes()),
                                Some(Ok(Message::Binary(bytes))) => is_cancel(&bytes),
                                _ => return Ok(()),
                            };
                            if cancel {
                                break true;
                            }
                            // Never queue or replay a concurrent generation.
                            send(&mut writer, error(409, "response_in_progress").to_string()).await?;
                        }
                    }
                }
            };
            deadline = WsInstant::now() + idle;
            if cancelled {
                send(&mut writer, error(499, "response_cancelled").to_string()).await?;
            }
        }
        Ok(())
    }
}

fn create_payload(mut envelope: Value) -> Option<Value> {
    if envelope["type"] != "response.create" {
        return None;
    }
    let fields = envelope.as_object_mut()?;
    fields.remove("type");
    let body = if let Some(nested) = fields.remove("response") {
        // Reject ambiguous controls instead of losing a generate:false
        // flag while unwrapping a nested response and billing a warmup.
        if fields.keys().any(|k| k != "event_id") || !nested.is_object() {
            return None;
        }
        nested
    } else {
        envelope
    };
    if body.get("generate").is_some_and(|v| !v.is_boolean()) {
        return None;
    }
    Some(body)
}

fn is_cancel(bytes: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Control<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
    }
    serde_json::from_slice::<Control<'_>>(bytes).is_ok_and(|v| v.kind == "response.cancel")
}

fn frame(bytes: &[u8]) -> Result<Option<(String, bool)>, ()> {
    let text = std::str::from_utf8(bytes).map_err(|_| ())?;
    let data = text
        .lines()
        .filter_map(|l| l.strip_prefix("data:").map(str::trim_start))
        .collect::<Vec<_>>()
        .join("\n");
    if data.is_empty() || data.trim() == "[DONE]" {
        return Ok(None);
    }
    #[derive(serde::Deserialize)]
    struct Event {
        #[serde(rename = "type")]
        kind: String,
    }
    let event: Event = serde_json::from_str(&data).map_err(|_| ())?;
    let kind = event.kind.as_str();
    Ok(Some((
        data,
        matches!(
            kind,
            "response.completed"
                | "response.failed"
                | "response.incomplete"
                | "response.cancelled"
                | "response.canceled"
                | "error"
        ),
    )))
}

fn error(status: u16, code: &str) -> Value {
    json!({"type":"error","status":status,"error":{"code":code,"message":code,"type":if status<500 {"invalid_request_error"}else{"server_error"}}})
}
async fn send(writer: &mut Writer, text: String) -> Result<(), ()> {
    write(writer, Message::Text(text)).await
}

async fn write(writer: &mut Writer, message: Message) -> Result<(), ()> {
    timeout(Duration::from_secs(30), writer.send(message))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

pub(super) async fn upgrade(
    state: ServerState,
    peer: SocketAddr,
    req: Request,
    unified: bool,
) -> Response {
    let (mut parts, _) = req.into_parts();
    let upgrade = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(upgrade) => upgrade,
        Err(e) => return e.into_response(),
    };
    let client_ip = crate::client_meta::extract_client_metadata(&parts.headers, peer)
        .ip
        .and_then(|ip| ip.parse().ok())
        .unwrap_or_else(|| peer.ip());
    let mut headers = parts.headers.clone();
    let listed = connection_listed_header_names(&headers);
    let drop_names = headers
        .keys()
        .filter(|name| {
            let n = name.as_str();
            is_hop_by_hop_header(n)
                || listed.contains(n)
                || n.starts_with("sec-websocket-")
                || matches!(
                    n,
                    "content-length" | "content-encoding" | "expect" | "cookie" | HEADER
                )
        })
        .cloned()
        .collect::<Vec<_>>();
    for name in drop_names {
        headers.remove(name);
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(
        header::ACCEPT,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    // WebSocket negotiation does not apply to the internal SSE POST.
    if let Some(beta) = headers.get("openai-beta").and_then(|v| v.to_str().ok()) {
        let filtered = beta
            .split(',')
            .map(str::trim)
            .filter(|item| !item.starts_with("responses_websockets="))
            .collect::<Vec<_>>()
            .join(", ");
        headers.remove("openai-beta");
        if !filtered.is_empty()
            && let Ok(value) = HeaderValue::from_str(&filtered)
        {
            headers.insert("openai-beta", value);
        }
    }
    let mut uri = parts.uri.clone().into_parts();
    if parts.uri.path() == "/responses" {
        let path = parts.uri.path_and_query().unwrap();
        uri.path_and_query = Some(format!("/v1{path}").parse().unwrap());
    }
    let uri = axum::http::Uri::from_parts(uri).unwrap();
    parts.uri = uri.clone();
    parts.headers = headers.clone();
    parts.extensions.insert(Probe);
    let limit = state
        .config
        .proxy_stream
        .request_body_limit_bytes()
        .min(MAX_FRAME);
    let mut session = Session {
        direct: None,
        client_ip,
        state,
        peer,
        unified,
        headers,
        uri,
        limit,
    };
    let auth = session
        .dispatch(Request::from_parts(parts, Body::empty()))
        .await;
    if auth.status() != StatusCode::NO_CONTENT {
        return auth;
    }
    if !unified {
        let Some(binding) = auth.extensions().get::<DirectBinding>() else {
            return StatusCode::FORBIDDEN.into_response();
        };
        session.direct = Some(binding.clone());
    }
    let Some(Identity(user_id)) = auth.extensions().get::<Identity>() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let key = match user_id {
        Some(id) => format!("user:{id}"),
        None => format!("ip:{client_ip}"),
    };
    let limit_connections = session
        .state
        .config
        .proxy_stream
        .responses_ws_max_connections;
    let limiter = &session.state.proxy.responses_ws_limiter;
    let Ok(user_slot) = limiter
        .try_acquire(&key, limit_connections.div_ceil(4) as i64)
        .await
    else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let Ok(slot) = limiter
        .try_acquire("global", limit_connections as i64)
        .await
    else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    upgrade
        .max_frame_size(limit)
        .max_message_size(limit)
        .on_upgrade(move |socket| async move {
            let _slots = (slot, user_slot);
            let _ = session.run(socket).await;
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn create_preserves_warmups_and_rejects_mixed_envelopes() {
        let nested = json!({"type":"response.create","response":{"model":"test","generate":false}});
        assert_eq!(create_payload(nested).unwrap()["generate"], false);
        assert!(
            create_payload(
                json!({"type":"response.create","generate":false,"response":{"model":"test"}})
            )
            .is_none()
        );
        assert!(create_payload(json!({"type":"response.create","generate":"false"})).is_none());
        assert!(is_cancel(br#"{"type":"response.cancel"}"#));
        assert!(!is_cancel(br#"{"type":"response.create"}"#));
    }

    #[test]
    fn sse_events_preserve_multiline_data_and_terminal_state() {
        assert!(frame(b": ping").unwrap().is_none());
        assert!(frame(b"data: [DONE]").unwrap().is_none());
        assert!(
            !frame(b"event: response.created\r\ndata: {\"type\":\r\ndata: \"response.created\"}")
                .unwrap()
                .unwrap()
                .1
        );
        assert!(
            frame(b"data: {\"type\":\"response.failed\"}")
                .unwrap()
                .unwrap()
                .1
        );
        assert!(frame(b"data: broken").is_err());
    }
}
