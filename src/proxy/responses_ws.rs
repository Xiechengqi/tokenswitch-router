//! Terminate the downstream Responses socket at the edge. Every generation
//! is a fresh, bounded POST through the regular routing and settlement path.
use super::*;
use crate::proxy_request_body::{Buffer, Lease};
use axum::extract::{
    FromRequestParts, WebSocketUpgrade,
    ws::{Message, WebSocket},
};
use futures_util::{
    SinkExt,
    stream::{FuturesUnordered, SplitSink},
};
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

type BoundTurn = (DirectBinding, crate::ingress_context::IngressContext);

struct Previous {
    id_hash: String,
    model_hash: Option<String>,
    binding: DirectBinding,
}

#[derive(Clone)]
pub(super) struct Turn {
    pub(super) expected: Option<DirectBinding>,
    pub(super) parent: bool,
    connection: String,
    number: u64,
    timing: Arc<StdMutex<responses_trace::Timing>>,
    target: Arc<StdMutex<Option<BoundTurn>>>,
}

impl Turn {
    #[cfg(test)]
    pub(super) fn first() -> Self {
        Self {
            expected: None,
            parent: false,
            connection: "test".into(),
            number: 1,
            timing: Default::default(),
            target: Default::default(),
        }
    }

    pub(super) fn transport(&self, value: &HeaderValue) {
        let transport = match value.as_bytes() {
            b"ws_new" => "ws_new",
            b"ws_reused" => "ws_reused",
            b"ws_delta" => "ws_delta",
            b"http_fallback" => "http_fallback",
            b"http_timeout" => "http_timeout",
            b"http_cooldown" => "http_cooldown",
            b"http_size" => "http_size",
            b"http_bridge" => "http_bridge",
            b"http_capacity" => "http_capacity",
            _ => return,
        };
        self.timing.lock().unwrap().transport = Some(transport);
    }

    fn finish(&self, proxy: &ProxyRegistry) {
        if let Some((binding, ctx)) = self.target.lock().unwrap().as_ref() {
            proxy.responses_traces.record(
                &binding.0,
                &ctx.request_id,
                self.timing.lock().unwrap().clone(),
            );
        }
    }

    pub(super) fn pinned(&self) -> Option<&str> {
        self.expected.as_ref().map(|v| v.0.as_str())
    }

    pub(super) fn bind(
        &self,
        route: &RouteEntry,
        ctx: &mut crate::ingress_context::IngressContext,
    ) {
        let Some(binding) = DirectBinding::from_route(route) else {
            return;
        };
        if route.transport.responses_session.load(Ordering::Acquire)
            && ctx.user_email.is_some()
            && ctx.token_market.is_none()
        {
            ctx.responses_session = Some(crate::ingress_context::ResponsesSession {
                connection: self.connection.clone(),
                turn: self.number,
                generation: route.generation,
                interrupt_request: None,
            });
        }
        *self.target.lock().unwrap() = Some((binding, ctx.clone()));
    }

    async fn interrupt(&self, state: &ServerState, id: String) -> String {
        let reply = timeout(Duration::from_secs(32), self.control(state, &id)).await;
        let code = match reply {
            Ok(Ok(text)) => return text,
            Ok(Err(code)) => code,
            Err(_) => "interrupt_acknowledgement_missing",
        };
        json!({"type":"response.interrupt.failed","response_id":id,"error":{"code":code,"source":"proxy","message":code}}).to_string()
    }

