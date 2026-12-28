//! A Share refusal is a candidate, never a purchase. Only the outer HTTP
//! handler consumes it, once the Share permits and routing loop are finished.
use super::*;
use crate::share_daily::usage::{self, Continuation, Overflow, Reason};
use axum::http::request::Parts;

pub(super) const OFFLINE: &str = "share_offline";

const CODE: &str = "value_quota_exhausted";
const UNSUPPORTED: &str = "The Token Market does not support this endpoint.";

#[derive(Clone)]
pub(super) struct Pending {
    grant: Overflow,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Bytes,
}

pub(super) fn refused(status: StatusCode, h: &HeaderMap) -> bool {
    status == StatusCode::FORBIDDEN
        && share_error_code(status, h) == Some(CODE)
        && h.get_all("x-tokenswitch-error-code").iter().count() == 1
        && h.get("x-tokenswitch-upstream-sent")
            .is_none_or(|v| v == "0")
}

pub(super) fn offline(
    path: &str,
    subscribed: bool,
    why: &str,
    capture: Option<&ShareErrorCapture>,
    status: StatusCode,
) -> Response {
    let message = if subscribed {
        "The seller's device is offline. You will be refunded by the minute during the outage."
    } else {
        "The seller's device is offline. Please try again later."
    };
    let body = crate::key_errors::protocol_body(
        path,
        status,
        serde_json::json!({
            "code": OFFLINE, "message": format!("{message} {why}").trim_end()
        }),
    );
    if let Some(capture) = capture {
        capture.record_body(
            status,
            body.to_string().as_bytes(),
            Some("application/json"),
        );
    }
    let mut r = json_response(status, body);
    r.headers_mut().insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static(OFFLINE),
    );
    if status == StatusCode::SERVICE_UNAVAILABLE {
        r.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    }
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

pub(super) struct Binding {
    pub id: String,
    installation: String,
    subdomain: String,
    pub open: bool,
}

pub(super) async fn binding(state: &ServerState, subdomain: &str) -> Option<Binding> {
    use crate::db::OptionalExtension;
    let c = state.store.conn.lock().await;
    let (id, installation, subdomain): (String, String, String) = c.query_row(
        "SELECT share_id,installation_id,subdomain FROM shares WHERE subdomain=?1 AND share_status='active'",
        crate::db::params![subdomain], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    ).optional().ok()??;
    let open = crate::share_daily::outage::open(&c, &id).unwrap_or(false);
    Some(Binding {
        id,
        installation,
        subdomain,
        open,
    })
}

async fn lookup(
    state: &ServerState,
    share: &str,
    buyer: &str,
    email: &str,
    reason: Reason,
) -> Continuation {
    let c = state.store.conn.lock().await;
    usage::overflow_tx(
        &c,
        share,
        buyer,
        email,
        reason,
        Utc::now().timestamp_millis(),
    )
    .unwrap_or_else(|e| {
        warn!(error=%e, "Share continuation unavailable");
        Continuation::default()
    })
}

// A capped key may spend the subscription quota, never the buyer's wallet.
// Keep the early quota refusal, but never pass a grant to the response handlers.
pub(super) async fn quota(
    state: &ServerState,
    parts: &Parts,
    (share, buyer, email): (&str, &str, &str),
    allow_overflow: bool,
) -> Result<Option<Overflow>, Response> {
    let grant = lookup(state, share, buyer, email, Reason::Quota)
        .await
        .grant;
    if allow_overflow {
        return Ok(grant);
    }
    if let Some(g) = grant.filter(|g| g.exhausted) {
        return Err(denied(parts.uri.path(), g.reset_ms, ""));
    }
    Ok(None)
}

pub(super) async fn no_route(
    state: &ServerState,
    parts: &Parts,
    mut body: Body,
    user_ip: &str,
    binding: Binding,
) -> Response {
    let mut capture = ShareErrorCapture::request(state, parts, "user");
    capture.share_id = Some(binding.id.clone());
    capture.request_id = Some(
        parts
            .extensions
            .get::<Arc<BodyContext>>()
            .unwrap()
            .request_id
            .clone(),
    );
    let capture = StdMutex::new(capture);
    let (actor, _, _) = match authenticate_share(
        state,
        parts,
        &mut body,
        user_ip,
        (&binding.id, Some(&binding.installation), &binding.subdomain),
        &capture,
        false,
    )
    .await
    {
        Ok(v) => v,
        Err(response) => return response,
    };
    if let Err(response) = check_share_policy(state, parts, &binding.id, user_ip, &capture).await {
        return response;
    }
    if let Err(response) =
        check_request_secrets(state, parts, &mut body, &actor.user_id, &binding.id).await
    {
        return response;
    }
    if let Err(response) = check_model_block(state, parts, &binding.id, &mut body).await {
        return response;
    }
    // There is no metrics guard without a route. Record the Share failure
    // before handing the original request to the outer purchase handler.
    crate::share_daily::outage::observe(&binding.id, Some(&actor.email), 503, None, Some(OFFLINE));
    disconnected(
        state,
        parts,
        body,
        (&binding.id, &actor.user_id, &actor.email),
        !actor.has_daily_limit,
        &capture,
    )
    .await
}

