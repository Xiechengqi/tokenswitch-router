//! Only the wire reply changes. Routing, payment and observations have finished.
use super::*;
use serde_json::json;

pub(super) const PROMO: &str = "x-codex-promo-message";

#[derive(Clone)]
pub(super) struct Original(pub Bytes);

// Only local code supplies the link. Never promote a URL from an upstream body.
#[derive(Clone)]
pub(crate) struct Limit {
    reset_ms: Option<i64>,
    promo: HeaderValue,
    /// The refusal itself is an offline 503. Only Codex needs it as a limit:
    /// it retries a 503 thirty times and ignores x-should-retry.
    codex_only: bool,
}

impl Limit {
    pub(crate) fn new(reset_ms: Option<i64>, english: &str, url: &str) -> Self {
        let clean = |s: &str| -> String {
            s.chars()
                .filter(|c| c.is_ascii_graphic() || *c == ' ')
                .collect()
        };
        let mut link = clean(url);
        if link.len() > 240 {
            let end = if let Some(add) = link.find("&add=") {
                // Keep the rule coordinates if possible. Never cut a Share name or host.
                [Some(add), link.find('?'), link.find("/gateway/")]
                    .into_iter()
                    .flatten()
                    .find(|&i| i <= 240)
                    .unwrap_or(0)
            } else {
                link.find('?').unwrap_or(link.len()).min(240)
            };
            link.truncate(end);
        }
        let mut text = clean(english);
        text.truncate(299 - link.len());
        let promo = format!("{} {}", text.trim(), link.trim_end_matches('.'));
        Self {
            reset_ms,
            promo: HeaderValue::from_str(promo.trim())
                .unwrap_or_else(|_| HeaderValue::from_static("Check your TokenSwitch limits")),
            codex_only: false,
        }
    }

    /// No reset time: the offline Share may be back long before the limit ends.
    pub(super) fn settled(english: &str, url: &str) -> Self {
        Self {
            codex_only: true,
            ..Self::new(None, english, url)
        }
    }

    fn apply(self, body: &mut Value) -> HeaderValue {
        body["error"]["type"] = json!("usage_limit_reached");
        // Codex reads Unix seconds only. Keep the provider's own value if it is that.
        if let Some(at) = self.reset_ms
            && body["error"]["resets_at"]
                .as_i64()
                .is_none_or(|t| t >= 100_000_000_000)
        {
            body["error"]["resets_at"] = json!(at / 1000);
        }
        self.promo
    }
}

pub(super) fn after_ms(headers: &HeaderMap, now: i64) -> Option<i64> {
    let wait = retry_after_duration(headers)?;
    now.checked_add(i64::try_from(wait.as_millis()).ok()?)
}

pub(super) fn reset_ms(body: &Value, now: i64) -> Option<i64> {
    let fields = [
        &body["error"],
        body,
        &body["error"]["details"],
        &body["details"],
    ];
    for field in ["resets_at", "resetsAt", "resets_in_seconds"] {
        for obj in fields {
            let v = &obj[field];
            let at = if field == "resets_in_seconds" {
                v.as_i64()
                    .and_then(|s| s.checked_mul(1000))
                    .and_then(|ms| now.checked_add(ms))
            } else {
                refusals::reset_ms(v).and_then(|t| {
                    if t < 100_000_000_000 {
                        t.checked_mul(1000)
                    } else {
                        Some(t)
                    }
                })
            };
            if let Some(at) = at.filter(|t| DateTime::from_timestamp_millis(*t).is_some()) {
                return Some(at);
            }
        }
    }
    None
}

pub(super) fn short(at: Option<i64>, now: i64) -> bool {
    at.is_some_and(|t| t <= now + refusals::RETRY_SOON.as_millis() as i64)
}

/// Short waits and timeouts: neither is a used-up limit, so they stay as sent.
pub(super) fn busy(code: &str) -> bool {
    code.ends_with("concurrency_limit_exceeded")
        || code.ends_with("_timeout")
        || code == "timeout_error"
        || code.ends_with("_busy")
        || matches!(
            code,
            "busy"
                | "token_market_parallel_limit"
                | "tokenswitch_client_capacity"
                | "tokenswitch_upstream_capacity_shed"
                | "model_at_capacity"
                | "model_is_at_capacity"
                | "server_is_overloaded"
                | "overloaded_error"
                | "turn_rate_limit_exceeded"
        )
}

pub(super) async fn json_body(r: &mut Response) -> Option<Value> {
    if r.headers().contains_key(header::CONTENT_ENCODING) || is_event_stream_response(r.headers()) {
        return None;
    }
    let bytes = refusals::peek_body(
        r.body_mut(),
        tool_refusal::BODY_LIMIT,
        Duration::from_secs(1),
    )
    .await?;
    let body = if bytes.is_empty() {
        Some(json!({}))
    } else {
        serde_json::from_slice::<Value>(&bytes).ok()
    };
    *r.body_mut() = Body::from(bytes);
    body.filter(|v| v.is_object())
}