    async fn control(&self, state: &ServerState, id: &str) -> Result<String, &'static str> {
        use crate::ingress_context as ingress;
        const UNSUPPORTED: &str = "interrupt_not_supported";
        const FAILED: &str = "interrupt_acknowledgement_missing";
        let (binding, mut ctx) = self.target.lock().unwrap().clone().ok_or(UNSUPPORTED)?;
        let session = ctx.responses_session.as_mut().ok_or(UNSUPPORTED)?;
        let route = state
            .proxy
            .route_by_share_id(&binding.0)
            .await
            .ok_or(FAILED)?;
        if DirectBinding::from_route(&route).as_ref() != Some(&binding)
            || !route.transport.responses_session.load(Ordering::Acquire)
        {
            return Err(FAILED);
        }
        let _guard = route.acquire();
        let secret = state
            .store
            .ingress_control_secret(&binding.1, Some(&binding.0))
            .await
            .map_err(|_| FAILED)?
            .ok_or(FAILED)?;
        let body = json!({"response_id":id}).to_string();
        session.interrupt_request = Some(std::mem::replace(
            &mut ctx.request_id,
            Uuid::new_v4().to_string(),
        ));
        ctx.issued_at_ms = state.store.client_clock.issued_at_ms(&ctx.installation_id);
        ctx.path_and_query = ingress::WS_INTERRUPT.into();
        ctx.body_sha256 = ingress::body_sha256_hex(body.as_bytes());
        let signed = ingress::sign(ctx, &secret).map_err(|_| FAILED)?;
        let mut response = state
            .proxy_http
            .post(format!("http://{}{}", route.backend, ingress::WS_INTERRUPT))
            .header(ingress::INGRESS_CONTEXT_HEADER, signed.encoded_context)
            .header(ingress::INGRESS_SIGNATURE_HEADER, signed.signature)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|_| FAILED)?;
        state
            .store
            .client_clock
            .observe_response(&binding.1, &response);
        if !response.status().is_success() {
            return Err(if response.status() == StatusCode::CONFLICT {
                UNSUPPORTED
            } else {
                FAILED
            });
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| FAILED)? {
            if bytes.len().saturating_add(chunk.len()) > 16 * 1024 {
                return Err(FAILED);
            }
            bytes.extend_from_slice(&chunk);
        }
        let ack: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
        if ack["response_id"] != id
            || !matches!(
                ack["type"].as_str(),
                Some("response.interrupt.accepted" | "response.interrupt.failed")
            )
            || ack.get("sequence_number").is_some_and(|n| !n.is_u64())
            || (ack["type"] == "response.interrupt.accepted" && !ack["error"].is_null())
            || (ack["type"] == "response.interrupt.failed" && !ack["error"].is_object())
            || !ack.as_object().is_some_and(|v| {
                v.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "type" | "response_id" | "sequence_number" | "error"
                    )
                })
            })
        {
            return Err(FAILED);
        }
        Ok(ack.to_string())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct DirectBinding(String, String, u64);
impl DirectBinding {
    pub(super) fn from_route(route: &RouteEntry) -> Option<Self> {
        Some(Self(
            route.share_id()?.into(),
            route.installation_id()?.into(),
            route.generation,
        ))
    }
}

