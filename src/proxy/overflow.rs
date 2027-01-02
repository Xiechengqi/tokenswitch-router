//! A Share refusal is a candidate, never a purchase. Only the outer HTTP
//! handler consumes it, once the Share permits and routing loop are finished.
use super::*;
use crate::share_daily::usage::{
    self, AccountCheck, AccountReason, Continuation, Overflow, Reason,
};
use axum::http::request::Parts;

pub(super) const OFFLINE: &str = "share_offline";
pub(super) const ACCOUNT: &str = "share_account_limited";
pub(super) const ACCOUNT_UNAVAILABLE: &str = "share_account_unavailable";

pub(super) const CODE: &str = "value_quota_exhausted";
const UNSUPPORTED: &str = "The Token Market does not support this endpoint.";
const KEY_LIMIT: &str = "The request would exceed your daily pay-as-you-go limit.";
const BALANCE: &str = "Your wallet balance is too low.";
const NO_MODEL: &str = "This model is not sold on the Token Market for this API.";
const CANNOT_ACCEPT: &str = "The Token Market cannot accept this request.";
const NO_SUPPLIER: &str = "No Token Market supplier is available.";
const SUPPLIER_SCOPE: &str = "The suppliers this key allows have no seller right now.";
const EXCLUDED_SELLERS: &str = "Only sellers you've stopped using are available right now.";
const INACTIVE: &str = "Automatic pay-as-you-go is no longer active.";
const RESERVED: &str = "Token Market capacity or funds are reserved for running requests.";
const INCOMPLETE: &str = "The Token Market could not complete this request.";

#[derive(Clone)]
pub(super) struct Pending {
    wait: Option<Arc<long_answer::Wait>>,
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
    offline_reply(path, status, format!("{message} {why}").trim_end(), capture)
}

pub(crate) fn restarting(path: &str) -> Response {
    offline_reply(
        path,
        StatusCode::SERVICE_UNAVAILABLE,
        "TokenSwitch just restarted and is reconnecting to this Share. Please try again in a few seconds.",
        None,
    )
}

