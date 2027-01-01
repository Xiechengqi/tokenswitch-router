//! Public API key verdicts and SDK-compatible error bodies.
use std::time::Duration;

use axum::{
    Json,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use crate::config::Config;

pub(crate) type KeyLookup<T> = Result<T, KeyError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyError {
    Missing,
    Ambiguous,
    WrongType,
    Revoked,
    Expired,
    ShareRestricted,
    DailyLimit(i64),
    Invalid,
    /// The account or binding cannot be used. Never charge or cache this result.
    Inactive,
    Limited(Duration),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeySite {
    Market,
    Gateway,
    Share,
}

pub(crate) fn market_token(headers: &HeaderMap) -> KeyLookup<&str> {
    let count = ["authorization", "x-api-key", "x-goog-api-key"]
        .iter()
        .map(|name| headers.get_all(*name).iter().count())
        .sum::<usize>();
    if count > 1 {
        return Err(KeyError::Ambiguous);
    }
    crate::market_finance_auth::bearer_token(headers)
        .or_else(|| {
            headers
                .get("x-api-key")
                .or_else(|| headers.get("x-goog-api-key"))?
                .to_str()
                .ok()
        })
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .ok_or(KeyError::Missing)
}

impl KeySite {
    pub(crate) fn check_type(self, raw: &str) -> KeyLookup<()> {
        match self {
            Self::Market if raw.starts_with("ccrt_") || raw.starts_with("ccsk_") => {
                Err(KeyError::WrongType)
            }
            Self::Market if !raw.starts_with("tm_live_") || raw.len() > 128 => {
                Err(KeyError::Invalid)
            }
            Self::Gateway | Self::Share if raw.starts_with("tm_live_") => Err(KeyError::WrongType),
            _ => Ok(()),
        }
    }

    pub(crate) fn url(self, config: &Config) -> String {
        let page = match self {
            Self::Market => "/token-market/",
            Self::Gateway | Self::Share => "/account/security/",
        };
        format!("{}{page}", config.web_origin())
    }
}

impl KeyError {
    pub(crate) fn response(self, config: &Config, site: KeySite, path: &str) -> Response {
        let url = site.url(config);
        let (code, message) = match self {
            Self::Missing => ("api_key_missing", format!(
                "No API key was sent. Send your key as \"Authorization: Bearer <key>\" or \"x-api-key\". Get one at {url}"
            )),
            Self::Ambiguous => ("api_key_ambiguous",
                "More than one API key header was sent. Send only one of Authorization, x-api-key or x-goog-api-key.".into()),
            Self::WrongType if site == KeySite::Market => ("api_key_wrong_type", format!(
                "This is not a Token Market key. The Token Market needs its own key, starting with tm_live_. Create one at {url}"
            )),
            Self::WrongType => ("api_key_wrong_type", format!(
                "This is a Token Market key. This address needs your account API key. Get it at {url}"
            )),
            Self::Expired => ("api_key_expired", "This API key has expired. 这把 Key 已到期。".into()),
            Self::ShareRestricted => ("api_key_share_restricted", "This API key cannot use this Share. 这把 Key 的可用范围不包括这份 Share。".into()),
            Self::DailyLimit(ms) => {
                let reset=chrono::DateTime::from_timestamp_millis(ms).unwrap().format("%Y-%m-%d %H:%M UTC");
                ("api_key_daily_limit", format!("This API key has reached its daily limit. Resets at {reset}. 这把 Key 已达到每天上限，将于 {reset} 重置。"))
            }
            Self::Revoked => ("api_key_revoked", format!(
                "This API key was deleted or replaced. Update your tool with a current key from {url}"
            )),
            Self::Invalid | Self::Inactive => ("api_key_invalid", format!(
                "This API key is not valid. Check that it was copied completely, or get a new one at {url}"
            )),
            Self::Limited(wait) => ("api_key_attempts_limited", format!(
                "Too many different invalid API keys were sent from your network. Keys that worked before are not affected. Try again in {} seconds.", wait.as_secs()
            )),
        };
        let status = match self {
            Self::Limited(_) | Self::DailyLimit(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::ShareRestricted => StatusCode::FORBIDDEN,
            _ => StatusCode::UNAUTHORIZED,
        };
        let mut body = json!({"message": message, "code": code});
        if site == KeySite::Gateway {
            body["details"] = json!({});
        }
        let mut body = protocol_body(path, status, body);
        if let Self::DailyLimit(ms) = self {
            body["details"] = json!({"resetAtMs":ms,"retryable":false});
            body["error"]["resetAtMs"] = json!(ms);
            body["error"]["retryable"] = json!(false);
        }
        let mut response = (status, Json(body)).into_response();
        response.extensions_mut().insert(self);
        if status == StatusCode::TOO_MANY_REQUESTS {
            let (reset, text) = match self {
                Self::DailyLimit(ms) => (Some(ms), "Check your API key's daily limit"),
                _ => (None, "Check your API key settings"),
            };
            response
                .extensions_mut()
                .insert(crate::proxy::limit_reply::Limit::new(reset, text, &url));
        }
        let headers = response.headers_mut();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert("x-share-router-error", HeaderValue::from_static("true"));
        headers.insert("x-tokenswitch-error-code", HeaderValue::from_static(code));
        headers.insert(
            "x-tokenswitch-error-scope",
            HeaderValue::from_static("router"),
        );
        if site == KeySite::Share {
            let reason = if self == Self::Missing {
                "missing-router-api-token"
            } else {
                "invalid-router-api-token"
            };
            headers.insert(
                "x-share-router-error-reason",
                HeaderValue::from_static(reason),
            );
        }
        if let Self::Limited(wait) = self {
            headers.insert(header::RETRY_AFTER, wait.as_secs().into());
        } else {
            headers.insert("x-should-retry", HeaderValue::from_static("false"));
        }
        response
    }
}

/// Preserve the Router fields and add the envelope expected by the calling SDK.
pub(crate) fn protocol_body(path: &str, status: StatusCode, mut body: Value) -> Value {
    let anthropic = path.starts_with("/v1/messages") || path == "/messages";
    let kind = match status.as_u16() {
        401 => "authentication_error",
        402 | 403 => "permission_error",
        404 if anthropic => "not_found_error",
        429 => "rate_limit_error",
        503 if anthropic => "overloaded_error",
        500.. => "api_error",
        _ => "invalid_request_error",
    };
    if anthropic {
        body["type"] = json!("error");
        body["error"] = json!({"type": kind, "message": body["message"], "code": body["code"]});
    } else if path.contains("/v1beta/") {
        let rpc = match status.as_u16() {
            401 => "UNAUTHENTICATED",
            402 | 403 => "PERMISSION_DENIED",
            404 => "NOT_FOUND",
            409 => "ABORTED",
            429 => "RESOURCE_EXHAUSTED",
            503 => "UNAVAILABLE",
            504 => "DEADLINE_EXCEEDED",
            500.. => "INTERNAL",
            _ => "INVALID_ARGUMENT",
        };
        body["error"] = json!({"code": status.as_u16(), "status": rpc, "message": body["message"]});
    } else {
        body["error"] =
            json!({"message": body["message"], "type": kind, "param": null, "code": body["code"]});
    }
    body
}