pub(crate) fn requested(req: &Request) -> bool {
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
        // Each turn has its own upload and start budget. No HTTP keep-open
        // wrapper here: the socket already sends Ping while dispatch waits.
        if req.extensions().get::<Turn>().is_some() {
            context.answer_wait.get_or_init(Default::default);
        }
        let response = if self.unified {
            user_model_proxy_handler_inner(self.state.clone(), self.peer, req).await
        } else {
            long_answer::direct_reply(&self.state, self.peer, req).await
        };
        context.finish(response)
    }

    fn turn<'a>(
        &'a self,
        body: Vec<u8>,
        turn: Turn,
        control_sent: &'a AtomicBool,
    ) -> impl Stream<Item = (String, bool, Option<String>)> + 'a {
        async_stream::stream! {
            let mut req = Request::new(Body::from(body));
            *req.method_mut() = axum::http::Method::POST;
            *req.uri_mut() = self.uri.clone();
            *req.headers_mut() = self.headers.clone();
            let start = Instant::now();
            req.extensions_mut().insert(turn.clone());
            let response = self.dispatch(req).await;
            turn.timing.lock().unwrap().headers_ms = Some(start.elapsed().as_millis() as u64);
            if !response.status().is_success() {
                let response = if control_sent.load(Ordering::Relaxed) {
                    response
                } else {
                    limit_reply::finish(response, self.uri.path(), None).await
                };
                let status = response.status();
                let (parts, body) = response.into_parts();
                let detail = axum::body::to_bytes(body, tool_refusal::BODY_LIMIT)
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
                if status.is_server_error() && turn.target.lock().unwrap().is_some() {
                    if event["error"]["code"] == "request_failed" {
                        event["error"]["code"] = json!("response_outcome_unknown");
                        event["error"]["message"] = json!("The upstream may have processed this request. Check usage before retrying.");
                    }
                    // Preserve the Client's precise error code if available.
                    event["error"]["retryable"] = json!(false);
                }
                if status == StatusCode::TOO_MANY_REQUESTS
                    && event["error"]["type"] == "usage_limit_reached"
                {
                    for name in [limit_reply::PROMO, "retry-after", "x-should-retry"] {
                        if let Some(value) = parts.headers.get(name).and_then(|v| v.to_str().ok()) {
                            event["headers"][name] = json!(value);
                        }
                    }
                }
                // Only the first event can be a refusal. A control error may
                // already have gone out while dispatch was waiting.
                if !control_sent.load(Ordering::Relaxed) && let Some(detail) = detail {
                    tool_refusal::socket(&parts, &detail, &mut event);
                }
                yield (event.to_string(), true, None);
                return;
            }
            if !is_event_stream_response(response.headers()) {
                yield (error(502, "expected_responses_stream").to_string(), true, None);
                return;
            }
            let mut stream = response.into_body().into_data_stream();
            let memory = self.state.config.proxy_stream.request_memory_budget_bytes();
            let budget = &self.state.proxy.request_body_budget;
            let Ok(mut buffer) = Buffer::new(budget, 0, memory) else {
                yield (error(503, "responses_buffer_limit").to_string(), true, None);
                return;
            };
            let mut scan = 0;
            let mut first = true;
            while let Some(Ok(chunk)) = stream.next().await {
                if buffer.append(&chunk, MAX_EVENT, memory).is_err() {
                    yield (error(503, "responses_buffer_limit").to_string(), true, None);
                    return;
                }
                let mut consumed = 0;
                while let Some((end, sep)) =
                    crate::proxy_stream::next_event_boundary(buffer.as_ref(), scan)
                {
                    let Ok(event) = frame(&buffer.as_ref()[consumed..end]) else {
                        yield (error(502, "invalid_responses_stream").to_string(), true, None);
                        return;
                    };
                    consumed = end + sep;
                    scan = consumed;
                    if let Some((mut text, terminal, kind, id)) = event {
                        if first && kind == "error" && !control_sent.load(Ordering::Relaxed)
                            && let Some(reply) = limit_reply::first_event(&text, &self.state.config)
                        {
                            text = reply;
                        }
                        first = false;
                        {
                            let elapsed = start.elapsed().as_millis() as u64;
                            let mut timing = turn.timing.lock().unwrap();
                            if kind == "response.created" {
                                timing.created_ms.get_or_insert(elapsed);
                            }
                            if matches!(kind.as_str(),
                                "response.output_text.delta" | "response.function_call_arguments.delta"
                                | "response.custom_tool_call_input.delta"
                            ) {
                                timing.content_ms.get_or_insert(elapsed);
                            }
                            if terminal {
                                timing.terminal_ms = Some(elapsed);
                            }
                        }
                        yield (text, terminal, id);
                        if terminal {
                            return;
                        }
                    }
                }
                buffer.discard_prefix(consumed);
                scan = buffer.as_ref().len().saturating_sub(3);
            }
            let mut event = error(502, "incomplete_responses_stream");
            event["error"]["message"] = json!("Stream interrupted. The request may have incurred usage. Check before retrying.");
            event["error"]["retryable"] = json!(false);
            yield (event.to_string(), true, None);
        }
    }

    async fn run(self, socket: WebSocket, draining: crate::shutdown::Connection) -> Result<(), ()> {
        let stop = &draining.drain.stop;
        let (mut writer, mut reader) = socket.split();
        let connection = Uuid::new_v4().simple().to_string();
        let mut number = 0u64;
        let mut previous: Option<Previous> = None;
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
                _ = stop.cancelled() => {
                    restart(&mut writer).await?;
                    break;
                }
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
                send(&mut writer, missing_parent()).await?;
                continue;
            }
            body.as_object_mut().unwrap().remove("generate");
            body["stream"] = true.into();
            let digest = |s: &str| crate::ingress_context::body_sha256_hex(s.as_bytes());
            let model_hash = body["model"].as_str().map(digest);
            let parent = match &body["previous_response_id"] {
                Value::Null => None,
                Value::String(id) if !id.is_empty() && id.len() <= 512 && id.trim() == id => {
                    Some(digest(id))
                }
                _ => {
                    send(
                        &mut writer,
                        error(400, "invalid_previous_response_id").to_string(),
                    )
                    .await?;
                    continue;
                }
            };
            let bytes = serde_json::to_vec(&body).map_err(|_| ())?;
            drop(body);
            drop(lease);
            if bytes.len() > self.limit {
                send(&mut writer, error(413, "request_too_large").to_string()).await?;
                continue;
            }
            let binding = if let Some(parent) = parent.as_deref() {
                match previous.as_ref() {
                    Some(prior)
                        if prior.id_hash == parent
                            && (model_hash.is_none() || prior.model_hash == model_hash) =>
                    {
                        Some(prior.binding.clone())
                    }
                    // A direct Share has an authenticated target at upgrade.
                    // The unified endpoint has no safe destination until a
                    // successful create on this connection supplies one.
                    None if number == 0 && !self.unified => self.direct.clone(),
                    _ => {
                        send(&mut writer, missing_parent()).await?;
                        continue;
                    }
                }
            } else {
                self.direct.clone()
            };
            let model_hash = model_hash.or_else(|| {
                previous
                    .take()
                    .filter(|_| parent.is_some())
                    .and_then(|p| p.model_hash)
            });
            previous = None;
            number += 1;
            let turn = Turn {
                expected: binding,
                parent: parent.is_some(),
                connection: connection.clone(),
                number,
                target: Default::default(),
                timing: Default::default(),
            };
            // A stop may have arrived during validation. Once admitted,
            // finish this turn (including controls) through the usual POST.
            let request = draining.request();
            request.mark();
            if stop.is_cancelled() {
                restart(&mut writer).await?;
                break;
            }
            let mut active_id: Option<String> = None;
            let mut interrupt_sent = false;
            let mut interrupts = FuturesUnordered::new();
            let mut terminal = false;
            let control_sent = AtomicBool::new(false);
            let mut stream = Box::pin(self.turn(bytes, turn.clone(), &control_sent));
            loop {
                tokio::select! {
                    _ = stop.cancelled(), if terminal => break,
                    _ = ping.tick() => write(&mut writer, Message::Ping(Vec::new())).await?,
                    Some(ack) = interrupts.next(), if !interrupts.is_empty() => send(&mut writer, ack).await?,
                    event = request.scope(stream.next()), if !terminal => {
                        let Some((text, done, event_id)) = event else { break };
                        if let Some(id) = event_id {
                            if !done {
                                active_id = Some(id);
                            } else if !interrupt_sent && active_id.as_deref().is_none_or(|active| active == id)
                                && let Some((binding, _)) = turn.target.lock().unwrap().as_ref()
                            {
                                previous = Some(Previous {
                                    id_hash: digest(&id),
                                    model_hash: model_hash.clone(),
                                    binding: binding.clone(),
                                });
                            }
                        }
                        send(&mut writer, text).await?;
                        terminal = done;
                    }
                    incoming = reader.next() => {
                        let raw = match incoming {
                            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                            Some(Ok(Message::Text(text))) => text.into_bytes(),
                            Some(Ok(Message::Binary(bytes))) => bytes,
                            _ => return Ok(()),
                        };
                        let control = decode_control(&raw, active_id.as_deref());
                        drop(raw);
                        match control {
                            Ok(Control::Cancel) if !terminal => {
                                drop(stream);
                                send(&mut writer, error(499, "response_cancelled").to_string()).await?;
                                break;
                            }
                            Ok(Control::Interrupt(id)) if !terminal => {
                                if !interrupt_sent {
                                    interrupt_sent = true;
                                    interrupts.push(turn.interrupt(&self.state, id));
                                }
                            }
                            other => {
                                let event = match other {
                                    Err(code) => error(400, code),
                                    _ => error(409, "response_in_progress"),
                                };
                                send(&mut writer, event.to_string()).await?;
                                control_sent.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }
                if terminal && interrupts.is_empty() {
                    break;
                }
            }
            turn.finish(&self.state.proxy);
            deadline = WsInstant::now() + idle;
        }
        Ok(())
    }
}

