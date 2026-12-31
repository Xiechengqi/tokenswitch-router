use crate::proxy::Language;
use bytes::Bytes;
use serde_json::{Value, json};

pub(crate) const MAX_PROXY_STREAM_EVENT_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_PROXY_RESPONSES_STREAM_EVENT_BYTES: usize = 128 * 1024 * 1024;
pub(crate) const MAX_PROXY_IMAGE_STREAM_EVENT_BYTES: usize = 72 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxyStreamProtocol {
    OpenAiResponses,
    OpenAiChat,
    OpenAiImages,
    AnthropicMessages,
    Gemini,
}

impl ProxyStreamProtocol {
    pub(crate) fn from_path(path: &str) -> Option<Self> {
        let path = path
            .split('?')
            .next()
            .unwrap_or(path)
            .trim_end_matches('/')
            .to_ascii_lowercase();
        if matches!(
            path.as_str(),
            "/v1/responses"
                | "/v1/responses/compact"
                | "/v1/v1/responses"
                | "/v1/v1/responses/compact"
                | "/responses"
                | "/responses/compact"
                | "/codex/v1/responses"
                | "/codex/v1/responses/compact"
                | "/openai/v1/responses"
                | "/openai/v1/responses/compact"
                | "/backend-api/codex/responses"
                | "/backend-api/codex/responses/compact"
        ) || path.strip_prefix("/v1/responses/resp_").is_some_and(|id| {
            (1..=195).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        }) {
            return Some(Self::OpenAiResponses);
        }
        if matches!(
            path.as_str(),
            "/v1/chat/completions"
                | "/v1/v1/chat/completions"
                | "/chat/completions"
                | "/codex/v1/chat/completions"
                | "/openai/v1/chat/completions"
        ) {
            return Some(Self::OpenAiChat);
        }
        if matches!(
            path.as_str(),
            "/v1/images/generations" | "/images/generations" | "/v1/images/edits" | "/images/edits"
        ) {
            return Some(Self::OpenAiImages);
        }
        if matches!(
            path.as_str(),
            "/v1/messages" | "/claude/v1/messages" | "/anthropic/v1/messages"
        ) {
            return Some(Self::AnthropicMessages);
        }
        let gemini_route = path.starts_with("/v1beta/models/")
            || path.starts_with("/v1/models/")
            || path.starts_with("/gemini/v1/models/")
            || path.starts_with("/gemini/v1beta/models/");
        if gemini_route
            && (path.contains(":streamgeneratecontent")
                || path.contains(":stream_generate_content"))
        {
            return Some(Self::Gemini);
        }
        None
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ProxyStreamObservation {
    pub(crate) policy: Option<crate::request_moderation::feedback::Signal>,
    pub(crate) meaningful_progress: bool,
    pub(crate) terminal_chunk_end: Option<usize>,
    pub(crate) terminal_status: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxyStreamParseError {
    EventTooLarge,
}

#[derive(Debug)]
pub(crate) struct ProxyStreamDetector {
    protocol: ProxyStreamProtocol,
    pending: Vec<u8>,
    scan_from: usize,
    max_event_bytes: usize,
    pub(crate) usage: Option<crate::token_market::usage_check::Output>,
}

impl ProxyStreamDetector {
    pub(crate) fn between_events(&self) -> bool {
        self.pending.is_empty()
    }

    pub(crate) fn new(protocol: ProxyStreamProtocol) -> Self {
        let max_event_bytes = match protocol {
            ProxyStreamProtocol::OpenAiResponses => MAX_PROXY_RESPONSES_STREAM_EVENT_BYTES,
            ProxyStreamProtocol::OpenAiImages => MAX_PROXY_IMAGE_STREAM_EVENT_BYTES,
            _ => MAX_PROXY_STREAM_EVENT_BYTES,
        };
        Self::with_limit(protocol, max_event_bytes)
    }

    fn with_limit(protocol: ProxyStreamProtocol, max_event_bytes: usize) -> Self {
        Self {
            protocol,
            pending: Vec::new(),
            scan_from: 0,
            max_event_bytes,
            usage: None,
        }
    }

    pub(crate) fn push(
        &mut self,
        chunk: &Bytes,
    ) -> Result<ProxyStreamObservation, ProxyStreamParseError> {
        self.consume(chunk, None, None)
    }

    /// Only the HTTP keepalive wrapper needs to distinguish opening events
    /// from output. A created response is still progress for the relay.
    pub(crate) fn push_opening(&mut self, chunk: &Bytes) -> bool {
        let mut opening = true;
        self.consume(chunk, None, Some(&mut opening)).is_ok() && opening
    }

    fn consume(
        &mut self,
        chunk: &Bytes,
        mut output: Option<&mut StreamOutput>,
        mut opening: Option<&mut bool>,
    ) -> Result<ProxyStreamObservation, ProxyStreamParseError> {
        let previous = self.pending.len();
        // All offsets below refer to pending, including any prefix already
        // sent. Never attempt to replace bytes the client has already seen.
        let sent = previous - output.as_ref().map_or(0, |out| out.held);
        self.pending.extend_from_slice(chunk);
        let mut observation = ProxyStreamObservation::default();
        let mut consumed = 0;

        while let Some((end, sep)) = next_event_boundary(&self.pending, self.scan_from) {
            if end - consumed > self.max_event_bytes {
                return Err(ProxyStreamParseError::EventTooLarge);
            }
            let parsed = parse_event(
                self.protocol,
                &self.pending[consumed..end],
                self.usage.as_mut(),
                opening.as_deref_mut(),
            );
            observation.meaningful_progress |= parsed.meaningful;
            observation.policy = crate::request_moderation::feedback::Signal::merge(
                observation.policy,
                parsed.policy,
            );
            if let (Some(out), Some(value)) = (output.as_deref_mut(), parsed.value) {
                out.fields.observe(&value);
                if consumed >= sent
                    && matches!(value["type"].as_str(), Some("response.failed" | "error"))
                {
                    out.failure = Some((consumed - sent, value));
                }
            }
            consumed = end + sep;
            self.scan_from = consumed;
            if parsed.terminal {
                observation.terminal_status = parsed.status;
                observation.terminal_chunk_end = Some(consumed - previous);
                self.pending.truncate(consumed);
                break;
            }
        }

        let tail = &self.pending[consumed..];
        if tail.len() > self.max_event_bytes {
            return Err(ProxyStreamParseError::EventTooLarge);
        }
        if let Some(out) = output {
            let hold = consumed >= sent && !tail.is_empty() && possible_failure(tail);
            if out.held != 0 && (consumed != 0 || !hold) {
                let end = if hold { consumed } else { self.pending.len() };
                out.released = Some(Bytes::copy_from_slice(&self.pending[..end]));
            }
            out.held = if hold { tail.len() } else { 0 };
            out.partial = !hold && !tail.is_empty();
        }
        self.pending.drain(..consumed);
        self.scan_from = self.pending.len().saturating_sub(3);
        Ok(observation)
    }
}

/// The detector owns the sole unfinished event. Only a possible failure at
/// its very beginning can withhold bytes. Never search delta text for a name.
fn possible_failure(mut bytes: &[u8]) -> bool {
    const NAMES: [&[u8]; 2] = [b"response.failed", b"error"];
    if let Some(event) = bytes.strip_prefix(b"event:") {
        let mut lines = event.splitn(2, |b| *b == b'\n');
        let first = lines.next().unwrap().trim_ascii_start();
        if lines.next().is_some() {
            return NAMES.contains(&first.trim_ascii_end());
        }
        return NAMES
            .iter()
            .any(|name| name.starts_with(first) || first.trim_ascii_end() == *name);
    }
    if b"event:".starts_with(bytes) {
        return true;
    }
    for part in [b"data:".as_slice(), b"{", b"\"type\"", b":"] {
        let Some(rest) = bytes.strip_prefix(part) else {
            return part.starts_with(bytes);
        };
        bytes = rest.trim_ascii_start();
    }
    let Some(bytes) = bytes.strip_prefix(b"\"") else {
        return bytes.is_empty();
    };
    NAMES.iter().any(|name| {
        name.starts_with(bytes)
            || bytes
                .strip_prefix(*name)
                .is_some_and(|s| s.starts_with(b"\""))
    })
}

/// On the internal market hop, the delivery observer must see the original
/// terminal before the buyer receives a repaired one. The pump can be several
/// chunks ahead of the relay, so associate the edit with its byte offset.
#[derive(Clone, Default)]
pub(crate) struct DeliveryOutput {
    offset: u64,
    terminal: std::sync::Arc<std::sync::Mutex<Option<(u64, DeliveryEnd)>>>,
}

enum DeliveryEnd {
    Share(ResponseFields, usize, Value),
    Missing,
}

impl DeliveryOutput {
    fn defer(&self, end: DeliveryEnd) {
        *self.terminal.lock().unwrap() = Some((self.offset, end));
    }

    pub(crate) fn forward(&mut self, bytes: Bytes, observe: impl FnOnce(&[u8])) -> Bytes {
        let end = self
            .terminal
            .lock()
            .unwrap()
            .take_if(|(offset, _)| *offset == self.offset);
        self.offset += bytes.len() as u64;
        if matches!(end, Some((_, DeliveryEnd::Missing))) {
            // The original stream ended at EOF, without delivery evidence.
            return bytes;
        }
        observe(&bytes);
        if let Some((_, DeliveryEnd::Share(fields, start, value))) = end {
            return fields.patch(bytes, start, value);
        }
        bytes
    }
}

#[derive(Default)]
pub(crate) struct StreamOutput {
    pub(crate) start_wait: Option<std::time::Duration>,
    language: Language,
    fields: ResponseFields,
    delivery: Option<DeliveryOutput>,
    held: usize,
    // Only until forward() on this chunk. The original event is still used
    // for usage, policy, terminal accounting and the response lifecycle.
    released: Option<Bytes>,
    failure: Option<(usize, Value)>,
    partial: bool,
}

impl StreamOutput {
    pub(crate) fn new(model: Option<String>, language: Language) -> Self {
        Self {
            language,
            fields: ResponseFields::new(model),
            ..Self::default()
        }
    }

    pub(crate) fn defer_until_delivery(&mut self) -> DeliveryOutput {
        self.delivery.insert(DeliveryOutput::default()).clone()
    }

    pub(crate) fn observe(
        &mut self,
        detector: &mut ProxyStreamDetector,
        bytes: &Bytes,
    ) -> Result<ProxyStreamObservation, ProxyStreamParseError> {
        if detector.protocol == ProxyStreamProtocol::OpenAiResponses {
            detector.consume(bytes, Some(self), None)
        } else {
            detector.push(bytes)
        }
    }

    pub(crate) fn forward(&mut self, mut bytes: Bytes) -> Bytes {
        if let Some(released) = self.released.take() {
            bytes = released;
        } else if self.held != 0 {
            bytes.truncate(bytes.len().saturating_sub(self.held));
        }
        if let Some(delivery) = &mut self.delivery {
            if let Some((start, value)) = self.failure.take() {
                delivery.defer(DeliveryEnd::Share(
                    std::mem::take(&mut self.fields),
                    start,
                    value,
                ));
            }
            delivery.offset += bytes.len() as u64;
        } else if let Some((start, value)) = self.failure.take() {
            return self.fields.patch(bytes, start, value);
        }
        bytes
    }

    pub(crate) fn missing_terminal(&self, progress: bool) -> bool {
        if !progress && self.held == 0 {
            return false;
        }
        if let Some(delivery) = &self.delivery {
            delivery.defer(DeliveryEnd::Missing);
        }
        true
    }

    pub(crate) fn error_frame(
        &self,
        protocol: Option<ProxyStreamProtocol>,
        failure: ProxyStreamFailure,
    ) -> Bytes {
        let message = match (failure, self.start_wait) {
            (ProxyStreamFailure::FirstEventTimeout, Some(wait)) => no_answer(wait, self.language),
            _ => failure.message(self.language),
        };
        let frame = stream_error_frame(
            protocol,
            failure.code(),
            &message,
            failure.http_status(),
            &self.fields,
        );
        // A non-failure fragment may already be on the wire. End it before
        // starting the new SSE event. Withheld fragments never leave here.
        if self.partial {
            Bytes::from([b"\n\n".as_slice(), &frame].concat())
        } else {
            frame
        }
    }
}

#[derive(Default)]
struct ParsedEvent {
    value: Option<Value>,
    policy: Option<crate::request_moderation::feedback::Signal>,
    meaningful: bool,
    terminal: bool,
    status: Option<&'static str>,
}

fn parse_event(
    protocol: ProxyStreamProtocol,
    event: &[u8],
    usage: Option<&mut crate::token_market::usage_check::Output>,
    opening: Option<&mut bool>,
) -> ParsedEvent {
    let Ok(text) = std::str::from_utf8(event) else {
        if let Some(opening) = opening {
            *opening = false;
        }
        return ParsedEvent {
            value: None,
            policy: None,
            meaningful: event.iter().any(|byte| !byte.is_ascii_whitespace()),
            terminal: false,
            status: None,
        };
    };
    let mut declared_event = None;
    let mut data = Vec::new();
    let mut has_non_comment_field = false;
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        has_non_comment_field = true;
        if let Some(value) = sse_field(line, "event") {
            declared_event = Some(value.trim());
        } else if let Some(value) = sse_field(line, "data") {
            data.push(value.trim_start());
        }
    }
    let payload = if data.is_empty() {
        let trimmed = text.trim();
        if trimmed.starts_with('{') || trimmed == "[DONE]" {
            Some(trimmed.to_string())
        } else {
            None
        }
    } else {
        Some(data.join("\n").trim().to_string())
    };
    let declared_keepalive = declared_event.is_some_and(is_keepalive_name);
    // Parse once for liveness, terminal status and structured policy evidence.
    let value = payload
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    if let (Some(output), Some(v)) = (usage, value.as_ref()) {
        output.event(v, declared_event);
    }
    let payload_keepalive = payload.as_deref().is_some_and(is_keepalive_name)
        || value
            .as_ref()
            .and_then(|v| v.get("type").or_else(|| v.get("event")))
            .and_then(Value::as_str)
            .is_some_and(is_keepalive_name);
    let meaningful = !declared_keepalive
        && !payload_keepalive
        && (payload.as_deref().is_some_and(|value| !value.is_empty())
            || has_non_comment_field && declared_event.is_some());
    let terminal = declared_event.is_some_and(|event| declared_event_is_terminal(protocol, event))
        || payload
            .as_deref()
            .is_some_and(|payload| payload_is_terminal(protocol, payload, value.as_ref()));
    if let Some(opening) = opening
        && has_non_comment_field
    {
        *opening &= !terminal
            && (payload.is_none() || value.is_some())
            && opening_event(protocol, declared_event, value.as_ref());
    }
    let policy = value
        .as_ref()
        .filter(|_| meaningful)
        .and_then(|v| crate::request_moderation::feedback::Signal::event(v, declared_event));
    ParsedEvent {
        policy,
        meaningful,
        terminal,
        status: terminal.then(|| {
            terminal_status(
                declared_event,
                value.as_ref().unwrap_or(&Value::Null),
                policy.is_some(),
            )
        }),
        value,
    }
}

fn opening_event(
    protocol: ProxyStreamProtocol,
    declared: Option<&str>,
    value: Option<&Value>,
) -> bool {
    if value.is_some_and(|v| !v.is_object()) {
        return false;
    }
    let kind = value.and_then(|v| v.get("type"));
    if kind.is_some_and(|v| !v.is_string() || declared.is_some_and(|name| v != name)) {
        return false;
    }
    let name = declared.or_else(|| kind.and_then(Value::as_str));
    match protocol {
        ProxyStreamProtocol::OpenAiResponses => matches!(
            name,
            Some("response.created" | "response.in_progress" | "response.queued")
        ),
        ProxyStreamProtocol::AnthropicMessages => matches!(name, Some("message_start" | "ping")),
        ProxyStreamProtocol::OpenAiChat if name.is_none() => value
            .and_then(|v| v["choices"].as_array())
            .is_some_and(|choices| !choices.is_empty() && choices.iter().all(opening_choice)),
        _ => false,
    }
}

fn opening_choice(choice: &Value) -> bool {
    let Some(delta) = choice["delta"].as_object() else {
        return false;
    };
    choice["finish_reason"].is_null()
        && choice["error"].is_null()
        && delta.iter().all(|(key, v)| match key.as_str() {
            "role" => v.is_string(),
            "content" | "reasoning_content" | "reasoning" | "refusal" => v.is_null() || v == "",
            "tool_calls" => v.is_null() || v.as_array().is_some_and(Vec::is_empty),
            "function_call" => v.is_null(),
            _ => false,
        })
}

pub(crate) fn terminal_status(
    declared: Option<&str>,
    value: &Value,
    has_policy: bool,
) -> &'static str {
    let event = value
        .get("type")
        .and_then(Value::as_str)
        .or(declared)
        .unwrap_or("");
    if value
        .pointer("/promptFeedback/blockReason")
        .or_else(|| value.pointer("/response/promptFeedback/blockReason"))
        .or_else(|| value.pointer("/prompt_feedback/block_reason"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        return "client_error";
    }
    let status = value
        .pointer("/response/status")
        .or_else(|| value.get("status"))
        .and_then(Value::as_str);
    let error = value
        .pointer("/response/error")
        .or_else(|| value.get("error"))
        .filter(|e| !e.is_null());
    if event == "error" || event.ends_with(".failed") || status == Some("failed") || error.is_some()
    {
        if has_policy {
            return "client_error";
        }
        let details = error.unwrap_or(value);
        // Older Clients and OpenAI surfaces encode a Devin request rejection as
        // a permission_error even though its cause belongs to this request.
        if details.get("scope").and_then(Value::as_str) == Some("request")
            && matches!(
                details.get("status").and_then(Value::as_u64),
                Some(400 | 403)
            )
            && details
                .get("code")
                .and_then(Value::as_str)
                .is_some_and(crate::models::is_devin_request_rejection)
        {
            return "client_error";
        }
        let input_rejected = ["code", "type", "status"]
            .iter()
            .filter_map(|k| details.get(*k)?.as_str())
            .any(|s| {
                matches!(
                    s,
                    "invalid_request_error"
                        | "invalid_request"
                        | "invalid_argument"
                        | "INVALID_ARGUMENT"
                        | "context_length_exceeded"
                        | "invalid_prompt"
                        | "content_policy_violation"
                        | "safety_violation"
                        | "tokenswitch_invalid_request"
                        | "value_quota_exhausted"
                        | "value_quota_busy"
                        | "tokenswitch_user_concurrency_limit_exceeded"
                        | "tokenswitch_share_concurrency_limit_exceeded"
                        | "tokenswitch_provider_account_concurrency_limit_exceeded"
                        | "tokenswitch_free_share_ip_concurrency_limit_exceeded"
                        | "tokenswitch_image_concurrency_limit_exceeded"
                )
            });
        if input_rejected {
            return "client_error";
        }
        return "upstream_error";
    }
    if event.ends_with("cancelled")
        || event.ends_with("canceled")
        || matches!(status, Some("cancelled" | "canceled"))
    {
        return "cancelled";
    }
    if event.ends_with("incomplete") || status == Some("incomplete") {
        return "incomplete";
    }
    "completed"
}

fn is_keepalive_name(value: &str) -> bool {
    value.eq_ignore_ascii_case("ping") || value.eq_ignore_ascii_case("keepalive")
}

fn declared_event_is_terminal(protocol: ProxyStreamProtocol, event: &str) -> bool {
    match protocol {
        ProxyStreamProtocol::OpenAiResponses => matches!(
            event,
            "response.completed"
                | "response.failed"
                | "response.incomplete"
                | "response.cancelled"
                | "response.canceled"
                | "error"
        ),
        ProxyStreamProtocol::OpenAiChat => event == "error",
        ProxyStreamProtocol::OpenAiImages => matches!(
            event,
            "image_generation.completed"
                | "image_generation.failed"
                | "image_generation.cancelled"
                | "image_generation.canceled"
                | "image_edit.completed"
                | "image_edit.failed"
                | "image_edit.cancelled"
                | "image_edit.canceled"
                | "error"
        ),
        ProxyStreamProtocol::AnthropicMessages => matches!(event, "message_stop" | "error"),
        ProxyStreamProtocol::Gemini => event == "error",
    }
}

fn payload_is_terminal(
    protocol: ProxyStreamProtocol,
    payload: &str,
    value: Option<&Value>,
) -> bool {
    if payload == "[DONE]" {
        return matches!(
            protocol,
            ProxyStreamProtocol::OpenAiResponses | ProxyStreamProtocol::OpenAiChat
        );
    }
    let Some(value) = value else {
        return false;
    };
    if value.get("error").is_some_and(|error| !error.is_null())
        || value.get("type").and_then(Value::as_str) == Some("error")
    {
        return true;
    }
    match protocol {
        ProxyStreamProtocol::OpenAiResponses => {
            let event_type = value.get("type").and_then(Value::as_str);
            let status = value
                .get("response")
                .and_then(|response| response.get("status"))
                .or_else(|| value.get("status"))
                .and_then(Value::as_str);
            matches!(
                event_type,
                Some(
                    "response.completed"
                        | "response.failed"
                        | "response.incomplete"
                        | "response.cancelled"
                        | "response.canceled"
                )
            ) || matches!(
                status,
                Some("completed" | "failed" | "incomplete" | "cancelled" | "canceled")
            )
        }
        ProxyStreamProtocol::OpenAiChat => false,
        ProxyStreamProtocol::OpenAiImages => matches!(
            value.get("type").and_then(Value::as_str),
            Some(
                "image_generation.completed"
                    | "image_generation.failed"
                    | "image_generation.cancelled"
                    | "image_generation.canceled"
                    | "image_edit.completed"
                    | "image_edit.failed"
                    | "image_edit.cancelled"
                    | "image_edit.canceled"
                    | "error"
            )
        ),
        ProxyStreamProtocol::AnthropicMessages => matches!(
            value.get("type").and_then(Value::as_str),
            Some("message_stop" | "error")
        ),
        ProxyStreamProtocol::Gemini => gemini_terminal(value),
    }
}

fn gemini_terminal(value: &Value) -> bool {
    let value = value.get("response").unwrap_or(value);
    let prompt_blocked = value
        .pointer("/promptFeedback/blockReason")
        .or_else(|| value.pointer("/prompt_feedback/block_reason"))
        .and_then(Value::as_str)
        .is_some_and(|reason| !reason.trim().is_empty());
    let candidate_finished = value
        .get("candidates")
        .and_then(Value::as_array)
        .is_some_and(|candidates| {
            !candidates.is_empty()
                && candidates.iter().all(|candidate| {
                    candidate
                        .get("finishReason")
                        .or_else(|| candidate.get("finish_reason"))
                        .and_then(Value::as_str)
                        .is_some_and(|reason| !reason.trim().is_empty())
                })
        });
    prompt_blocked || candidate_finished
}

fn sse_field<'a>(line: &'a str, field: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(field)?.strip_prefix(':')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

pub(crate) fn next_event_boundary(buffer: &[u8], scan_from: usize) -> Option<(usize, usize)> {
    for index in scan_from.min(buffer.len())..buffer.len() {
        if buffer.get(index..index + 2) == Some(b"\n\n") {
            return Some((index, 2));
        }
        if buffer.get(index..index + 4) == Some(b"\r\n\r\n") {
            return Some((index, 4));
        }
    }
    None
}

/// Why a proxied stream stopped before it reached a terminal event.
///
/// The distinction matters only for what the client is told: every variant ends
/// the response the same way. Codes are prefixed `router_` so a client can tell a
/// failure the router generated from one the provider itself reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxyStreamFailure {
    UpstreamError,
    FirstEventTimeout,
    IdleTimeout,
    HardLifetime,
    EventTooLarge,
}

pub(crate) fn no_answer(wait: std::time::Duration, language: Language) -> String {
    let n = wait.as_secs_f64().ceil() as u64;
    language.text(
        format!("No answer after {n} seconds."),
        format!("等了{n}秒，没有收到回答。"),
    )
}

impl ProxyStreamFailure {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::UpstreamError => "router_upstream_stream_failed",
            Self::FirstEventTimeout => "router_stream_first_event_timeout",
            Self::IdleTimeout => "router_stream_idle_timeout",
            Self::HardLifetime => "router_request_lifetime_exceeded",
            Self::EventTooLarge => "router_stream_event_too_large",
        }
    }

    // Transport errors may contain a private upstream URL. Use only fixed wording.
    pub(crate) fn message(self, language: Language) -> String {
        let (en, zh) = match self {
            Self::UpstreamError => (
                "The Share disconnected before the answer finished. Please send it again.",
                "回答没写完，Share 的连接就断了。请再发一次。",
            ),
            Self::FirstEventTimeout => (
                "The Share took too long to start answering. Try again or use another model.",
                "Share 太久没有开始回答。请再试一次，或换一个模型。",
            ),
            Self::IdleTimeout => (
                "The answer stopped partway for too long and was ended. Please send it again.",
                "回答中途停了太久，已经结束。请再发一次。",
            ),
            Self::HardLifetime => (
                "This answer reached the time limit for one request. Try splitting the task into smaller steps.",
                "这次回答用的时间到了上限，已经结束。可以把任务拆小一点再发。",
            ),
            Self::EventTooLarge => (
                "The Share sent a piece of data too large to pass on. Try again or use another model.",
                "Share 发来的一段数据太大，没法转发。请再试一次，或换一个模型。",
            ),
        };
        language.text(en.into(), zh.into())
    }

    /// The status this failure would have carried had it happened before the
    /// response was committed. Only the Gemini frame quotes it; the other
    /// protocols carry `code` instead.
    fn http_status(self) -> u16 {
        match self {
            Self::UpstreamError | Self::EventTooLarge => 502,
            Self::FirstEventTimeout | Self::IdleTimeout | Self::HardLifetime => 504,
        }
    }
}