pub(super) async fn disconnected(
    state: &ServerState,
    parts: &Parts,
    body: Body,
    (share, buyer, email): (&str, &str, &str),
    allow_overflow: bool,
    capture: &StdMutex<ShareErrorCapture>,
) -> Response {
    let mut result = lookup(state, share, buyer, email, Reason::Outage).await;
    if !allow_overflow {
        return offline(
            parts.uri.path(),
            result.subscribed,
            "Keys with a daily limit cannot use pay-as-you-go. 设了上限的 Key 不会按量继续。",
            Some(&capture.lock().unwrap_or_else(|p| p.into_inner())),
            StatusCode::FORBIDDEN,
        );
    }
    if result.subscribed && result.grant.is_none() {
        // The buyer may only have agreed to continue once the quota is gone.
        // If it is, the seller being offline changes nothing.
        result.grant = lookup(state, share, buyer, email, Reason::Quota)
            .await
            .grant
            .filter(|grant| grant.exhausted);
    }
    let path = parts.uri.path();
    warn!(method = %parts.method, path, share_id = share, subscribed = result.subscribed,
        continues = result.grant.is_some(), "Share is offline");
    let response = offline(
        path,
        result.subscribed,
        "",
        Some(&capture.lock().unwrap_or_else(|p| p.into_inner())),
        StatusCode::SERVICE_UNAVAILABLE,
    );
    let Some(grant) = result
        .grant
        .filter(|_| is_text_metric_request(&parts.method, path))
    else {
        return response;
    };
    let context = parts.extensions.get::<Arc<BodyContext>>().unwrap();
    match read_proxy_request_body(state, context, &parts.headers, body, path, "direct").await {
        Ok(raw) => attach(response, grant, parts, raw),
        Err(error) => context.error_response(&error, false),
    }
}

fn declined(path: &str, trigger: Reason, reset: i64, why: &str) -> Response {
    match trigger {
        Reason::Outage => offline(path, true, why, None, StatusCode::SERVICE_UNAVAILABLE),
        Reason::Quota => denied(path, reset, why),
    }
}

fn denied(path: &str, reset: i64, why: &str) -> Response {
    let status = StatusCode::FORBIDDEN;
    let mut r = json_response(
        status,
        crate::key_errors::protocol_body(
            path,
            status,
            serde_json::json!({
                "code":CODE, "message":format!("Today's Share quota is exhausted. {why}"),
                "details":{"resetsAt":reset}
            }),
        ),
    );
    r.headers_mut()
        .insert("x-tokenswitch-error-code", HeaderValue::from_static(CODE));
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

pub(super) fn defer(grant: Overflow, parts: &Parts, body: Bytes) -> Response {
    let response = declined(parts.uri.path(), grant.reason, grant.reset_ms, UNSUPPORTED);
    attach(response, grant, parts, body)
}

fn attach(mut r: Response, grant: Overflow, parts: &Parts, body: Bytes) -> Response {
    if parts.extensions.get::<responses_ws::Turn>().is_none()
        && is_text_metric_request(&parts.method, parts.uri.path())
    {
        let mut headers = HeaderMap::new();
        for (name, value) in &parts.headers {
            if !is_sensitive_upstream_credential_header(name.as_str()) {
                headers.append(name, value.clone());
            }
        }
        // Ignore the caller's idempotency namespace, including duplicate values.
        let ingress = parts.extensions.get::<Arc<BodyContext>>().unwrap();
        headers.insert(
            "idempotency-key",
            HeaderValue::from_str(&ingress.request_id).unwrap(),
        );
        r.extensions_mut().insert(Pending {
            grant,
            headers,
            uri: parts.uri.clone(),
            body,
        });
    }
    r
}

fn reason(error: &AppError) -> &'static str {
    match error.code() {
        Some("token_market_key_limit") => {
            "The request would exceed your daily pay-as-you-go limit."
        }
        Some("token_market_balance_low") => "Your wallet balance is too low.",
        Some("model_not_found") => "This model is not sold on the Token Market for this API.",
        Some("model_temporarily_unavailable" | "market_busy") => {
            "No Token Market supplier is available."
        }
        _ => match error {
            AppError::NotFound(_) => UNSUPPORTED,
            AppError::Unauthorized(_) => "Automatic pay-as-you-go is no longer active.",
            AppError::RateLimited { .. } => {
                "Token Market capacity or funds are reserved for running requests."
            }
            _ => "The Token Market cannot accept this request.",
        },
    }
}

