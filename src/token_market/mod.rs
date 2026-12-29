//! First-party metered model calls. The Share grant controls supply;
//! the authenticated buyer controls the wallet and conversation scope.
use crate::{
    db::{Connection, OptionalExtension, TransactionBehavior, params},
    error::AppError,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) mod admission;
pub(crate) mod authority;
mod billing;
pub(crate) use billing::MATURITY_MS;
mod demand;
mod estimates;
mod evidence;
mod stops;
pub(crate) use evidence::record_receipt;
mod failure;
mod key_vault;
mod keys;
pub(crate) mod listing;
pub(crate) mod listing_notices;
pub(crate) mod offer_changes;
pub(crate) mod official_prices;
pub(crate) mod overflow;
pub(crate) mod routes;
use routes::Api;
mod panel;
pub(crate) mod price_notices;
mod pricing;
mod queue;
pub(crate) use queue::shutdown;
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

fn atomic<T>(c: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let value = f(&tx)?;
    tx.commit()?;
    Ok(value)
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
    let (message, details) = if busy {
        (
            format!("All sellers of {model} are busy right now. Retry in a few seconds."),
            json!({"reason":"busy","retryAfterSeconds":5}),
        )
    } else {
        (
            format!("No seller of {model} is available right now."),
            json!({"reason":"no_supply"}),
        )
    };
    AppError::Coded {
        status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
        code: "model_temporarily_unavailable",
        message,
        details,
    }
}

fn unavailable_until(model: &str, until: Option<i64>, ts: i64) -> AppError {
    let mut err = unavailable(model, false);
    if let Some(end) = until.filter(|&t| t > ts && t < i64::MAX)
        && let AppError::Coded { details, .. } = &mut err
    {
        details["retryAfterSeconds"] = json!(1 + (end - ts - 1) / 1000);
    }
    err
}

#[cfg(test)]
mod spend_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::continue_with_test_offer;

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