/// The only response state retained across events. Seed the model with the
/// requested name so a failure before response.created still identifies it.
#[derive(Default)]
pub(crate) struct ResponseFields {
    id: Option<String>,
    model: Option<String>,
    created_at: Option<serde_json::Number>,
    sequence: Option<u64>,
}

impl ResponseFields {
    pub(crate) fn new(model: Option<String>) -> Self {
        Self {
            model,
            ..Self::default()
        }
    }

    fn observe(&mut self, event: &Value) {
        let response = &event["response"];
        for (key, slot, limit) in [("id", &mut self.id, 512), ("model", &mut self.model, 256)] {
            if let Some(s) = response[key]
                .as_str()
                .or_else(|| event[key].as_str())
                .filter(|s| !s.trim().is_empty() && s.len() <= limit)
            {
                *slot = Some(s.to_owned());
            }
        }
        if let Some(t) = response["created_at"]
            .as_number()
            .or_else(|| event["created_at"].as_number())
        {
            self.created_at = Some(t.clone());
        }
        self.sequence = self.sequence.max(event["sequence_number"].as_u64());
    }

    // Replace only the data lines. Preserve the SSE name, id, comments,
    // line endings and any preceding events delivered in the same chunk.
    fn patch(&self, bytes: Bytes, start: usize, mut value: Value) -> Bytes {
        let failed = value["type"] == "response.failed";
        if !self.fill(&mut value, failed) {
            return bytes;
        }
        let mut result = bytes[..start].to_vec();
        let mut written = false;
        for line in bytes[start..].split_inclusive(|b| *b == b'\n') {
            if line.starts_with(b"data:") {
                if !written {
                    result.extend_from_slice(b"data: ");
                    serde_json::to_writer(&mut result, &value).expect("serialize JSON value");
                    result.extend_from_slice(if line.ends_with(b"\r\n") {
                        b"\r\n"
                    } else {
                        b"\n"
                    });
                    written = true;
                }
            } else {
                result.extend_from_slice(line);
            }
        }
        if written { Bytes::from(result) } else { bytes }
    }

