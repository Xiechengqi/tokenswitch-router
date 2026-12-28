//! A Share refusal is a candidate, never a purchase. Only the outer HTTP
//! handler consumes it, once the Share permits and routing loop are finished.
use super::*;
use crate::share_daily::usage::Overflow;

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

pub(super) fn defer(grant: Overflow, parts: &axum::http::request::Parts, body: Bytes) -> Response {
    let mut r = denied(parts.uri.path(), grant.reset_ms, UNSUPPORTED);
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
            let mut error = denied(
                &path,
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
        Err(e) => denied(&path, reset, reason(&e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