fn offline_reply(
    path: &str,
    status: StatusCode,
    message: &str,
    capture: Option<&ShareErrorCapture>,
) -> Response {
    let body = crate::key_errors::protocol_body(
        path,
        status,
        serde_json::json!({
            "code": OFFLINE, "message": message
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
    pub(super) installation: String,
    pub(super) subdomain: String,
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

fn account_lookup<'a>(
    state: &'a ServerState,
    (share, buyer, email): (&'a str, &'a str, &'a str),
    check: AccountCheck,
) -> futures_util::future::BoxFuture<'a, Continuation> {
    Box::pin(async move {
        let c = state.store.conn.lock().await;
        usage::continuation_tx(
            &c,
            share,
            buyer,
            email,
            Reason::Account,
            check,
            Utc::now().timestamp_millis(),
        )
        .unwrap_or_else(|e| {
            warn!(error=%e, "Share account continuation unavailable");
            Continuation::default()
        })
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
        return Err(refusals::tag(
            denied(parts.uri.path(), g.reset_ms, ""),
            parts,
            (share, buyer, email),
            refusals::Cause::Quota,
        ));
    }
    Ok(None)
}

async fn authorize(
    state: &ServerState,
    parts: &Parts,
    body: &mut Body,
    user_ip: &str,
    binding: &Binding,
) -> Result<(UserApiTokenPrincipal, StdMutex<ShareErrorCapture>), Response> {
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
    let (actor, _, _) = authenticate_share(
        state,
        parts,
        body,
        user_ip,
        (&binding.id, Some(&binding.installation), &binding.subdomain),
        &capture,
        false,
    )
    .await?;
    check_share_policy(state, parts, &binding.id, user_ip, &capture).await?;
    check_request_secrets(state, parts, body, &actor.user_id, &binding.id).await?;
    check_model_block(state, parts, &binding.id, body).await?;
    Ok((actor, capture))
}

// A send error will be observed on Drop. Only the guardless path reports it here.
pub(super) fn observe_offline(
    state: &ServerState,
    guard: Option<&mut ShareLlmProxyMetricsGuard>,
    parts: &Parts,
    share: &str,
    email: &str,
) {
    if let Some(guard) = guard {
        guard.failure_code = Some(OFFLINE.into());
        if state.recovering(share).is_some() {
            // Keep the proxy metric, omit the buyer observation on Drop.
            guard.caller_email = None;
        }
    } else if state.recovering(share).is_none() {
        crate::share_daily::outage::observe(
            share,
            Some(email),
            503,
            None,
            Some(OFFLINE),
            service_request(parts),
        );
    }
}

pub(super) async fn no_route(
    state: &ServerState,
    parts: &Parts,
    mut body: Body,
    user_ip: &str,
    binding: Binding,
) -> Response {
    let (actor, capture) = match authorize(state, parts, &mut body, user_ip, &binding).await {
        Ok(v) => v,
        Err(response) => return response,
    };
    // There is no metrics guard without a route. Record the Share failure
    // before handing the original request to the outer purchase handler.
    observe_offline(state, None, parts, &binding.id, &actor.email);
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

/// A skipped Share needs either a known future reset or a matching 401
/// observation. Buying still needs an outage and fresh authorization.
pub(super) async fn unavailable(
    state: &ServerState,
    parts: &Parts,
    raw: Bytes,
    ip: &str,
    binding: Binding,
    cooldown: Option<&str>,
) -> Option<Response> {
    if state.proxy.route_by_share_id(&binding.id).await.is_none() {
        return Some(no_route(state, parts, Body::from(raw), ip, binding).await);
    }
    let check = match cooldown? {
        "unauthorized" => AccountCheck::UnauthorizedCooldown,
        _ => AccountCheck::Refusal(429),
    };
    let actor = &parts.extensions.get::<UnifiedIdentity>()?.actor;
    let ids = (
        binding.id.as_str(),
        actor.user_id.as_str(),
        actor.email.as_str(),
    );
    let result = account_lookup(state, ids, check).await;
    let mut limit = result
        .account
        .filter(|a| a.reason == AccountReason::Login || a.reset.is_some())?;
    authorize(state, parts, &mut Body::from(raw.clone()), ip, &binding)
        .await
        .ok()?;
    limit.offer &= !actor.has_daily_limit;
    let r = refusals::tag(
        StatusCode::TOO_MANY_REQUESTS.into_response(),
        parts,
        ids,
        refusals::Cause::Account(limit),
    );
    Some(match result.grant {
        Some(grant) if !actor.has_daily_limit && !is_token_count_path(parts.uri.path()) => {
            attach(r, grant, parts, raw)
        }
        _ => r,
    })
}

fn account_candidate(r: &Response) -> bool {
    use crate::route_breaker::claude::Limit;
    let status = r.status();
    let headers = r.headers();
    if !matches!(status.as_u16(), 401 | 402 | 403 | 429)
        || matches!(
            r.extensions().get::<Limit>(),
            Some(Limit::Model | Limit::Request)
        )
        || r.extensions().get::<TunnelFailure>().is_some()
    {
        return false;
    }
    if matches!(status.as_u16(), 401 | 403)
        && (share_abuse_signal(status, headers).is_some()
            || r.extensions()
                .get::<crate::request_moderation::feedback::Signal>()
                .is_some())
    {
        return false;
    }
    let code = share_error_code(status, headers);
    // Never spend on a malformed or ambiguous Client refusal.
    headers.get_all("x-tokenswitch-error-code").iter().count() == usize::from(code.is_some())
        && (busy(status, code)
            || crate::share_daily::outage::account_refusal(status.as_u16(), code))
}

/// The Client refused before sending: requests the account just turned away
/// still hold the rest of the buyer's quota. Says nothing about the account on
/// its own, but while the account's limit is on record it is the same limit.
fn busy(status: StatusCode, code: Option<&str>) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS && code == Some("value_quota_busy")
}

pub(super) async fn client(
    state: &ServerState,
    parts: &Parts,
    r: Response,
    (share, buyer, email): (Option<&str>, Option<&str>, Option<&str>),
    allow_overflow: bool,
) -> Response {
    if !account_candidate(&r)
        || (long_answer::committed(parts) && !matches!(r.status().as_u16(), 401 | 403))
        || parts
            .extensions
            .get::<crate::token_market::Dispatch>()
            .is_some()
        || !is_llm_inference_request(&parts.method, parts.uri.path())
    {
        return refusals::client(r, parts, share, buyer, email);
    }
    let (Some(share), Some(buyer), Some(email)) = (share, buyer, email) else {
        return r;
    };
    Box::pin(account(
        state,
        parts,
        r,
        (share, buyer, email),
        allow_overflow,
    ))
    .await
}

async fn account(
    state: &ServerState,
    parts: &Parts,
    mut r: Response,
    (share, buyer, email): (&str, &str, &str),
    allow_overflow: bool,
) -> Response {
    let ids = (share, buyer, email);
    let status = r.status().as_u16();
    let result = account_lookup(state, ids, AccountCheck::Refusal(status)).await;
    let Some(mut limit) = result.account else {
        return refusals::client(r, parts, Some(share), Some(buyer), Some(email));
    };
    if status == 403 && !refusals::account_forbidden(&mut r).await {
        return r;
    }
    let path = parts.uri.path();
    let eligible = allow_overflow
        && !long_answer::committed(parts)
        && parts.extensions.get::<responses_ws::Turn>().is_none()
        && is_text_metric_request(&parts.method, path)
        && !is_token_count_path(path);
    limit.offer &= eligible || (allow_overflow && limit.reason == AccountReason::Limit);
    // Drain the refusal through the Share observers before any purchase.
    // A broken stream is never replayed.
    let original = axum::body::to_bytes(
        std::mem::take(r.body_mut()),
        MAX_PROXY_ERROR_RESPONSE_BODY_BYTES,
    )
    .await;
    let complete = original.is_ok();
    if status == 429
        && let Ok(bytes) = original
        && bytes.len() <= tool_refusal::BODY_LIMIT
        && !r.headers().contains_key(header::CONTENT_ENCODING)
    {
        r.extensions_mut().insert(limit_reply::Original(bytes));
    }
    let r = refusals::tag(r, parts, ids, refusals::Cause::Account(limit));
    let Some(grant) = result.grant.filter(|_| complete && eligible) else {
        return r;
    };
    let context = parts.extensions.get::<Arc<BodyContext>>().unwrap();
    match read_proxy_request_body(
        state,
        context,
        &parts.headers,
        Body::empty(),
        path,
        "direct",
    )
    .await
    {
        Ok(raw) => attach(r, grant, parts, raw),
        Err(error) => context.error_response(&error, false),
    }
}

/// What this buyer agreed to while the Share cannot be reached.
pub(super) async fn continuation(
    state: &ServerState,
    (share, buyer, email): (&str, &str, &str),
) -> Continuation {
    let mut result = lookup(state, share, buyer, email, Reason::Outage).await;
    if result.subscribed && result.grant.is_none() {
        // The buyer may only have agreed to continue once the quota is gone.
        // If it is, the seller being offline changes nothing.
        result.grant = lookup(state, share, buyer, email, Reason::Quota)
            .await
            .grant
            .filter(|grant| grant.exhausted);
    }
    result
}

pub(super) async fn disconnected(
    state: &ServerState,
    parts: &Parts,
    body: Body,
    (share, buyer, email): (&str, &str, &str),
    allow_overflow: bool,
    capture: &StdMutex<ShareErrorCapture>,
) -> Response {
    let result = continuation(state, (share, buyer, email)).await;
    // Only a buyer who already agreed to continue spends anything here.
    if state.recovering(share).is_some() && !(allow_overflow && result.grant.is_some()) {
        return restarting(parts.uri.path());
    }
    let offline_response = |status, why| {
        let response = offline(
            parts.uri.path(),
            result.subscribed,
            why,
            Some(&capture.lock().unwrap_or_else(|p| p.into_inner())),
            status,
        );
        refusals::tag(
            response,
            parts,
            (share, buyer, email),
            refusals::Cause::Offline(result.subscribed),
        )
    };
    if !allow_overflow {
        return offline_response(
            StatusCode::FORBIDDEN,
            "Keys with a daily limit cannot use pay-as-you-go. 设了上限的 Key 不会按量继续。",
        );
    }
    let path = parts.uri.path();
    warn!(method = %parts.method, path, share_id = share, subscribed = result.subscribed,
        continues = result.grant.is_some(), "Share is offline");
    let response = offline_response(StatusCode::SERVICE_UNAVAILABLE, "");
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

/// Why pay-as-you-go could not take the request over. The buyer turned it on,
/// so the final refusal has to say what stopped it.
#[derive(Clone, Copy)]
pub(super) struct Stopped(pub &'static str);

fn declined(path: &str, trigger: Reason, reset: i64, why: &'static str) -> Response {
    let mut r = match trigger {
        Reason::Outage => offline(path, true, why, None, StatusCode::SERVICE_UNAVAILABLE),
        Reason::Quota => denied(path, reset, why),
        Reason::Account => StatusCode::TOO_MANY_REQUESTS.into_response(),
    };
    r.extensions_mut().insert(Stopped(why));
    r
}

/// The reasons above and below, for a buyer who reads Chinese.
pub(super) fn chinese_reason(why: &str) -> &'static str {
    match why {
        UNSUPPORTED => "按量续用没有接上：Token 市场不支持这个接口",
        KEY_LIMIT => "按量续用没有接上：会超过你设的按量每日上限",
        BALANCE => "按量续用没有接上：钱包余额不足",
        NO_MODEL => "按量续用没有接上：Token 市场没有人用这个接口卖这个模型",
        NO_SUPPLIER => "按量续用没有接上：Token 市场暂时没有可用的供应",
        SUPPLIER_SCOPE => "按量续用没有接上：所用 Key 允许的供应商现在没有卖家",
        EXCLUDED_SELLERS => "按量续用没有接上：只剩你不再用的卖家有货",
        INACTIVE => "按量续用已关闭",
        RESERVED => "按量续用没有接上：正在进行的请求占用了余额或供应",
        INCOMPLETE => "按量续用没有接上：Token 市场没能完成这次请求",
        _ => "按量续用没有接上：Token 市场暂时不能接这次请求",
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

pub(super) fn defer(grant: Overflow, parts: &Parts, body: Bytes, share: &str) -> Response {
    let response = declined(parts.uri.path(), grant.reason, grant.reset_ms, UNSUPPORTED);
    let response = refusals::tag(
        response,
        parts,
        (share, &grant.buyer, &grant.email),
        refusals::Cause::Quota,
    );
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
            wait: ingress.answer_wait.get().cloned(),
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
        Some("token_market_key_limit") => KEY_LIMIT,
        Some("token_market_balance_low") => BALANCE,
        Some("token_market_balance_busy" | "token_market_key_busy") => RESERVED,
        Some("model_not_found" | "api_not_supported") => NO_MODEL,
        Some("model_temporarily_unavailable") => match error {
            AppError::Coded { details, .. } if details["reason"] == "supplier_scope" => {
                SUPPLIER_SCOPE
            }
            AppError::Coded { details, .. } if details["reason"] == "excluded_sellers" => {
                EXCLUDED_SELLERS
            }
            AppError::Coded { details, .. } if details["reason"] == "market_closed" => {
                CANNOT_ACCEPT
            }
            _ => NO_SUPPLIER,
        },
        Some("market_busy") => NO_SUPPLIER,
        _ => match error {
            AppError::NotFound(_) => UNSUPPORTED,
            AppError::Unauthorized(_) => INACTIVE,
            AppError::RateLimited { .. } => RESERVED,
            _ => CANNOT_ACCEPT,
        },
    }
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct TestOffer;

pub(super) async fn finish(
    state: &ServerState,
    peer: SocketAddr,
    mut response: Response,
) -> Response {
    let Some(Pending {
        wait,
        grant,
        headers,
        uri,
        body,
    }) = response.extensions_mut().remove::<Pending>()
    else {
        return response;
    };
    // Recheck here too: a previous candidate may have offered a purchase
    // before a later attempt crossed the keep-alive deadline.
    if wait.is_some_and(|wait| wait.sent()) && !refused(response.status(), response.headers()) {
        return response;
    }
    let reset = grant.reset_ms;
    let trigger = grant.reason;
    let path = uri.path().to_owned();
    let state = state.clone();
    // The purchase runs the whole proxy again. Its own task starts on an empty
    // stack instead of below this request's frames; dropping the set when the
    // caller disconnects still cancels it.
    let mut purchase = tokio::task::JoinSet::new();
    #[cfg(test)]
    let test_offer = response.extensions_mut().remove::<TestOffer>().is_some();
    purchase.spawn(Box::pin(async move {
        #[cfg(test)]
        if test_offer {
            let c = state.store.conn.lock().await;
            assert_eq!(headers.get_all("idempotency-key").iter().count(), 1);
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap()["input"],
                "fixture"
            );
            crate::token_market::continue_with_test_offer(
                &c,
                &grant,
                headers["idempotency-key"].to_str().unwrap(),
            )?;
            return Ok(StatusCode::OK.into_response());
        }
        crate::token_market::inference::continue_share(&state, grant, peer, &uri, &headers, body)
            .await
    }));
    let result = match purchase.join_next().await {
        Some(Ok(result)) => result,
        _ => Err(AppError::Internal("Share continuation stopped".into())),
    };
    let mut result = match result {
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
            let mut error = declined(&path, trigger, reset, INCOMPLETE);
            for name in ["x-tokenswitch-order-id", "x-should-retry"] {
                if let Some(value) = r.headers().get(name) {
                    error.headers_mut().insert(name, value.clone());
                }
            }
            error
        }
        Err(e) => declined(&path, trigger, reset, reason(&e)),
    };
    if trigger == Reason::Account && result.extensions().get::<Stopped>().is_some() {
        for name in ["retry-after", "x-should-retry"] {
            result.headers_mut().remove(name);
            if let Some(value) = response.headers().get(name) {
                result.headers_mut().insert(name, value.clone());
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balance_and_key_waits_keep_the_share_reserved_explanation() {
        for code in ["token_market_balance_busy", "token_market_key_busy"] {
            let error = AppError::Coded {
                status: StatusCode::TOO_MANY_REQUESTS,
                code,
                message: String::new(),
                details: serde_json::json!({}),
            };
            assert_eq!(reason(&error), RESERVED);
        }
    }

    #[test]
    fn missing_model_and_unsupported_api_keep_the_same_share_explanation() {
        for code in ["model_not_found", "api_not_supported"] {
            let error = AppError::coded_bad_request(code, "market details", serde_json::json!({}));
            let why = reason(&error);
            assert_eq!(
                why,
                "This model is not sold on the Token Market for this API."
            );
            assert_eq!(
                chinese_reason(why),
                "按量续用没有接上：Token 市场没有人用这个接口卖这个模型"
            );
        }
    }

    #[test]
    fn only_a_supplier_scope_refusal_names_the_key() {
        let refusal = |why| AppError::Coded {
            code: "model_temporarily_unavailable",
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: String::new(),
            details: serde_json::json!({"reason":why}),
        };
        let why = reason(&refusal("supplier_scope"));
        assert_eq!(
            why,
            "The suppliers this key allows have no seller right now."
        );
        assert_eq!(
            chinese_reason(why),
            "按量续用没有接上：所用 Key 允许的供应商现在没有卖家"
        );
        let excluded = reason(&refusal("excluded_sellers"));
        assert_eq!(
            excluded,
            "Only sellers you've stopped using are available right now."
        );
        assert_eq!(
            chinese_reason(excluded),
            "按量续用没有接上：只剩你不再用的卖家有货"
        );
        let closed = reason(&refusal("market_closed"));
        assert_eq!(closed, "The Token Market cannot accept this request.");
        assert_eq!(
            chinese_reason(closed),
            "按量续用没有接上：Token 市场暂时不能接这次请求"
        );
        for other in ["busy", "no_supply", "seller_failed"] {
            assert_eq!(reason(&refusal(other)), NO_SUPPLIER);
        }
    }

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
        let mut history = Response::new(Body::empty());
        *history.status_mut() = StatusCode::BAD_REQUEST;
        history
            .headers_mut()
            .insert(name, HeaderValue::from_static("invalid_encrypted_content"));
        assert!(!refused(history.status(), history.headers()));
        assert!(!account_candidate(&history));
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