    // Shared by generated and repaired failures. Even an explicit null belongs
    // to the Share. Return false to keep the original wire bytes intact.
    fn fill(&self, value: &mut Value, failed: bool) -> bool {
        let Some(event) = value.as_object_mut() else {
            return false;
        };
        let missing_sequence = !event.contains_key("sequence_number");
        event
            .entry("sequence_number")
            .or_insert_with(|| self.sequence.map_or(0, |s| s.saturating_add(1)).into());
        if !failed {
            return missing_sequence;
        }
        let Some(r) = event
            .entry("response")
            .or_insert_with(|| json!({}))
            .as_object_mut()
        else {
            return missing_sequence;
        };
        let before = r.len();
        r.entry("id").or_insert_with(|| {
            self.id
                .clone()
                .unwrap_or_else(|| format!("resp_{}", uuid::Uuid::new_v4().simple()))
                .into()
        });
        r.entry("object").or_insert_with(|| "response".into());
        r.entry("status").or_insert_with(|| "failed".into());
        r.entry("created_at").or_insert_with(|| {
            self.created_at
                .clone()
                .unwrap_or_else(|| chrono::Utc::now().timestamp().into())
                .into()
        });
        r.entry("model").or_insert_with(|| {
            self.model
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("unknown")
                .into()
        });
        r.entry("output").or_insert_with(|| json!([]));
        missing_sequence || r.len() != before
    }
}

