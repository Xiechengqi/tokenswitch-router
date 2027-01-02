//! First-party metered model calls. The Share grant controls supply;
//! the authenticated buyer controls the wallet and conversation scope.
use crate::{
    db::{Connection, OptionalExtension, params},
    error::AppError,
    market_common::atomic,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) mod admission;
pub(crate) mod authority;
mod avoid;
mod billing;
mod conversations;
pub(crate) use billing::{MATURITY_MS, buyer_open_tx, buyer_pause_tx};
mod demand;
mod estimates;
mod evidence;
mod stops;
pub(crate) use evidence::record_receipt;
mod failure;
mod keep_open;
mod key_vault;
mod keys;
mod limits;
pub(crate) use limits::BuyerLimits;
pub(crate) mod listing;
pub(crate) mod listing_notices;
pub(crate) mod offer_changes;
pub(crate) mod official_prices;
pub(crate) mod overflow;
pub(crate) mod routes;
mod routing;
use routes::Api;
mod panel;
pub(crate) mod price_notices;
mod pricing;
mod queue;
mod request;
pub(crate) mod review;
use crate::market_claims::{self, Market::Token};
pub(crate) mod schedule;
mod scheduler;
pub(crate) mod search;
mod source_requests;
mod speed;
pub(crate) mod spend;
mod suggest;
mod supply;
mod trial;
pub(crate) mod usage_check;

pub(crate) use estimates::EstimateBook;
pub(crate) use key_vault::KeyVault;
pub(crate) use speed::SpeedBook;

type Result<T> = std::result::Result<T, AppError>;

fn time(ms: i64) -> Result<String> {
    DateTime::from_timestamp_millis(ms)
        .map(|d| d.to_rfc3339())
        .ok_or_else(|| AppError::Internal("invalid market timestamp".into()))
}

fn decode<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(|e| AppError::Internal(format!("invalid market record: {e}")))
}

fn encode<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|e| AppError::Internal(format!("encode market record: {e}")))
}

fn audit(
    c: &Connection,
    actor: &str,
    action: &str,
    subject: &str,
    detail: Value,
    now: i64,
) -> Result<i64> {
    c.execute("INSERT INTO token_market_audit(actor,action,subject,details_json,created_ms) VALUES(?1,?2,?3,?4,?5)",
        params![actor,action,subject,detail.to_string(),now])?;
    Ok(c.last_insert_rowid())
}

fn inactive() -> AppError {
    unavailable("this model", false)
}

fn unavailable(model: &str, busy: bool) -> AppError {
    let details = if busy {
        json!({"reason":"busy","retryAfterSeconds":5})
    } else {
        json!({"reason":"no_supply"})
    };
    availability_error(model, details, false)
}

fn availability_error(model: &str, details: Value, zh: bool) -> AppError {
    let message = match (details["reason"].as_str(), zh) {
        (Some("market_closed"), true) => "Token 市场暂停接单，请联系站长。这次没有收费，恢复后 Key 照常可用。".into(),
        (Some("market_closed"), false) => "The Token Market isn't taking requests right now. Contact the site owner. You weren't charged, and your key works again once it reopens.".into(),
        (Some("seller_failed"), true) => "卖家的上游服务出错了，这次没有收费。请重试。".into(),
        (Some("seller_failed"), false) => {
            "The seller's upstream service failed. You weren't charged. Please try again.".into()
        }
        (Some("busy"), true) => format!("{model} 的卖家现在都在忙，请过几秒再试。"),
        (Some("busy"), false) => {
            format!("All sellers of {model} are busy right now. Retry in a few seconds.")
        }
        _ => match (
            details["retryAfterSeconds"].as_i64(),
            details["limited"] == true,
            zh,
        ) {
            (Some(n), true, true) => format!("{model} 的卖家暂时接不了单，约 {n} 秒后恢复。"),
            (Some(n), true, false) => format!(
                "Sellers of {model} can't take orders right now. Try again in about {n} seconds."
            ),
            (Some(n), false, true) => format!("{model} 的卖家刚出过错，约 {n} 秒后恢复。"),
            (Some(n), false, false) => format!(
                "Sellers of {model} are recovering from an error. Try again in about {n} seconds."
            ),
            (None, _, true) => format!("目前没有卖家能提供 {model}。"),
            (None, _, false) => format!("No seller of {model} is available right now."),
        },
    };
    availability(message, details)
}

