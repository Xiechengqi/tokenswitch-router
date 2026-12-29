//! Native v1, hosted checkout. PerPay owns the collection accounts and exact-price slots.
use super::*;
use serde_json::{Value, json};
mod admin;
mod client;
mod orders;
mod review;
mod settle;
#[cfg(test)]
mod tests;
mod webhook;
use client::{Client, Order, sha};
use orders::{Local, load};
pub(super) use orders::{create, preflight, run, wake_tx};
pub(super) const KIND: &str = "perpay";
// Internal key type marker. It is never sent as an API credential.
pub(super) const KEY_ID: &str = "perpay:native:v1";

pub(super) fn router() -> Router<ServerState> {
    Router::new()
        .route(
            "/v1/admin/market-perpay",
            get(admin::summary).put(admin::configure),
        )
        .route("/v1/admin/market-perpay/rollout", put(admin::rollout))
        .route("/v1/admin/market-perpay/orders/:id", post(review::decision))
        .route("/v1/admin/market-perpay/events/:id", get(admin::event))
        .route(
            "/v1/payment-webhooks/perpay/:channel",
            post(webhook::receive).layer(DefaultBodyLimit::max(128 * 1024)),
        )
}
fn unavailable() -> AppError {
    AppError::ServiceUnavailable("PerPay unavailable".into())
}
fn conflict() -> AppError {
    AppError::Conflict("PerPay order or configuration changed; refresh before retrying".into())
}
pub(super) fn is_channel(c: &Connection, id: &str) -> Result<bool, AppError> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM market_payment_channels WHERE id=?1 AND gateway_kind='perpay')",params![id],|r|r.get(0)).map_err(db_error("read PerPay channel"))
}
pub(super) fn is_order(c: &Connection, id: &str) -> Result<bool, AppError> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_perpay_orders WHERE order_id=?1)",
        params![id],
        |r| r.get(0),
    )
    .map_err(db_error("read PerPay order"))
}
pub(super) fn reject_channel(c: &Connection, id: &str) -> Result<(), AppError> {
    if is_channel(c, id)? {
        return Err(conflict());
    }
    Ok(())
}
pub(super) fn is_order_or_correction(c: &Connection, id: &str) -> Result<bool, AppError> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_topup_orders t JOIN market_perpay_orders p
         ON p.order_id=COALESCE(t.corrects_order_id,t.id) WHERE t.id=?1)",
        params![id],
        |r| r.get(0),
    )
    .map_err(db_error("check PerPay credit"))
}
pub(super) fn reject_order(c: &Connection, id: &str) -> Result<(), AppError> {
    if is_order_or_correction(c, id)? {
        return Err(conflict());
    }
    Ok(())
}
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(super) struct BuyerOrder {
    pub expires_at: Option<String>,
    pub cny_amount_fen: i64,
    pub received_fen: Option<i64>,
    pub review: bool,
}
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(super) struct Quote {
    pub cny_amount_fen: i64,
    pub rate_micros: i64,
    pub rate_source_timestamp: i64,
    pub rate_fetched_at: i64,
}
impl Quote {
    fn fresh(&self, ts: i64) -> bool {
        (ts - 48 * 3600..=ts + 300).contains(&self.rate_source_timestamp)
            && (ts - 3600..=ts + 300).contains(&self.rate_fetched_at)
    }
    pub fn new(c: &Connection, minor: i64, ts: i64) -> Result<Self, AppError> {
        let fx = crate::market_fx::load_snapshot(c, 0)?;
        let fen = (i128::from(minor) * i128::from(fx.rate_micros) + 500_000) / 1_000_000;
        let data = Self {
            cny_amount_fen: i64::try_from(fen).map_err(|_| quotes::stale_quote())?,
            rate_micros: fx.rate_micros,
            rate_source_timestamp: fx.source_timestamp.unwrap_or_default(),
            rate_fetched_at: fx.fetched_at.unwrap_or_default(),
        };
        if !data.fresh(ts)
            || !(1_000_000..=20_000_000).contains(&data.rate_micros)
            || !(1..=9_999_999_998).contains(&fen)
        {
            return Err(AppError::Coded {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "PERPAY_FX_STALE",
                message: "No fresh USD/CNY settlement rate".into(),
                details: json!({}),
            });
        }
        Ok(data)
    }
    pub fn insert(&self, c: &Connection, id: &str) -> Result<(), AppError> {
        c.execute("INSERT INTO market_perpay_quotes(quote_id,cny_fen,rate_micros,source,source_timestamp,fetched_at) VALUES(?1,?2,?3,'api.exchangerate.fun',?4,?5)",params![id,self.cny_amount_fen,self.rate_micros,self.rate_source_timestamp,self.rate_fetched_at]).map_err(db_error("freeze PerPay quote"))?;
        Ok(())
    }
    pub fn load(c: &Connection, id: &str) -> Result<Option<Self>, AppError> {
        c.query_row("SELECT cny_fen,rate_micros,source_timestamp,fetched_at FROM market_perpay_quotes WHERE quote_id=?1",params![id],|r|Ok(Self{cny_amount_fen:r.get(0)?,rate_micros:r.get(1)?,rate_source_timestamp:r.get(2)?,rate_fetched_at:r.get(3)?})).optional().map_err(db_error("read PerPay quote"))
    }
}