pub(super) async fn finish(
    state: &ServerState,
    peer: SocketAddr,
    mut response: Response,
) -> Response {
    let Some(Pending {
        grant,
        headers,
        uri,
        body,
    }) = response.extensions_mut().remove::<Pending>()
    else {
        return response;
    };
    let reset = grant.reset_ms;
    let trigger = grant.reason;
    let path = uri.path().to_owned();
    let state = state.clone();
    // The purchase runs the whole proxy again. Its own task starts on an empty
    // stack instead of below this request's frames; dropping the set when the
    // caller disconnects still cancels it.
    let mut purchase = tokio::task::JoinSet::new();
    purchase.spawn(Box::pin(async move {
        crate::token_market::inference::continue_share(&state, grant, peer, &uri, &headers, body)
            .await
    }));
    let result = match purchase.join_next().await {
        Some(Ok(result)) => result,
        _ => Err(AppError::Internal("Share continuation stopped".into())),
    };
    match result {
        Ok(r)
            if r.extensions()
                .get::<crate::proxy_request_body::LocalIngressFailure>()
                .is_some() =>
        {
            r
        }
        Ok(mut r) if r.status().is_success() => {
            r.headers_mut().insert(
                "x-tokenswitch-billing",
                HeaderValue::from_static("token-market"),
            );
            r.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            r
        }
        Ok(r) => {
            let mut error = declined(
                &path,
                trigger,
                reset,
                "The Token Market could not complete this request.",
            );
            for name in ["x-tokenswitch-order-id", "x-should-retry"] {
                if let Some(value) = r.headers().get(name) {
                    error.headers_mut().insert(name, value.clone());
                }
            }
            error
        }
        Err(e) => declined(&path, trigger, reset, reason(&e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn offline_is_retryable_in_each_protocol_and_only_buyers_see_refunds() {
        for path in [
            "/v1/responses",
            "/v1/messages",
            "/v1beta/models/gemini:generateContent",
        ] {
            for subscribed in [false, true] {
                let r = offline(path, subscribed, "", None, StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(r.headers()[header::RETRY_AFTER], "5");
                assert_eq!(r.headers()["x-tokenswitch-error-code"], OFFLINE);
                let raw = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
                let v: Value = serde_json::from_slice(&raw).unwrap();
                assert_eq!(v["code"], OFFLINE);
                assert_eq!(
                    v["error"]["message"].as_str().unwrap().contains("refunded"),
                    subscribed
                );
                match path {
                    "/v1/messages" => assert_eq!(v["error"]["type"], "overloaded_error"),
                    "/v1/responses" => assert_eq!(v["error"]["code"], OFFLINE),
                    _ => assert_eq!(v["error"]["status"], "UNAVAILABLE"),
                }
            }
        }
        let denied = declined("/v1/responses", Reason::Outage, 0, "Daily limit reached");
        assert_eq!(denied.status(), 503);
        assert!(!denied.headers().contains_key("x-tokenswitch-billing"));
        assert!(denied.extensions().get::<Pending>().is_none());
    }

    #[test]
    fn only_a_single_explicit_pre_output_quota_refusal_can_continue() {
        let mut h = HeaderMap::new();
        let name = "x-tokenswitch-error-code";
        assert!(!refused(StatusCode::FORBIDDEN, &h));
        h.insert(name, HeaderValue::from_static("value_quota_busy"));
        assert!(!refused(StatusCode::FORBIDDEN, &h));
        h.insert(name, HeaderValue::from_static(CODE));
        assert!(refused(StatusCode::FORBIDDEN, &h));
        for status in [
            StatusCode::OK,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::UNAUTHORIZED,
            StatusCode::BAD_GATEWAY,
        ] {
            assert!(!refused(status, &h));
        }
        h.insert("x-tokenswitch-upstream-sent", HeaderValue::from_static("1"));
        assert!(!refused(StatusCode::FORBIDDEN, &h));
        h.remove("x-tokenswitch-upstream-sent");
        h.append(name, HeaderValue::from_static("model_not_found"));
        assert!(!refused(StatusCode::FORBIDDEN, &h));
    }

    #[tokio::test]
    async fn both_protocols_keep_the_share_error_and_explain_the_refusal() {
        for path in [
            "/v1/messages",
            "/v1/chat/completions",
            "/v1/responses",
            "/v1/messages/count_tokens",
            "/v1/images/generations",
        ] {
            for why in [UNSUPPORTED, "Balance too low."] {
                let r = denied(path, 86400000, why);
                assert_eq!(r.status(), StatusCode::FORBIDDEN);
                assert_eq!(r.headers()["x-tokenswitch-error-code"], CODE);
                assert!(!r.headers().contains_key("x-tokenswitch-billing"));
                let b = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
                let v: Value = serde_json::from_slice(&b).unwrap();
                assert_eq!(v["error"]["code"], CODE);
                assert!(v["error"]["message"].as_str().unwrap().contains(why));
            }
        }
    }
}