pub(super) fn replace(r: &mut Response, body: Value) {
    *r.body_mut() = Body::from(body.to_string());
    let h = r.headers_mut();
    h.remove(header::CONTENT_LENGTH);
    h.remove(header::CONTENT_ENCODING);
    h.remove(header::ETAG);
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

pub(crate) async fn finish(mut r: Response, path: &str, market: Option<&Config>) -> Response {
    let status = r.status().as_u16();
    if !(matches!(status, 429 | 503) || status == 402 && market.is_some())
        || ProxyStreamProtocol::from_path(path) != Some(ProxyStreamProtocol::OpenAiResponses)
    {
        return r;
    }
    let limit = r
        .extensions_mut()
        .remove::<Limit>()
        .filter(|l| !l.codex_only || tool_refusal::codex(&r));
    let wait = if limit.as_ref().is_some_and(|l| l.codex_only) {
        None // Advice for the Share that is offline, not for this rule.
    } else {
        retry_after_duration(r.headers())
    };
    if r.headers()
        .get_all("x-tokenswitch-upstream-sent")
        .iter()
        .any(|v| v != "1")
        || share_error_code(r.status(), r.headers()).is_some_and(busy)
    {
        return r;
    }
    if status == 503 && limit.is_none() {
        if wait.is_some_and(|w| w > refusals::RETRY_SOON) {
            r.headers_mut().insert(
                header::RETRY_AFTER,
                HeaderValue::from(refusals::RETRY_SOON.as_secs()),
            );
        }
        return r;
    }
    if limit.is_none() && market.is_none() {
        return r;
    }
    // Don't let the older tool-specific 400/text adapter undo the Responses contract.
    r.extensions_mut().remove::<tool_refusal::Client>();
    if wait.is_some_and(|w| w <= refusals::RETRY_SOON) {
        return r;
    }
    let Some(mut body) = json_body(&mut r).await else {
        return r;
    };
    let now = Utc::now().timestamp_millis();
    let limit = match limit {
        Some(mut limit) => {
            if matches!(r.extensions().get::<KeyError>(), Some(KeyError::Limited(_))) {
                limit.reset_ms = after_ms(r.headers(), now);
            }
            limit
        }
        None => {
            let code = body["error"]["code"].as_str().unwrap_or_default();
            let reset = body["details"]["resetsAtMs"].as_i64();
            // Market spending ceilings are 402 internally, including permanent caps.
            if busy(code) || status == 402 && (code != "token_market_key_limit" || reset.is_none())
            {
                return r;
            }
            let Some(config) = market else { return r };
            let url = KeySite::Market.url(config);
            Limit::new(
                reset
                    .or_else(|| reset_ms(&body, now))
                    .or_else(|| after_ms(r.headers(), now)),
                "Check your Token Market limits",
                &url,
            )
        }
    };
    if short(limit.reset_ms, now) || !body["error"].is_object() {
        return r;
    }
    *r.status_mut() = StatusCode::TOO_MANY_REQUESTS;
    r.headers_mut().insert(PROMO, limit.apply(&mut body));
    r.headers_mut().remove(header::RETRY_AFTER);
    replace(&mut r, body);
    r
}

// Some providers send a refusal as the first SSE event on a successful
// transport. Only a WebSocket that hasn't emitted anything can still adapt it.
pub(super) fn first_event(text: &str, config: &Config) -> Option<String> {
    if text.len() > tool_refusal::BODY_LIMIT {
        return None;
    }
    let mut v: Value = serde_json::from_str(text).ok()?;
    if v["status"] != 429
        || !v["error"].is_object()
        || [&v["error"]["code"], &v["error"]["type"]]
            .into_iter()
            .filter_map(Value::as_str)
            .any(busy)
    {
        return None;
    }
    let mut headers = HeaderMap::new();
    if !v["headers"].is_null() {
        for (key, value) in v["headers"].as_object()? {
            if key.eq_ignore_ascii_case("x-tokenswitch-upstream-sent") && value != "1" {
                return None;
            }
            if key.eq_ignore_ascii_case("retry-after") {
                headers.insert(header::RETRY_AFTER, value.as_str()?.parse().ok()?);
            }
        }
    }
    let now = Utc::now().timestamp_millis();
    let retry = after_ms(&headers, now);
    let at = reset_ms(&v, now).or(retry);
    if short(retry, now) || short(at, now) {
        return None;
    }
    let url = format!("{}/share-market/?view=mine", config.web_origin());
    let promo = Limit::new(at, "Check your Shares", &url).apply(&mut v);
    if let Some(h) = v["headers"].as_object_mut() {
        h.retain(|key, _| {
            !key.eq_ignore_ascii_case("retry-after") && !key.eq_ignore_ascii_case(PROMO)
        });
    }
    v["headers"][PROMO] = json!(promo.to_str().ok()?);
    Some(v.to_string())
}

#[cfg(test)]
#[test]
fn promo_keeps_a_long_share_name_whole_or_omits_only_add() {
    let name = "s".repeat(63);
    let page = format!(
        "https://{}.{}.example.test/gateway/?protocol=codex&tool=codex",
        "a".repeat(60),
        "b".repeat(55)
    );
    let check = |page: &str, expected| {
        let link = format!("{page}&add={name}");
        let promo = Limit::new(None, &"x".repeat(300), &link).promo;
        let promo = promo.to_str().unwrap();
        assert!(promo.len() <= 300);
        assert_eq!(promo.split_once(' ').map(|(_, url)| url), expected);
    };
    let full = format!("{page}&add={name}");
    assert_eq!(full.len(), 240);
    check(&page, Some(full.as_str()));
    let longer = page.replace("example.test", "examples.test");
    check(&longer, Some(longer.as_str()));
    let labels = format!("{}.", "a".repeat(59)).repeat(4);
    check(
        &format!("https://{labels}example.test/gateway/?protocol=codex"),
        None,
    );
}
