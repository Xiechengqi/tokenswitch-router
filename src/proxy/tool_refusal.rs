//! Adapt only the final, uncommitted refusal. Nothing here participates in routing.
use super::*;
use crate::agent_detect::AgentKey;
use axum::http::{Method, request::Parts};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Responses,
    Inference,
    Gemini,
    Handshake,
    Socket,
    Market,
}

#[derive(Clone, Copy)]
pub(super) struct Client(AgentKey, Endpoint);

#[derive(Debug, PartialEq, Eq)]
enum Rewrite {
    Forbidden,
    Text,
    Json,
    Event,
}

pub(super) const BODY_LIMIT: usize = 64 * 1024;

struct Advice<'a> {
    router: bool,
    stop: bool,
    code: Option<&'a str>,
    delay: Option<Duration>,
}

// Resolve HTTP dates at the edge, keeping the decision independent of the clock.
// A malformed or repeated Retry-After must never look like an absent delay.
fn advice(h: &HeaderMap) -> Option<Advice<'_>> {
    let mime = single_header(h, "content-type")?.split(';').next()?.trim();
    if h.contains_key(header::CONTENT_ENCODING) || !mime.eq_ignore_ascii_case("application/json") {
        return None;
    }
    let delay = if h.contains_key(header::RETRY_AFTER) {
        if single_header(h, "retry-after")?.starts_with('+') {
            return None;
        }
        Some(retry_after_duration(h)?)
    } else {
        None
    };
    Some(Advice {
        router: single_header(h, "x-share-router-error") == Some("true"),
        stop: single_header(h, "x-should-retry") == Some("false"),
        code: single_header(h, "x-tokenswitch-error-code"),
        delay,
    })
}

fn rewrite(
    status: StatusCode,
    advice: Option<Advice<'_>>,
    Client(agent, endpoint): Client,
) -> Option<Rewrite> {
    use AgentKey::{ClaudeCode, Codex, OpenCode};
    let h = advice?;
    let status = status.as_u16();
    if h.delay.is_some_and(|d| d <= refusals::RETRY_SOON) {
        return None;
    }
    if endpoint == Endpoint::Market {
        return (agent == Codex && (401..=403).contains(&status)).then_some(Rewrite::Text);
    }
    if !h.router
        || matches!(
            h.code,
            Some(overflow::ACCOUNT_UNAVAILABLE | overflow::OFFLINE | "value_quota_busy")
        )
    {
        return None;
    }
    let refused = match status {
        400..=404 => h.stop,
        429 => h.stop || (agent == Codex && h.delay.is_none() && h.code == Some(overflow::ACCOUNT)),
        503 => h.stop && h.delay.is_some(),
        _ => false,
    };
    if !refused {
        return None;
    }
    match (agent, endpoint, status) {
        (ClaudeCode, Endpoint::Inference, 404) => Some(Rewrite::Forbidden),
        (Codex, Endpoint::Responses, _) => Some(Rewrite::Text),
        (Codex, Endpoint::Handshake, 401 | 403 | 429) => Some(Rewrite::Text),
        (Codex, Endpoint::Socket, _) => Some(Rewrite::Event),
        (OpenCode, Endpoint::Responses | Endpoint::Inference | Endpoint::Gemini, 429 | 503) => {
            Some(Rewrite::Json)
        }
        _ => None,
    }
}

fn responses(method: &Method, path: &str) -> bool {
    method == Method::POST && matches!(path, "/v1/responses" | "/v1/responses/compact")
}

pub(super) fn codex(r: &Response) -> bool {
    matches!(
        r.extensions().get(),
        Some(Client(AgentKey::Codex, Endpoint::Responses))
    )
}

// Only the internal auth probe may opt a GET into the Responses refusal policy.
pub(super) fn tag_request(r: Response, agent: Option<AgentKey>, parts: &Parts) -> Response {
    if r.status().is_success() {
        return r;
    }
    if parts.method == Method::GET
        && agent == Some(AgentKey::Codex)
        && parts.extensions.get::<responses_ws::Probe>().is_some()
    {
        return tag_local(r, Client(AgentKey::Codex, Endpoint::Handshake));
    }
    tag(r, agent, &parts.method, parts.uri.path())
}

pub(super) fn tag(r: Response, agent: Option<AgentKey>, method: &Method, path: &str) -> Response {
    if r.status().is_success() {
        return r;
    }
    if agent == Some(AgentKey::ClaudeCode)
        && matches!(
            r.status(),
            StatusCode::NOT_FOUND | StatusCode::SERVICE_UNAVAILABLE
        )
        && method == Method::POST
        && path == "/v1/messages"
    {
        return tag_local(r, Client(AgentKey::ClaudeCode, Endpoint::Inference));
    }
    let Some(agent @ (AgentKey::Codex | AgentKey::OpenCode)) = agent else {
        return r;
    };
    let endpoint = if responses(method, path) {
        Endpoint::Responses
    } else if agent == AgentKey::OpenCode && is_inference(method, path) {
        if infer_share_request_app(path).as_deref() == Some("gemini") {
            Endpoint::Gemini
        } else {
            Endpoint::Inference
        }
    } else {
        return r;
    };
    tag_local(r, Client(agent, endpoint))
}