fn supplier_scope_error(
    model: &str,
    mut details: Value,
    allowed: &[String],
    available: &[String],
    edit: Option<&str>,
    zh: bool,
) -> AppError {
    const LIMIT: usize = 3;
    let names = |ids: &[String]| {
        let mut text = ids
            .iter()
            .take(LIMIT)
            .map(|id| {
                let (cn, en) = crate::secret_protection::supplier_name(id);
                if zh { cn } else { en }
            })
            .collect::<Vec<_>>()
            .join(if zh { "、" } else { ", " });
        if ids.len() > LIMIT {
            text.push_str(if zh { "等" } else { " and others" });
        }
        text
    };
    details["reason"] = json!("supplier_scope");
    details["allowed"] = json!(&allowed[..allowed.len().min(LIMIT)]);
    details["available"] = json!(&available[..available.len().min(LIMIT)]);
    let allowed = names(allowed);
    let available = names(available);
    let message = match (edit, zh) {
        (Some(link), true) => format!(
            "这个 Key 允许的供应商（{allowed}）现在没有 {model} 的卖家。有卖家的供应商：{available}。可到 {link} 修改 Key。"
        ),
        (Some(link), false) => format!(
            "No seller from the suppliers this key allows ({allowed}) offers {model} right now. {available} has sellers. Edit the key at {link}."
        ),
        (None, true) => format!("供应商（{allowed}）现在没有 {model} 的卖家，请换一家。"),
        (None, false) => {
            format!("{allowed} has no seller of {model} right now. Choose another supplier.")
        }
    };
    availability(message, details)
}

fn excluded_sellers_error(model: &str, mut details: Value, link: &str, zh: bool) -> AppError {
    details["reason"] = json!("excluded_sellers");
    let message = if zh {
        format!("除了你不再用的卖家，现在没有别人能提供 {model}。可到 {link} 恢复。这次没有收费。")
    } else {
        format!(
            "Only sellers you've stopped using can offer {model} right now. Restore them at {link}. You weren't charged."
        )
    };
    availability(message, details)
}

fn availability(message: String, details: Value) -> AppError {
    AppError::Coded {
        status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
        code: "model_temporarily_unavailable",
        message,
        details,
    }
}

fn limited(reason: &str) -> bool {
    matches!(
        reason,
        "model_throttled"
            | "model_capacity"
            | "account_unavailable"
            | "account_busy"
            | "grant_busy"
            | "share_busy"
            | "client_busy"
            | "window_exhausted"
            | "grant_exhausted"
            | "grant_unavailable"
    )
}

fn unavailable_until(model: &str, until: Option<i64>, ts: i64, limited: bool) -> AppError {
    let mut details = json!({"reason":"no_supply"});
    if let Some(end) = until.filter(|&t| t > ts && t < i64::MAX) {
        details["retryAfterSeconds"] = json!(1 + (end - ts - 1) / 1000);
        if limited {
            details["limited"] = json!(true);
        }
    }
    availability_error(model, details, false)
}

#[cfg(test)]
mod spend_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::{continue_with_test_offer, running_paid_request};

pub(crate) fn verified_tx(c: &Connection, id: &str) -> Result<bool> {
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_verified_orders WHERE id=?1)",
        params![id],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(false);
    }
    billing::reprice_tx(c, id)
}

pub(crate) fn email(domain: &str) -> String {
    let raw = domain.trim();
    let url = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("https://{raw}")
    };
    let host = reqwest::Url::parse(&url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|s| s.trim_end_matches('.').to_ascii_lowercase())
        })
        .unwrap_or_default();
    format!("token@{host}")
}

pub(crate) mod control;
mod delivery;
pub(crate) mod inference;
pub(crate) mod worker;

#[derive(Clone)]
pub(crate) struct Dispatch {
    pub api: Api,
    pub stream: bool,
    pub(crate) window: schedule::Window,
    pub(crate) attempt: String,
    pub(crate) share: String,
    pub(crate) installation: String,
    pub(crate) email: String,
    pub(crate) buyer: String,
    pub(crate) buyer_email: String,
    pub(in crate::token_market) principal: inference::Buyer,
    pub(crate) context: crate::ingress_context::TokenMarketContext,
    /// Where the buyer really is. The address stays in the Router, for bans
    /// and the map; the seller sees the country as with any Share request.
    pub(crate) origin: crate::models::ClientMetadata,
    /// Long reasoning or a buffered reply: allow a late first byte.
    pub(crate) slow: bool,
    /// Whether any byte may have reached the seller.
    pub(crate) sent: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
#[derive(Clone)]
pub(crate) struct FromClient;

#[derive(Clone, Default)]
pub(crate) struct ClientSignals {
    pub local_code: Option<String>,
    pub capacity: Option<(u32, u32)>,
}
impl ClientSignals {
    pub fn read(h: &axum::http::HeaderMap) -> Self {
        let field = |k: &str| {
            let mut values = h.get_all(k).iter();
            let v = values.next()?.to_str().ok()?;
            (values.next().is_none() && !v.is_empty()).then_some(v)
        };
        let local_code = field("x-tokenswitch-internal-market-error")
            .filter(|s| s.len() <= 96 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .map(str::to_owned);
        let capacity = field("x-tokenswitch-internal-market-load")
            .and_then(|v| {
                let (n, m) = v.split_once('/')?;
                Some((n.parse::<u32>().ok()?, m.parse::<u32>().ok()?))
            })
            .filter(|(_, m)| *m > 0);
        Self {
            local_code,
            capacity,
        }
    }
}

#[derive(Clone)]
pub(crate) struct IngressRejected;

#[derive(Clone)]
pub(crate) struct ScheduleRejected(pub &'static str);

fn now() -> i64 {
    Utc::now().timestamp_millis()
}

fn invalid(message: &str) -> AppError {
    AppError::BadRequest(message.into())
}

fn hash(data: impl AsRef<[u8]>) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(data))
}