/// After HTTP 200 the terminal SSE event carries the failure. Responses needs
/// a complete response.failed, including its sequence and response identity.
/// Images retain their flat error event. Only Chat Completions appends [DONE].
pub(crate) fn stream_error_frame(
    protocol: Option<ProxyStreamProtocol>,
    code: &str,
    message: &str,
    http_status: u16,
    fields: &ResponseFields,
) -> Bytes {
    let frame = match protocol {
        Some(ProxyStreamProtocol::AnthropicMessages) => format!(
            "event: error\ndata: {}\n\n",
            json!({
                "type": "error",
                "error": {"type": "api_error", "code": code, "message": message},
            })
        ),
        Some(ProxyStreamProtocol::OpenAiResponses) => {
            let mut event = json!({
                "type": "response.failed",
                "response": {"error": {"code": code, "message": message}},
            });
            fields.fill(&mut event, true);
            format!("event: response.failed\ndata: {event}\n\n")
        }
        Some(ProxyStreamProtocol::OpenAiImages) => format!(
            "event: error\ndata: {}\n\n",
            json!({
                "type": "error",
                "code": code,
                "message": message,
                "param": Value::Null,
            })
        ),
        Some(ProxyStreamProtocol::OpenAiChat) => format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({
                "error": {
                    "type": "server_error",
                    "code": code,
                    "message": message,
                    "param": Value::Null,
                },
            })
        ),
        Some(ProxyStreamProtocol::Gemini) => format!(
            "data: {}\n\n",
            json!({
                "error": {
                    "code": http_status,
                    "message": message,
                    "status": google_rpc_status(http_status),
                },
            })
        ),
        // An unrecognised path still gets a named error event.
        None => format!(
            "event: error\ndata: {}\n\n",
            json!({
                "type": "error",
                "error": {"type": "api_error", "code": code, "message": message},
            })
        ),
    };
    Bytes::from(frame)
}