// A forwarded response can contain every public Router header, but cannot
// carry any of these local extensions.
fn tag_local(mut r: Response, client: Client) -> Response {
    let ext = r.extensions();
    if ext.get::<refusals::RouterRefusal>().is_none()
        && ext.get::<KeyError>().is_none()
        && ext
            .get::<crate::proxy_request_body::LocalIngressFailure>()
            .is_none()
    {
        return r;
    }
    r.extensions_mut().insert(client);
    r
}

fn message(body: &Value) -> Option<&str> {
    let nested = body.pointer("/error/message");
    let text = body.get("message").or(nested)?.as_str()?;
    if text.trim().is_empty() || (body.get("error").is_some() && nested?.as_str()? != text) {
        return None;
    }
    Some(text)
}

// OpenCode retries a rate_limit_error even on HTTP 400. Only change the
// protocol's error classification, keeping the Router's code and details.
fn invalid_request(mut body: Value, endpoint: Endpoint, status: StatusCode) -> Option<Body> {
    let error = body.get_mut("error")?.as_object_mut()?;
    if let Some(kind) = error.get_mut("type") {
        kind.as_str()?;
        *kind = "invalid_request_error".into();
    } else if endpoint == Endpoint::Gemini
        && error.get("status")?.is_string()
        && error.get("code")?.as_u64()? == u64::from(status.as_u16())
    {
        error["status"] = "INVALID_ARGUMENT".into();
        error["code"] = StatusCode::BAD_REQUEST.as_u16().into();
    } else {
        return None;
    }
    Some(Body::from(body.to_string()))
}

pub(super) async fn http(r: Response) -> Response {
    if r.status().is_success() {
        return r;
    }
    let Some(&client) = r.extensions().get::<Client>() else {
        return r;
    };
    send(r, client).await
}

pub(crate) async fn market(r: Response, state: &ServerState, parts: &Parts) -> Response {
    if r.status().is_success() {
        return r;
    }
    if !(401..=403).contains(&r.status().as_u16()) || !responses(&parts.method, parts.uri.path()) {
        return r;
    }
    let Some(agent) = request_display_agent(state, parts) else {
        return r;
    };
    send(r, Client(agent, Endpoint::Market)).await
}

async fn send(mut r: Response, client: Client) -> Response {
    let settled = r.status() == StatusCode::SERVICE_UNAVAILABLE
        && r.extensions().get::<refusals::Settled>().is_some();
    if settled && client.0 == AgentKey::ClaudeCode {
        // It obeys this header at once, and shows the message of a 503.
        r.headers_mut().remove(header::RETRY_AFTER);
        r.headers_mut()
            .insert("x-should-retry", HeaderValue::from_static("false"));
        return r;
    }
    let format = if settled && client.0 == AgentKey::OpenCode {
        // It ignores the header, and retries every 503.
        Rewrite::Json
    } else if let Some(format) = rewrite(r.status(), advice(r.headers()), client) {
        format
    } else {
        return r;
    };
    // Claude Code hides the message on 404. Keep the original headers and
    // stream intact, including the Anthropic not_found_error envelope.
    if format == Rewrite::Forbidden {
        *r.status_mut() = StatusCode::FORBIDDEN;
        return r;
    }
    // Drain through the original observers. peek_body restores even a partial
    // read (timeout, oversize, trailers or I/O error) before returning.
    let Some(raw) = refusals::peek_body(r.body_mut(), BODY_LIMIT, Duration::from_secs(1)).await
    else {
        return r;
    };
    // Restore the original bytes and length before validating the envelope.
    let body = serde_json::from_slice::<Value>(&raw);
    *r.body_mut() = Body::from(raw);
    let Ok(body) = body else { return r };
    let Some(text) = message(&body) else {
        return r;
    };
    *r.body_mut() = match format {
        Rewrite::Text => {
            r.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            Body::from(text.to_owned())
        }
        Rewrite::Json => {
            let Some(json) = invalid_request(body, client.1, r.status()) else {
                return r;
            };
            json
        }
        Rewrite::Event | Rewrite::Forbidden => return r,
    };
    *r.status_mut() = StatusCode::BAD_REQUEST;
    r.headers_mut().remove(header::CONTENT_LENGTH);
    r.headers_mut().remove(header::RETRY_AFTER);
    r
}

pub(super) fn socket(parts: &axum::http::response::Parts, detail: &Value, event: &mut Value) {
    if let Some(Client(agent, Endpoint::Responses)) = parts.extensions.get::<Client>()
        && rewrite(
            parts.status,
            advice(&parts.headers),
            Client(*agent, Endpoint::Socket),
        ) == Some(Rewrite::Event)
        && detail.get("error").is_some()
        && message(detail).is_some()
    {
        event["status"] = 400.into();
    }
}

#[cfg(test)]
pub(crate) mod tests;