enum Control {
    Cancel,
    Interrupt(String),
    Other,
}

fn decode_control(raw: &[u8], active: Option<&str>) -> Result<Control, &'static str> {
    if raw.len() > 4096 {
        return Ok(Control::Other);
    }
    let Ok(v) = serde_json::from_slice::<Value>(raw) else {
        return Ok(Control::Other);
    };
    let id = v.get("response_id");
    match v["type"].as_str() {
        Some("response.cancel")
            if id.is_none() || active.is_some_and(|a| v["response_id"] == a) =>
        {
            Ok(Control::Cancel)
        }
        Some("response.interrupt")
            if active.is_some_and(|a| v["response_id"] == a)
                && v["mode"] == "discard_partial_items" =>
        {
            Ok(Control::Interrupt(active.unwrap().to_owned()))
        }
        Some("response.cancel" | "response.interrupt") => Err("invalid_response_control"),
        _ => Ok(Control::Other),
    }
}

pub(super) fn unavailable() -> Response {
    (StatusCode::CONFLICT, axum::Json(json!({"error":{
        "code":"previous_response_not_found", "type":"invalid_request_error",
        "param":"previous_response_id", "message":"Resend full input without previous_response_id"
    }}))).into_response()
}

fn missing_parent() -> String {
    let mut event = error(409, "previous_response_not_found");
    event["error"]["message"] = "Resend full input without previous_response_id".into();
    event["error"]["param"] = "previous_response_id".into();
    event.to_string()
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

type Frame = (String, bool, String, Option<String>);
fn frame(bytes: &[u8]) -> Result<Option<Frame>, ()> {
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
        #[serde(default)]
        response: Option<Id>,
    }
    #[derive(serde::Deserialize)]
    struct Id {
        id: Option<String>,
        status: Option<String>,
    }
    let event: Event = serde_json::from_str(&data).map_err(|_| ())?;
    let kind = event.kind.as_str();
    let id = event
        .response
        .filter(|r| {
            kind == "response.created"
                || kind == "response.completed"
                    && r.status.as_deref().is_none_or(|s| s == "completed")
        })
        .and_then(|r| r.id)
        .filter(|s| !s.is_empty() && s.len() <= 512 && s.trim() == s);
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
        event.kind,
        id,
    )))
}