fn google_rpc_status(http_status: u16) -> &'static str {
    match http_status {
        504 => "DEADLINE_EXCEEDED",
        _ => "UNAVAILABLE",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_cancel_and_invalid_ids_are_not_event_streams() {
        for path in [
            "/v1/responses/resp_X/cancel",
            "/v1/responses/resp_",
            "/v1/responses/resp_%2f",
            "/v1/responses/unknown",
        ] {
            assert_eq!(ProxyStreamProtocol::from_path(path), None);
        }
    }

    #[test]
    fn protocol_paths_cover_all_public_inference_aliases() {
        for path in [
            "/v1/responses",
            "/v1/v1/responses/compact",
            "/v1/responses/resp_X-2?stream=true&starting_after=17",
            "/responses?stream=true",
            "/codex/v1/responses",
            "/openai/v1/responses/compact",
            "/backend-api/codex/responses",
        ] {
            assert_eq!(
                ProxyStreamProtocol::from_path(path),
                Some(ProxyStreamProtocol::OpenAiResponses),
                "path={path}"
            );
        }
        for path in [
            "/v1/images/generations",
            "/images/generations?stream=true",
            "/v1/images/edits",
            "/images/edits",
        ] {
            assert_eq!(
                ProxyStreamProtocol::from_path(path),
                Some(ProxyStreamProtocol::OpenAiImages),
                "path={path}"
            );
        }
        for path in [
            "/v1/chat/completions",
            "/v1/v1/chat/completions",
            "/chat/completions",
            "/codex/v1/chat/completions",
            "/openai/v1/chat/completions",
        ] {
            assert_eq!(
                ProxyStreamProtocol::from_path(path),
                Some(ProxyStreamProtocol::OpenAiChat),
                "path={path}"
            );
        }
        for path in [
            "/v1/messages",
            "/claude/v1/messages",
            "/anthropic/v1/messages",
        ] {
            assert_eq!(
                ProxyStreamProtocol::from_path(path),
                Some(ProxyStreamProtocol::AnthropicMessages),
                "path={path}"
            );
        }
        for path in [
            "/v1beta/models/gemini:streamGenerateContent",
            "/v1/models/gemini:streamGenerateContent",
            "/gemini/v1/models/gemini:streamGenerateContent",
            "/gemini/v1beta/models/gemini:stream_generate_content?alt=sse",
        ] {
            assert_eq!(
                ProxyStreamProtocol::from_path(path),
                Some(ProxyStreamProtocol::Gemini),
                "path={path}"
            );
        }
        for path in [
            "/v1/messages/count_tokens",
            "/responses/input_tokens",
            "/v1beta/models/gemini:generateContent",
            "/v1/models",
        ] {
            assert_eq!(ProxyStreamProtocol::from_path(path), None, "path={path}");
        }
    }

    #[test]
    fn terminal_observations_distinguish_failure_cancel_and_success_with_http_200() {
        for (frame, status) in [
            (
                "event: response.failed\ndata: {\"response\":{\"status\":\"failed\"}}\n\n",
                "upstream_error",
            ),
            (
                "event: error\ndata: {\"error\":{\"type\":\"invalid_request_error\"}}\n\n",
                "client_error",
            ),
            (
                "event: error\ndata: {\"type\":\"error\",\"code\":\"context_length_exceeded\"}\n\n",
                "client_error",
            ),
            (
                "event: response.failed\ndata: {\"response\":{\"error\":{\"code\":\"content_policy_violation\"}}}\n\n",
                "client_error",
            ),
            ("event: response.cancelled\ndata: {}\n\n", "cancelled"),
            ("event: response.incomplete\ndata: {}\n\n", "incomplete"),
            ("event: response.completed\ndata: {}\n\n", "completed"),
        ] {
            let mut detector = ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiResponses);
            assert_eq!(
                detector
                    .push(&Bytes::from_static(frame.as_bytes()))
                    .unwrap()
                    .terminal_status,
                Some(status)
            );
        }
    }

    #[test]
    fn devin_terminal_events_use_the_confirmed_request_scope_across_protocols() {
        for (status, scope, code, expected) in [
            (
                400,
                "request",
                "tokenswitch_devin_content_policy_blocked",
                "client_error",
            ),
            (
                403,
                "request",
                "tokenswitch_devin_tool_configuration_rejected",
                "client_error",
            ),
            (
                403,
                "share",
                "tokenswitch_devin_content_policy_blocked",
                "upstream_error",
            ),
            (
                403,
                "request",
                "tokenswitch_devin_upstream_forbidden",
                "upstream_error",
            ),
            (
                403,
                "provider_account",
                "tokenswitch_devin_model_access_denied",
                "upstream_error",
            ),
            (
                500,
                "request",
                "tokenswitch_devin_content_policy_blocked",
                "upstream_error",
            ),
        ] {
            let error = serde_json::json!({"type":"permission_error","code":code,"scope":scope,"status":status});
            for (protocol, kind, data) in [
                (
                    ProxyStreamProtocol::AnthropicMessages,
                    "error",
                    serde_json::json!({"type":"error","error":error}),
                ),
                (
                    ProxyStreamProtocol::OpenAiResponses,
                    "response.failed",
                    serde_json::json!({"type":"response.failed","response":{"status":"failed","error":error}}),
                ),
            ] {
                let frame = Bytes::from(format!("event: {kind}\ndata: {data}\n\n"));
                let mut detector = ProxyStreamDetector::new(protocol);
                let event = detector.push(&frame).unwrap();
                assert_eq!(event.terminal_status, Some(expected));
                assert_eq!(event.terminal_chunk_end, Some(frame.len()));
            }
        }
    }

    #[test]
    fn responses_terminal_is_detected_across_every_split() {
        let event = b"event: response.completed\r\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\r\n\r\n";
        for split in 1..event.len() {
            let mut detector = ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiResponses);
            let first = detector
                .push(&Bytes::copy_from_slice(&event[..split]))
                .unwrap();
            assert_eq!(first.terminal_chunk_end, None, "split={split}");
            let second = detector
                .push(&Bytes::copy_from_slice(&event[split..]))
                .unwrap();
            assert_eq!(
                second.terminal_chunk_end,
                Some(event.len() - split),
                "split={split}"
            );
        }
    }

    #[test]
    fn responses_terminal_is_detected_across_single_byte_chunks() {
        let event = b"event: response.completed\r\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\r\n\r\n";
        let mut detector = ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiResponses);

        for (index, byte) in event.iter().enumerate() {
            let observation = detector
                .push(&Bytes::copy_from_slice(std::slice::from_ref(byte)))
                .unwrap();
            assert_eq!(
                observation.terminal_chunk_end,
                (index + 1 == event.len()).then_some(1),
                "index={index}"
            );
        }
    }

    #[test]
    fn terminal_offset_excludes_trailing_keepalive() {
        let terminal = b"data: [DONE]\n\n";
        let mut bytes = terminal.to_vec();
        bytes.extend_from_slice(b": irrelevant\n\n");
        let mut detector = ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiChat);
        let observation = detector.push(&Bytes::from(bytes)).unwrap();
        assert_eq!(observation.terminal_chunk_end, Some(terminal.len()));
    }

    #[test]
    fn image_partial_is_progress_but_only_completed_is_terminal() {
        let partial = Bytes::from_static(
            b"event: image_generation.partial_image\ndata: {\"type\":\"image_generation.partial_image\",\"b64_json\":\"iVBORw0KGgo=\"}\n\n",
        );
        let completed = Bytes::from_static(
            b"event: image_generation.completed\ndata: {\"type\":\"image_generation.completed\",\"b64_json\":\"iVBORw0KGgo=\"}\n\n",
        );
        let mut detector = ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiImages);

        let partial_observation = detector.push(&partial).unwrap();
        assert!(partial_observation.meaningful_progress);
        assert_eq!(partial_observation.terminal_chunk_end, None);

        let completed_observation = detector.push(&completed).unwrap();
        assert!(completed_observation.meaningful_progress);
        assert_eq!(
            completed_observation.terminal_chunk_end,
            Some(completed.len())
        );
    }

    #[test]
    fn protocol_event_capacities_match_supported_payloads() {
        assert_eq!(
            ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiResponses).max_event_bytes,
            MAX_PROXY_RESPONSES_STREAM_EVENT_BYTES
        );
        assert_eq!(
            ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiImages).max_event_bytes,
            MAX_PROXY_IMAGE_STREAM_EVENT_BYTES
        );
        for protocol in [
            ProxyStreamProtocol::OpenAiChat,
            ProxyStreamProtocol::AnthropicMessages,
            ProxyStreamProtocol::Gemini,
        ] {
            assert_eq!(
                ProxyStreamDetector::new(protocol).max_event_bytes,
                MAX_PROXY_STREAM_EVENT_BYTES,
                "protocol={protocol:?}"
            );
        }
    }

    #[test]
    fn terminal_offset_includes_prior_event_in_same_chunk() {
        let first = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
        let terminal = b"data: [DONE]\n\n";
        let mut bytes = first.to_vec();
        bytes.extend_from_slice(terminal);
        bytes.extend_from_slice(b": irrelevant\n\n");
        let mut detector = ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiChat);
        let observation = detector.push(&Bytes::from(bytes)).unwrap();
        assert_eq!(
            observation.terminal_chunk_end,
            Some(first.len() + terminal.len())
        );
    }

    #[test]
    fn comments_do_not_count_as_progress() {
        let mut detector = ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiResponses);
        let observation = detector
            .push(&Bytes::from_static(b": keepalive\n\n"))
            .unwrap();
        assert!(!observation.meaningful_progress);
        assert_eq!(observation.terminal_chunk_end, None);
    }

    #[test]
    fn named_and_json_keepalives_do_not_count_as_progress() {
        for event in [
            b"event: ping\ndata: {\"type\":\"ping\"}\n\n".as_slice(),
            b"data: {\"type\":\"keepalive\"}\n\n".as_slice(),
            b"data: ping\n\n".as_slice(),
        ] {
            let mut detector = ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiResponses);
            let observation = detector.push(&Bytes::copy_from_slice(event)).unwrap();
            assert!(!observation.meaningful_progress);
            assert_eq!(observation.terminal_chunk_end, None);
        }
    }

    #[test]
    fn null_error_field_is_not_terminal() {
        let mut detector = ProxyStreamDetector::new(ProxyStreamProtocol::OpenAiResponses);
        let event = Bytes::from_static(b"data: {\"type\":\"response.created\",\"error\":null}\n\n");
        let observation = detector.push(&event).unwrap();
        assert!(observation.meaningful_progress);
        assert_eq!(observation.terminal_chunk_end, None);
    }

    #[test]
    fn protocol_terminals_are_recognized() {
        for (protocol, event) in [
            (
                ProxyStreamProtocol::AnthropicMessages,
                b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".as_slice(),
            ),
            (
                ProxyStreamProtocol::Gemini,
                b"data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n".as_slice(),
            ),
            (
                ProxyStreamProtocol::Gemini,
                b"data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}\n\n".as_slice(),
            ),
            (
                ProxyStreamProtocol::OpenAiResponses,
                b"data: {\"type\":\"response.failed\"}\n\n".as_slice(),
            ),
        ] {
            let mut detector = ProxyStreamDetector::new(protocol);
            let observation = detector.push(&Bytes::copy_from_slice(event)).unwrap();
            assert_eq!(observation.terminal_chunk_end, Some(event.len()));
        }
    }

    #[test]
    fn event_buffer_is_bounded() {
        let mut detector = ProxyStreamDetector::with_limit(ProxyStreamProtocol::OpenAiChat, 8);
        assert_eq!(
            detector.push(&Bytes::from_static(b"data: 123")),
            Err(ProxyStreamParseError::EventTooLarge)
        );
    }

    const RESPONSES: ProxyStreamProtocol = ProxyStreamProtocol::OpenAiResponses;
    const CREATED: &str = "event: response.created\ndata: {\"type\":\"response.created\",\"sequence_number\":7,\"response\":{\"id\":\"resp_1\",\"model\":\"snapshot\",\"created_at\":123}}\n\n";
    const TEXT: &str = "data: {\"type\":\"response.output_text.delta\",\"sequence_number\":5,\"delta\":\"abcd\"}\n\n";
    const CLIENT: &str = r#"{"type":"response.failed","response":{"object":"response","status":"failed","error":{"type":"upstream_error","code":"upstream_stream_break","message":"upstream stream error: error decoding response body","status":502}}}"#;
    const FAILURES: [ProxyStreamFailure; 5] = [
        ProxyStreamFailure::UpstreamError,
        ProxyStreamFailure::FirstEventTimeout,
        ProxyStreamFailure::IdleTimeout,
        ProxyStreamFailure::HardLifetime,
        ProxyStreamFailure::EventTooLarge,
    ];

    fn output(language: Option<&'static str>) -> StreamOutput {
        let header = language.map(axum::http::HeaderValue::from_static);
        StreamOutput::new(Some("requested".into()), Language::from(header.as_ref()))
    }

    fn payload(frame: &[u8]) -> Value {
        let mut data = std::str::from_utf8(frame)
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("data: "));
        let value = serde_json::from_str(data.next().unwrap()).unwrap();
        assert_eq!(data.next(), None, "expected exactly one event");
        value
    }

    fn forward(out: &mut StreamOutput, chunks: &[&[u8]]) -> Vec<u8> {
        let mut detector = ProxyStreamDetector::new(RESPONSES);
        let mut result = Vec::new();
        for chunk in chunks {
            let bytes = Bytes::copy_from_slice(chunk);
            let observed = out.observe(&mut detector, &bytes).unwrap();
            let end = observed.terminal_chunk_end.unwrap_or(bytes.len());
            result.extend_from_slice(&out.forward(bytes.slice(..end)));
        }
        result
    }

    #[test]
    fn responses_failures_reuse_identity_and_highest_sequence_or_request_defaults() {
        for failure in FAILURES {
            for (prefix, seq) in [
                (format!("{CREATED}{TEXT}"), 8),
                (String::new(), 0),
                (
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"a\"}\n\n".into(),
                    0,
                ),
            ] {
                let mut out = output(None);
                assert_eq!(forward(&mut out, &[prefix.as_bytes()]), prefix.as_bytes());
                let before = chrono::Utc::now().timestamp();
                let frame = out.error_frame(Some(RESPONSES), failure);
                assert!(frame.starts_with(b"event: response.failed\ndata: "));
                assert!(frame.ends_with(b"\n\n"));
                let v = payload(&frame);
                assert_eq!(v["type"], "response.failed");
                assert_eq!(v["sequence_number"], seq);
                let r = &v["response"];
                assert_eq!(r["object"], "response");
                assert_eq!(r["status"], "failed");
                assert_eq!(r["output"], json!([]));
                assert_eq!(r["error"]["code"], failure.code());
                if seq > 0 {
                    assert_eq!(r["id"], "resp_1");
                    assert_eq!(r["model"], "snapshot");
                    assert_eq!(r["created_at"], 123);
                } else {
                    assert!(!r["id"].as_str().unwrap().is_empty());
                    assert_eq!(r["model"], "requested");
                    assert!(
                        (before..=chrono::Utc::now().timestamp())
                            .contains(&r["created_at"].as_i64().unwrap())
                    );
                }
            }
        }
    }

    #[test]
    fn responses_repairs_the_real_client_failure_across_chunk_boundaries() {
        let mut expected: Value = serde_json::from_str(CLIENT).unwrap();
        expected["sequence_number"] = json!(8);
        for (key, value) in [
            ("id", json!("resp_1")),
            ("model", json!("snapshot")),
            ("created_at", json!(123)),
            ("output", json!([])),
        ] {
            expected["response"][key] = value;
        }
        for nl in ["\n", "\r\n"] {
            for name in [String::new(), format!("event: response.failed{nl}")] {
                let event = format!("{name}data: {CLIENT}{nl}{nl}");
                let raw = event.as_bytes();
                let check = |parts: &[&[u8]]| {
                    let result = forward(&mut output(None), parts);
                    let tail = result.strip_prefix(CREATED.as_bytes()).unwrap();
                    assert_eq!(payload(tail), expected);
                    assert_eq!(
                        tail.starts_with(b"event: response.failed"),
                        !name.is_empty()
                    );
                };
                for i in 1..raw.len() {
                    check(&[CREATED.as_bytes(), &raw[..i], &raw[i..]]);
                }
                let joined = format!("{CREATED}{event}");
                check(&[joined.as_bytes()]);
                check(&joined.as_bytes().chunks(1).collect::<Vec<_>>());
                check(&[&joined.as_bytes()[..CREATED.len() + 5], &raw[5..]]);
            }
        }
    }

    #[test]
    fn responses_patch_only_absent_fields_and_preserve_whole_frames() {
        for event in [
            "event: response.failed\r\ndata: { \"sequence_number\":22, \"type\":\"response.failed\",\"response\":{\"id\":\"i\",\"status\":\"failed\",\"object\":\"response\",\"created_at\":12,\"model\":\"m\",\"error\":{\"code\":\"e\",\"message\":\"msg\"},\"output\":[]} }\r\n\r\n",
            "event: error\ndata: { \"type\": \"error\", \"error\":{\"code\":\"x\"}, \"sequence_number\": 4 }\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"response.failed event: error\"}\n\n",
        ] {
            assert_eq!(
                forward(
                    &mut output(None),
                    &event.as_bytes().chunks(1).collect::<Vec<_>>()
                ),
                event.as_bytes()
            );
        }
        let event = b"event: response.failed\ndata: {\"type\":\"response.failed\",\"extra\":42,\"sequence_number\":1,\"response\":{\"id\":\"own\",\"model\":\"own\",\"output\":[1],\"status\":\"failed\",\"object\":\"response\",\"error\":{\"retryable\":false}}}\n\n";
        let mut expected = payload(event);
        expected["response"]["created_at"] = json!(123);
        let result = forward(&mut output(None), &[CREATED.as_bytes(), event]);
        assert_eq!(payload(&result[CREATED.len()..]), expected);
        for event in [
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"code\":\"x\",\"status\":400,\"retryable\":true}}\n\n",
            "data: { \"type\" : \"error\",\"message\":\"x\",\"code\":\"bad\",\"param\":null}\n\n",
        ] {
            let mut expected = payload(event.as_bytes());
            expected["sequence_number"] = json!(0);
            let result = forward(
                &mut output(None),
                &event.as_bytes().chunks(1).collect::<Vec<_>>(),
            );
            assert_eq!(payload(&result), expected);
            assert_eq!(
                result.starts_with(b"event: error"),
                event.starts_with("event: error")
            );
        }
    }

    #[test]
    fn responses_hold_only_possible_failures_within_the_detector_limit() {
        let mut d = ProxyStreamDetector::with_limit(RESPONSES, 32);
        let mut out = output(None);
        let half = Bytes::from_static(b"event: response.failed\ndata: {");
        assert!(!out.observe(&mut d, &half).unwrap().meaningful_progress);
        assert!(out.forward(half).is_empty());
        assert_eq!(
            out.observe(&mut d, &Bytes::from_static(b"1234")),
            Err(ProxyStreamParseError::EventTooLarge)
        );
        for normal in [
            "event: response.o",
            "data: {\"type\":\"response.o",
            "data: {\"delta\":\"error",
            ": ping",
        ] {
            assert_eq!(
                forward(&mut output(None), &[normal.as_bytes()]),
                normal.as_bytes()
            );
        }
    }

    #[test]
    fn responses_forwarding_keeps_usage_and_terminal_evidence_on_the_original_event() {
        let mut d = ProxyStreamDetector::new(RESPONSES);
        d.usage = Some(Default::default());
        let mut out = output(None);
        let data = Bytes::from(format!(
            "{TEXT}event: response.failed\ndata: {{\"type\":\"response.failed\",\"response\":{{\"error\":{{\"code\":\"content_policy_violation\"}}}}}}\n\n"
        ));
        let original = ProxyStreamDetector::new(RESPONSES).push(&data).unwrap();
        let seen = out.observe(&mut d, &data).unwrap();
        assert_eq!(seen, original);
        assert_eq!(seen.terminal_status, Some("client_error"));
        let result = out.forward(data);
        assert_eq!(payload(&result[TEXT.len()..])["sequence_number"], 6);
        assert_eq!(d.usage.unwrap().tokens(), 1);
    }

    #[test]
    fn delivery_observes_original_bytes_even_when_the_pump_is_ahead() {
        for missing in [false, true] {
            let mut d = ProxyStreamDetector::new(RESPONSES);
            d.usage = Some(Default::default());
            let mut out = output(None);
            let mut relay = out.defer_until_delivery();
            let text = Bytes::from_static(TEXT.as_bytes());
            let observed = out.observe(&mut d, &text).unwrap();
            assert_eq!(observed.terminal_status, None);
            let first = out.forward(text);
            let original = Bytes::from(format!("event: response.failed\ndata: {CLIENT}\n\n"));
            let last = if missing {
                assert!(out.missing_terminal(observed.meaningful_progress));
                out.error_frame(Some(RESPONSES), ProxyStreamFailure::UpstreamError)
            } else {
                out.observe(&mut d, &original).unwrap();
                out.forward(original.clone())
            };
            let mut seen = Vec::new();
            assert_eq!(
                relay.forward(first, |raw| seen.extend_from_slice(raw)),
                TEXT
            );
            assert_eq!(seen, TEXT.as_bytes());
            seen.clear();
            let frame = relay.forward(last, |raw| seen.extend_from_slice(raw));
            if missing {
                assert!(seen.is_empty());
            } else {
                assert_eq!(seen.as_slice(), original.as_ref());
            }
            assert_eq!(payload(&frame)["sequence_number"], 6);
            assert_eq!(d.usage.unwrap().tokens(), 1);
        }
    }

    #[test]
    fn error_frames_are_terminal_in_their_own_protocol() {
        for protocol in [
            RESPONSES,
            ProxyStreamProtocol::OpenAiChat,
            ProxyStreamProtocol::OpenAiImages,
            ProxyStreamProtocol::AnthropicMessages,
            ProxyStreamProtocol::Gemini,
        ] {
            let frame =
                output(None).error_frame(Some(protocol), ProxyStreamFailure::FirstEventTimeout);
            let mut detector = ProxyStreamDetector::new(protocol);
            let observation = detector.push(&frame).unwrap();
            assert!(observation.terminal_chunk_end.is_some(), "{protocol:?}");
            if protocol == RESPONSES {
                assert_eq!(observation.terminal_chunk_end, Some(frame.len()));
                assert_eq!(observation.terminal_status, Some("upstream_error"));
            }
        }
    }

    #[test]
    fn error_frames_carry_the_failure_code() {
        for failure in FAILURES {
            let out = output(Some("en"));
            for protocol in [RESPONSES, ProxyStreamProtocol::AnthropicMessages] {
                let frame = out.error_frame(Some(protocol), failure);
                let v = payload(&frame);
                let error = &v.get("response").unwrap_or(&v)["error"];
                assert_eq!(error["code"], failure.code());
                assert_eq!(error["message"], failure.message(Language::English));
            }
        }
    }

    #[test]
    fn done_sentinel_is_chat_completions_only() {
        use ProxyStreamProtocol::*;
        for protocol in [
            OpenAiChat,
            RESPONSES,
            OpenAiImages,
            AnthropicMessages,
            Gemini,
        ] {
            let frame = output(None).error_frame(Some(protocol), ProxyStreamFailure::UpstreamError);
            assert_eq!(frame.ends_with(b"data: [DONE]\n\n"), protocol == OpenAiChat);
            assert_eq!(
                frame.starts_with(b"event: response.failed\n"),
                protocol == RESPONSES
            );
        }
    }

    #[test]
    fn non_responses_error_frames_keep_the_original_wire_format() {
        use ProxyStreamProtocol::*;
        // Frozen wire bytes, with only the English message changed.
        for (protocol, expected) in [
            (
                OpenAiChat,
                "data: {\"error\":{\"code\":\"router_upstream_stream_failed\",\"message\":\"The Share disconnected before the answer finished. Please send it again.\",\"param\":null,\"type\":\"server_error\"}}\n\ndata: [DONE]\n\n",
            ),
            (
                AnthropicMessages,
                "event: error\ndata: {\"error\":{\"code\":\"router_upstream_stream_failed\",\"message\":\"The Share disconnected before the answer finished. Please send it again.\",\"type\":\"api_error\"},\"type\":\"error\"}\n\n",
            ),
            (
                Gemini,
                "data: {\"error\":{\"code\":502,\"message\":\"The Share disconnected before the answer finished. Please send it again.\",\"status\":\"UNAVAILABLE\"}}\n\n",
            ),
            (
                OpenAiImages,
                "event: error\ndata: {\"code\":\"router_upstream_stream_failed\",\"message\":\"The Share disconnected before the answer finished. Please send it again.\",\"param\":null,\"type\":\"error\"}\n\n",
            ),
        ] {
            let frame =
                output(Some("en")).error_frame(Some(protocol), ProxyStreamFailure::UpstreamError);
            assert_eq!(frame, expected, "{protocol:?}");
        }
    }

    #[test]
    fn unknown_protocol_still_emits_a_named_error_event() {
        let frame = output(None).error_frame(None, ProxyStreamFailure::HardLifetime);
        assert!(frame.starts_with(b"event: error\n"));
        assert_eq!(
            payload(&frame)["error"]["code"],
            ProxyStreamFailure::HardLifetime.code()
        );
    }

    #[test]
    fn upstream_error_frame_quotes_no_upstream_detail() {
        let en = "The Share disconnected before the answer finished. Please send it again.";
        let zh = "回答没写完，Share 的连接就断了。请再发一次。";
        for (lang, message) in [
            (Some("zh-CN"), zh.into()),
            (Some("en"), en.into()),
            (None, format!("{en} {zh}")),
        ] {
            let frame =
                output(lang).error_frame(Some(RESPONSES), ProxyStreamFailure::UpstreamError);
            assert!(frame.starts_with(b"event: response.failed\ndata: "));
            let v = payload(&frame);
            assert_eq!(
                v["response"]["error"],
                json!({"code":"router_upstream_stream_failed","message":message})
            );
        }
    }
}
