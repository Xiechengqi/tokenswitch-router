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

/// How the upstream turned an account away, as evidence for the Router owner.
/// A ban also rests the account; the other kinds change nothing.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Refusal {
    /// `banned`, `login_lost`, or `denied` when it did not say why.
    pub kind: &'static str,
    pub code: Option<String>,
}

pub(super) fn refusal(status: u16, document: &Value, header: &str) -> Option<Refusal> {
    if !matches!(status, 400..=403) {
        return None;
    }
    let mut codes = vec![code(document)];
    codes.extend(
        ["/detail/code", "/error/status"]
            .iter()
            .filter_map(|path| document.pointer(path)?.as_str()),
    );
    // Google names the reason in a list of typed details.
    codes.extend(
        document
            .pointer("/error/details")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x["reason"].as_str()),
    );
    codes.push(header);
    let named = codes.iter().find_map(|code| {
        let kind = match code.to_ascii_lowercase().as_str() {
            "account_disabled"
            | "account_deactivated"
            | "account_suspended"
            | "account_banned"
            | "deactivated_workspace"
            | "organization_disabled"
            | "account_state_invalid"
            | "consumer_suspended"
            | "tos_violation" => "banned",
            "token_invalidated"
            | "token_revoked"
            | "token_expired"
            | "invalid_token"
            | "access_token_expired"
            | "invalid_api_key"
            | "authentication_error"
            | "tokenswitch_auth_error" => "login_lost",
            _ => return None,
        };
        Some((kind, *code))
    });
    // Anthropic closes an account with a generic code and this fixed sentence.
    let closed = document
        .pointer("/error/message")
        .and_then(Value::as_str)
        .is_some_and(|m| m.starts_with("This organization has been disabled"));
    let (kind, code) = match named {
        _ if closed => ("banned", "organization_disabled"),
        Some(found) => found,
        None if status == 401 => ("login_lost", codes[0]),
        // An unexplained 403 may be a soft block of the account.
        None if status == 403 && provider(codes[0], document, Some(status)).is_none() => {
            ("denied", codes[0])
        }
        None => return None,
    };
    let code = (!code.is_empty()
        && code.len() <= 64
        && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then(|| code.to_owned());
    Some(Refusal { kind, code })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_refused_account_is_told_from_a_refused_request() {
        let kind = |status, v: Value| refusal(status, &v, "").map(|r| r.kind);
        assert_eq!(
            kind(401, json!({"error":{"code":"account_deactivated"}})),
            Some("banned")
        );
        assert_eq!(
            kind(402, json!({"detail":{"code":"deactivated_workspace"}})),
            Some("banned")
        );
        assert_eq!(
            kind(
                400,
                json!({"error":{"type":"invalid_request_error","message":"This organization has been disabled."}})
            ),
            Some("banned")
        );
        assert_eq!(
            kind(
                403,
                json!({"error":{"status":"PERMISSION_DENIED","details":[{"reason":"TOS_VIOLATION"}]}})
            ),
            Some("banned")
        );
        assert_eq!(
            kind(401, json!({"error":{"type":"authentication_error"}})),
            Some("login_lost")
        );
        assert_eq!(kind(401, Value::Null), Some("login_lost"));
        assert_eq!(kind(403, Value::Null), Some("denied"));
        // Quota, policy and model answers are about something else.
        for (status, code) in [
            (402, "insufficient_quota"),
            (403, "usage_limit_reached"),
            (403, "content_policy_violation"),
            (403, "model_access_denied"),
            (400, "invalid_request_error"),
            (429, "rate_limit_exceeded"),
        ] {
            assert_eq!(kind(status, json!({"error":{"code":code}})), None, "{code}");
        }
        let odd = refusal(401, &json!({"error":{"code":"a b"}}), "").unwrap();
        assert_eq!(odd.code, None);
    }
}
