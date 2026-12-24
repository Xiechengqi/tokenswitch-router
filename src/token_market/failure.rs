//! Shared provider semantics for HTTP errors, JSON documents and SSE terminals.
//! A health effect alone never authorizes replay.
use super::{Value, now, scheduler::Effect};

pub(super) fn recovery_seconds(document: &Value, retry: &str) -> i64 {
    let ts = now() / 1000;
    let header = retry.trim().parse::<i64>().ok().or_else(|| {
        let date = httpdate::parse_http_date(retry.trim()).ok()?;
        Some((date.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64).saturating_sub(ts))
    });
    let body = document.get("error").unwrap_or(document);
    let absolute = body["resets_at"].as_i64().map(|at| at.saturating_sub(ts));
    let relative = body["resets_in_seconds"].as_i64();
    let reset = body
        .pointer("/details/resetsAt")
        .and_then(Value::as_str)
        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
        .map(|at| at.timestamp().saturating_sub(ts));
    [header, absolute, relative, reset]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0)
        .clamp(0, 86_400)
}

pub(super) fn code(v: &Value) -> &str {
    [&v["error"]["code"], &v["code"], &v["error"]["type"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

// Stream terminals have already committed 200. For native HTTP errors,
// respect authentication, throttling and availability before trusting a
// policy code in a legacy response body.
pub(super) fn provider(
    code: &str,
    document: &Value,
    http_status: Option<u16>,
) -> Option<(Effect, &'static str)> {
    use crate::request_moderation::feedback::Signal;
    if matches!(http_status, None | Some(400 | 403 | 422))
        && (Signal::code(code).is_some() || Signal::event(document, None).is_some())
    {
        return Some((Effect::Neutral, "invalid_request"));
    }
    Some(match code {
        "usage_limit_reached"
        | "usage_not_included"
        | "insufficient_quota"
        | "credit_balance_exhausted"
        | "subscription_sharing_usage_limit_exceeded"
        | "account_disabled"
        | "tokenswitch_rate_limited"
        | "tokenswitch_auth_error" => (Effect::Account, "account_unavailable"),
        "invalid_model"
        | "model_not_found"
        | "model_not_supported"
        | "model_access_denied"
        | "model_not_in_accessible_catalog" => (Effect::Denied, "model_denied"),
        "context_length_exceeded"
        | "unsupported_feature"
        | "invalid_prompt"
        | "invalid_encrypted_content"
        | "invalid_request_error" => (Effect::Neutral, "invalid_request"),
        // A generic provider rate limit does not establish an account-wide
        // outage. Keep it scoped to the model unless the Client identified
        // an account gate or the provider returned a quota-specific code.
        "rate_limit_exceeded" | "rate_limit_error" => (Effect::Model, "model_throttled"),
        "turn_rate_limit_exceeded"
        | "model_is_at_capacity"
        | "model_at_capacity"
        | "server_is_overloaded"
        | "slow_down" => (Effect::Model, "model_capacity"),
        "tokenswitch_timeout" => (Effect::Model, "upstream_timeout"),
        _ => return None,
    })
}

/// Only a Client-generated error, never an arbitrary response body, may name
/// one of these admission gates.
pub(super) fn local(code: &str) -> Option<(Effect, &'static str)> {
    Some(match code {
        "token_market_permit_expired" => (Effect::Neutral, "schedule_closed"),
        // The Client's binding no longer matches the signed order.
        "token_market_refused" => (Effect::Neutral, "binding_changed"),
        "token_market_clock_skew" => (Effect::Neutral, "clock_skew"),
        "provider_requested_model_filtered" => (Effect::Binding, "binding_filtered"),
        "tokenswitch_user_concurrency_limit_exceeded" => (Effect::Grant, "grant_busy"),
        "tokenswitch_share_concurrency_limit_exceeded" => (Effect::Share, "share_busy"),
        "tokenswitch_provider_account_concurrency_limit_exceeded" => (Effect::Busy, "account_busy"),
        "tokenswitch_upstream_capacity_shed" => (Effect::Model, "model_capacity"),
        "tokenswitch_client_capacity" | "tokenswitch_request_memory_exhausted" => {
            (Effect::Client, "client_busy")
        }
        "value_quota_exhausted" => (Effect::Grant, "grant_exhausted"),
        "value_quota_busy"
        | "quota_unavailable"
        | "ACCOUNT_RESET_NOT_READY"
        | "QUOTA_LEDGER_UNAVAILABLE"
        | "QUOTA_LEDGER_CAPACITY_LIMIT"
        | "QUOTA_HISTORY_INCOMPLETE" => (Effect::Grant, "grant_unavailable"),
        _ => return None,
    })
}
