//! Adapt only the final, uncommitted refusal. Nothing here participates in routing.
use super::*;
use crate::agent_detect::AgentKey;
use axum::http::{Method, request::Parts};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Responses,
    Inference,
    Socket,
    Market,
}

#[derive(Clone, Copy)]
struct Client(AgentKey, Endpoint);

#[derive(Debug, PartialEq, Eq)]
enum Rewrite {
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
    use AgentKey::{Codex, OpenCode};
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
        (Codex, Endpoint::Responses, _) => Some(Rewrite::Text),
        (Codex, Endpoint::Socket, _) => Some(Rewrite::Event),
        (OpenCode, Endpoint::Responses | Endpoint::Inference, 429 | 503) => Some(Rewrite::Json),
        _ => None,
    }
}

fn responses(method: &Method, path: &str) -> bool {
    method == Method::POST && matches!(path, "/v1/responses" | "/v1/responses/compact")
}

// Carry the existing detection only on errors. A forwarded response can contain
// every public Router header, but cannot carry any of these local extensions.
pub(super) fn tag(
    mut r: Response,
    agent: Option<AgentKey>,
    method: &Method,
    path: &str,
) -> Response {
    if r.status().is_success() {
        return r;
    }
    let Some(agent @ (AgentKey::Codex | AgentKey::OpenCode)) = agent else {
        return r;
    };
    let ext = r.extensions();
    if ext.get::<refusals::RouterRefusal>().is_none()
        && ext.get::<KeyError>().is_none()
        && ext
            .get::<crate::proxy_request_body::LocalIngressFailure>()
            .is_none()
    {
        return r;
    }
    if responses(method, path) {
        r.extensions_mut()
            .insert(Client(agent, Endpoint::Responses));
    } else if agent == AgentKey::OpenCode && is_inference(method, path) {
        r.extensions_mut()
            .insert(Client(agent, Endpoint::Inference));
    }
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
    let Some(format) = rewrite(r.status(), advice(r.headers()), client) else {
        return r;
    };
    // Drain through the original observers. peek_body restores even a partial
    // read (timeout, oversize, trailers or I/O error) before returning.
    let Some(raw) = refusals::peek_body(r.body_mut(), BODY_LIMIT, Duration::from_secs(1)).await
    else {
        return r;
    };
    // Restore the known length for JSON and for any parsing failure.
    let body = serde_json::from_slice::<Value>(&raw).ok();
    *r.body_mut() = Body::from(raw);
    let Some(text) = body.as_ref().and_then(message) else {
        return r;
    };
    if format == Rewrite::Text {
        *r.body_mut() = Body::from(text.to_owned());
        r.headers_mut().remove(header::CONTENT_LENGTH);
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
    }
    *r.status_mut() = StatusCode::BAD_REQUEST;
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