fn error(status: u16, code: &str) -> Value {
    json!({"type":"error","status":status,"error":{"code":code,"message":code,"type":if status<500 {"invalid_request_error"}else{"server_error"}}})
}
async fn send(writer: &mut Writer, text: String) -> Result<(), ()> {
    write(writer, Message::Text(text)).await
}

async fn restart(writer: &mut Writer) -> Result<(), ()> {
    write(
        writer,
        Message::Close(Some(axum::extract::ws::CloseFrame {
            code: 1012,
            reason: "restarting".into(),
        })),
    )
    .await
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
        let auth = limit_reply::finish(auth, session.uri.path(), None).await;
        return tool_refusal::http(auth).await;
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
    // Register before returning 101. Axum may not poll the upgrade task
    // until after Hyper has finished draining its last connection.
    let drain = &session.state.metrics.run_health.drain;
    let registered = drain.upgrades.token();
    let connection = drain.connection();
    let mut response = upgrade
        .max_frame_size(limit)
        .max_message_size(limit)
        .on_upgrade(move |socket| async move {
            let _registered = registered;
            let _slots = (slot, user_slot);
            connection
                .run(Box::pin(session.run(socket, connection.clone())))
                .await;
        });
    response.headers_mut().insert(
        "x-codex-websocket-max-message-bytes",
        HeaderValue::from_str(&limit.to_string()).unwrap(),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn only_a_first_codex_turn_refusal_changes_status() {
        use crate::proxy::tests::model_routing::quota;
        let f = quota::fixture(StatusCode::OK, false).await;
        let peer = SocketAddr::from(([127, 0, 0, 1], 12345));
        let mut headers = tool_refusal::tests::codex();
        headers.insert(
            header::HOST,
            format!("queue-0.{}", f.state.config.tunnel_domain)
                .parse()
                .unwrap(),
        );
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {}", f.token).parse().unwrap(),
        );
        let session = Session {
            state: f.state.clone(),
            peer,
            client_ip: peer.ip(),
            unified: false,
            direct: None,
            headers,
            uri: "/v1/responses".parse().unwrap(),
            limit: MAX_FRAME,
        };
        for sent in [false, true] {
            let control = AtomicBool::new(sent);
            let mut stream = Box::pin(session.turn(
                br#"{"model":"fixture-model","input":"fixture","stream":true}"#.to_vec(),
                Turn::first(),
                &control,
            ));
            let (raw, terminal, id) = stream.next().await.unwrap();
            assert!(terminal && id.is_none() && stream.next().await.is_none());
            let event: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(event["type"], "error");
            assert_eq!(event["status"], if sent { 403 } else { 400 });
            assert_eq!(event["error"]["code"], overflow::CODE);
            assert!(
                event["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("view=mine")
            );
        }
    }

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
        assert!(matches!(
            decode_control(br#"{"type":"response.cancel"}"#, None),
            Ok(Control::Cancel)
        ));
        assert!(matches!(
            decode_control(br#"{"type":"response.create"}"#, None),
            Ok(Control::Other)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn responses_ws_reads_one_complete_terminal_after_an_upstream_reset() {
        let upstream = futures_util::stream::iter([
            Ok(Bytes::from_static(b"data: {\"type\":\"response.created\",\"sequence_number\":2,\"response\":{\"id\":\"resp_a\",\"model\":\"snapshot\",\"created_at\":123}}\n\n")),
            Err(std::io::Error::other("private")),
        ]);
        let mut stream =
            crate::proxy::tests::responses_body(upstream, "requested").into_data_stream();
        let first = stream.next().await.unwrap().unwrap();
        assert!(!frame(&first).unwrap().unwrap().1);
        let failed = stream.next().await.unwrap().unwrap();
        let (data, terminal, kind, id) = frame(&failed).unwrap().unwrap();
        assert!(terminal && id.is_none());
        assert_eq!(kind, "response.failed");
        let v: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(v["sequence_number"], 3);
        let r = &v["response"];
        assert_eq!(r["id"], "resp_a");
        assert_eq!(r["created_at"], 123);
        assert_eq!(r["model"], "snapshot");
        assert_eq!(r["output"], json!([]));
        assert_eq!(r["error"]["code"], "router_upstream_stream_failed");
        assert!(stream.next().await.is_none());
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
