//! A Share sold as a block of daily USD-equivalent quota, prepaid for 7 or 30 days.
//!
//! The quota is measured by the Share's own Client; the money never leaves the
//! Router's ledger. A purchase, a renewal and an expansion are each one *lot*,
//! held in escrow, settled one UTC day at a time and paid out a week later.
//! What the buyer could not use because the Share was down goes straight back
//! to the wallet. See `docs/share-market/daily-quota.md`.
//!
//! Every `*_tx` function runs inside an IMMEDIATE transaction owned by its
//! caller and does no network I/O.
use crate::{
    db::{By, Connection, OptionalExtension, Row, TransactionBehavior, params},
    error::AppError,
    market_common::atomic,
    models::{ShareTokenPeriod, ShareUserPolicy},
};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) mod answered;
pub(crate) mod breakdown;
pub(crate) mod claims;
use crate::market_claims::{self, Market::Share};
pub(crate) mod concurrency;
mod content;
pub(crate) mod content_notices;
pub(crate) mod control;
pub(crate) mod covers;
pub(crate) mod ending;
mod fit;
mod guidance;
mod limits;
pub(crate) use limits::{Forecast, account_window, five_hour_full, forecast};
mod listing_advice;
pub(crate) mod listing_expiring;
pub(crate) mod listing_notices;
mod load;
pub(crate) mod maintenance;
mod money;
pub(crate) mod offers;
pub(crate) mod orders;
pub(crate) mod outage;
pub(crate) mod outage_notices;
pub(crate) mod plan_advice;
mod pools;
pub(crate) use pools::can_join;
mod record;
mod refund_notices;
mod renewal;
pub(crate) mod renewal_plan;
mod restart;
pub(crate) use restart::Recovery;
mod routes;
pub(crate) mod search;
pub(crate) mod service_counts;
mod settle;
pub(crate) mod source;
mod spare;
mod speed;
pub(crate) mod starts;
pub(crate) mod supply;
mod switch;
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod usage;
pub(crate) mod views;
pub(crate) mod whole;
pub(crate) mod worker;

use money::*;
pub(crate) use money::{EXIT_MS, WEEK_MS, monthly_units_to_cents};
#[cfg(test)]
pub(crate) use record::assert_record_indexes;
pub(crate) use record::{Record as SellerRecord, forced_refunds, provider_record};
pub(crate) use renewal::{retire_installation_tx, retire_share_tx};
pub(crate) use routes::router;

type Result<T> = std::result::Result<T, AppError>;

/// A Client lists this among its supported tariff policies once it enforces
/// `policy.dailyQuota` and sends daily statements. The Router advertises the
/// same name before it sends or accepts either.
pub(crate) const CAPABILITY: &str = "dailyQuotaV1";
const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 3_600_000;

fn now() -> i64 {
    Utc::now().timestamp_millis()
}

pub(crate) fn pool_name(id: &str) -> &str {
    pools::PLANS
        .iter()
        .find(|p| p.id == id)
        .map_or(id, |p| p.name)
}

pub(crate) fn public_pools(c: &Connection, ts: i64) -> Result<Value> {
    pools::list(c, None, ts)
}

pub(crate) fn monthly_price_cents(daily: i64, rate: i64) -> i64 {
    period_price_cents(daily, rate, PERIOD_DAYS)
}

pub(crate) fn period_price_cents(daily: i64, rate: i64, days: i64) -> i64 {
    monthly_units_to_cents(day_fee(daily, rate) * days)
}

fn time(ms: i64) -> Result<String> {
    DateTime::from_timestamp_millis(ms)
        .map(|at| at.to_rfc3339())
        .ok_or_else(|| AppError::Internal("invalid daily quota timestamp".into()))
}

fn conflict(code: &'static str, message: &str, details: Value) -> AppError {
    AppError::coded_conflict(code, message, details)
}

fn invalid(code: &'static str, message: &str, details: Value) -> AppError {
    AppError::Coded {
        status: StatusCode::BAD_REQUEST,
        code,
        message: message.into(),
        details,
    }
}

fn missing(what: &str) -> AppError {
    AppError::NotFound(format!("{what} not found"))
}

fn id(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

/// Who changed what, and when. The table refuses updates and deletes.
fn event(
    c: &Connection,
    subject: &str,
    actor: &str,
    kind: &str,
    detail: Value,
    ts: i64,
) -> Result<()> {
    c.execute(
        "INSERT INTO share_daily_events(subject,actor,kind,detail_json,created_ms) VALUES(?1,?2,?3,?4,?5)",
        params![subject, actor, kind, detail.to_string(), ts],
    )?;
    Ok(())
}

const ROUTER: &str = "router";

/// Rows of one query, read completely before the caller writes.
fn rows<T>(
    c: &Connection,
    sql: &str,
    args: impl crate::db::Params,
    map: impl FnMut(&Row<'_>) -> crate::db::Result<T>,
) -> Result<Vec<T>> {
    Ok(c.prepare(sql)?
        .query_map(args, map)?
        .collect::<crate::db::Result<Vec<_>>>()?)
}

fn exists(c: &Connection, sql: &str, args: impl crate::db::Params) -> Result<bool> {
    Ok(c.query_row(sql, args, |r| r.get(0))?)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Policy {
    pub version: i64,
    pub sales_enabled: bool,
    pub min_daily_usd: i64,
    pub max_buyers: i64,
    pub max_parallel: i64,
    pub outage_minutes: i64,
    pub outage_failures: i64,
    pub trial_usd_micros: i64,
    pub trial_hours: i64,
}

pub(crate) fn policy(c: &Connection) -> Result<Policy> {
    Ok(c.cached_row(
        "SELECT version,sales_enabled,min_daily_usd,max_buyers,max_parallel,outage_minutes,outage_failures,
         trial_usd_micros,trial_hours FROM share_daily_policy WHERE id=1",
        [],
        |r| {
            Ok(Policy {
                version: r.get(0)?,
                sales_enabled: r.get(1)?,
                min_daily_usd: r.get(2)?,
                max_buyers: r.get(3)?,
                max_parallel: r.get(4)?,
                outage_minutes: r.get(5)?,
                outage_failures: r.get(6)?,
                trial_usd_micros: r.get(7)?,
                trial_hours: r.get(8)?,
            })
        },
    )?)
}

/// Only new rentals and groups. Sellers can still list and deliver paid orders.
fn require_new_rental(c: &Connection) -> Result<Policy> {
    crate::market_payments::require_new_wallet_orders_open_tx(c)?;
    require_sales(c)
}

fn require_sales(c: &Connection) -> Result<Policy> {
    let policy = policy(c)?;
    if !policy.sales_enabled {
        return Err(conflict(
            "DAILY_SALES_DISABLED",
            "Daily quota is not on sale",
            json!({}),
        ));
    }
    Ok(policy)
}

#[derive(Debug, Clone)]
struct Offer {
    id: String,
    share: String,
    installation: String,
    seller: String,
    seller_email: String,
    app: String,
    provider_type: String,
    total: i64,
    min: i64,
    rate: i64,
    trial: bool,
    status: String,
    revision: i64,
    created: i64,
    updated: i64,
    /// The Share as a whole; `total` and `min` are then nominal.
    whole: bool,
    allow_seven_days: bool,
    allow_web_search: bool,
}

const OFFER: &str = "id,share_id,installation_id,provider_user_id,provider_email,app_type,provider_type,\
    total_daily_usd,min_daily_usd,rate_milli,trial_enabled,status,revision,whole,created_ms,updated_ms,allow_seven_days AND NOT whole,allow_web_search";

fn offer_row(r: &Row<'_>) -> crate::db::Result<Offer> {
    offer_at(r, 0)
}

fn offer_at(r: &Row<'_>, offset: usize) -> crate::db::Result<Offer> {
    Ok(Offer {
        id: r.get(offset)?,
        share: r.get(offset + 1)?,
        installation: r.get(offset + 2)?,
        seller: r.get(offset + 3)?,
        seller_email: r.get(offset + 4)?,
        app: r.get(offset + 5)?,
        provider_type: r.get(offset + 6)?,
        total: r.get(offset + 7)?,
        min: r.get(offset + 8)?,
        rate: r.get(offset + 9)?,
        trial: r.get(offset + 10)?,
        status: r.get(offset + 11)?,
        revision: r.get(offset + 12)?,
        whole: r.get(offset + 13)?,
        created: r.get(offset + 14)?,
        updated: r.get(offset + 15)?,
        allow_seven_days: r.get(offset + 16)?,
        allow_web_search: r.get(offset + 17)?,
    })
}

fn offer(c: &Connection, id: &str) -> Result<Offer> {
    c.batch_row(By::Offer,
        &format!("SELECT {OFFER},id FROM share_daily_offers WHERE id IN (SELECT value FROM json_each(?1))"),
        params![id],
        offer_row,
    )
    .optional()?
    .ok_or_else(|| missing("offer"))
}

impl Offer {
    fn accepts_days(&self, days: i64) -> bool {
        days == PERIOD_DAYS || (days == WEEK_DAYS && self.allow_seven_days)
    }

    /// The least one buyer can take.
    fn least(&self, policy: &Policy) -> i64 {
        if self.whole {
            self.min
        } else {
            self.min.max(policy.min_daily_usd)
        }
    }
}

#[derive(Debug, Clone)]
struct Sub {
    id: String,
    trial: bool,
    offer: String,
    share: String,
    installation: String,
    buyer: String,
    email: String,
    seller: String,
    entitlement: String,
    status: String,
    current: i64,
    next: Option<i64>,
    locked_rate: Option<i64>,
    period_min: Option<i64>,
    seq: i64,
    first_day: Option<i64>,
    renewal_rate: Option<i64>,
    confirmed: bool,
    deadline: Option<i64>,
    declined: bool,
    trial_ends: Option<i64>,
    exit_notice: Option<i64>,
    end_reason: Option<String>,
    revision: i64,
    created: i64,
    whole: bool,
    overflow_key: Option<String>,
    overflow_outage: bool,
    overflow_account: bool,
    sold: Option<String>,
    content_state: Option<String>,
    confirmed_changes: Option<String>,
    days: i64,
    next_days: i64,
    pooled: bool,
    allow_web_search: bool,
}

const SUB: &str = "id,kind='trial',offer_id,share_id,installation_id,buyer_user_id,buyer_email,provider_user_id,\
    entitlement_id,status,current_daily_usd,next_daily_usd,locked_rate_milli,period_min_usd,period_seq,\
    period_first_day,renewal_rate_milli,renewal_confirmed,renewal_deadline_ms,seller_declined,trial_ends_ms,\
    exit_notice_ms,end_reason,revision,created_ms,whole,overflow_key_id,overflow_outage,\
    sold_json,content_state_json,confirmed_changes_json,period_days,next_period_days,\
    EXISTS(SELECT 1 FROM share_daily_pool_members m WHERE m.subscription_id=share_daily_subscriptions.id),allow_web_search,overflow_account";

fn sub_row(r: &Row<'_>) -> crate::db::Result<Sub> {
    Ok(Sub {
        id: r.get(0)?,
        trial: r.get(1)?,
        offer: r.get(2)?,
        share: r.get(3)?,
        installation: r.get(4)?,
        buyer: r.get(5)?,
        email: r.get(6)?,
        seller: r.get(7)?,
        entitlement: r.get(8)?,
        status: r.get(9)?,
        current: r.get(10)?,
        next: r.get(11)?,
        locked_rate: r.get(12)?,
        period_min: r.get(13)?,
        seq: r.get(14)?,
        first_day: r.get(15)?,
        renewal_rate: r.get(16)?,
        confirmed: r.get(17)?,
        deadline: r.get(18)?,
        declined: r.get(19)?,
        trial_ends: r.get(20)?,
        exit_notice: r.get(21)?,
        end_reason: r.get(22)?,
        revision: r.get(23)?,
        created: r.get(24)?,
        whole: r.get(25)?,
        overflow_key: r.get(26)?,
        overflow_outage: r.get(27)?,
        sold: r.get(28)?,
        content_state: r.get(29)?,
        confirmed_changes: r.get(30)?,
        days: r.get(31)?,
        next_days: r.get(32)?,
        pooled: r.get(33)?,
        allow_web_search: r.get(34)?,
        overflow_account: r.get(35)?,
    })
}

fn sub(c: &Connection, id: &str) -> Result<Sub> {
    c.batch_row(
        By::Subscription,
        &format!("SELECT {SUB},id FROM share_daily_subscriptions WHERE id IN (SELECT value FROM json_each(?1))"),
        params![id],
        sub_row,
    )
    .optional()?
    .ok_or_else(|| missing("subscription"))
}

impl Sub {
    fn in_period(&self, ts: i64) -> bool {
        self.first_day
            .is_some_and(|d| (d..d + self.days).contains(&day_of(ts)))
    }

    fn can_continue(&self, ts: i64) -> bool {
        !self.trial
            && !self.whole
            && self.status == "active"
            && self.current > 0
            && self.in_period(ts)
    }

    /// The first day this period no longer covers.
    fn period_end(&self) -> Option<i64> {
        self.first_day.map(|day| day + self.days)
    }
    /// What the buyer has asked for after this period. 0 cancels.
    fn next(&self) -> i64 {
        self.next.unwrap_or(self.current)
    }

    fn allows_week(&self, o: &Offer) -> bool {
        o.allow_seven_days && !self.trial && !self.pooled
    }

    // Keep the requested term until the buyer accepts the new total. If the
    // seller restores weekly sales first, the original instruction still holds.
    fn renewal_days(&self, o: &Offer) -> i64 {
        if self.allows_week(o) {
            self.next_days
        } else {
            PERIOD_DAYS
        }
    }

    fn renewal_amount(&self, o: &Offer) -> i64 {
        day_fee(self.next(), self.renewal_rate.unwrap_or(o.rate)) * self.renewal_days(o)
    }

    fn needs_confirmation(&self, o: &Offer) -> bool {
        self.renewal_days(o) != self.next_days
            || (!self.confirmed
                && self.renewal_rate.unwrap_or(o.rate) > self.locked_rate.unwrap_or(o.rate))
    }

    fn next_min(&self) -> i64 {
        self.period_min.unwrap_or(self.current).min(self.current)
    }

    fn accepts_next(&self, daily: i64) -> bool {
        daily == 0 || (daily % STEP_USD == 0 && (self.next_min()..=self.current).contains(&daily))
    }
}

#[derive(Debug, Clone)]
struct Lot {
    id: String,
    sub: String,
    seller: String,
    seq: i64,
    expand: bool,
    daily: i64,
    rate: i64,
    first_day: i64,
    days: i64,
    amount: i64,
    commission_bps: i64,
    hold: Option<String>,
    status: String,
    deadline: Option<i64>,
    applied: Option<i64>,
}

const LOT: &str = "id,subscription_id,provider_user_id,period_seq,kind='expand',daily_usd,rate_milli,\
    first_day,days,amount_units,commission_bps,hold_id,status,deadline_ms,applied_ms";

fn lot_row(r: &Row<'_>) -> crate::db::Result<Lot> {
    Ok(Lot {
        id: r.get(0)?,
        sub: r.get(1)?,
        seller: r.get(2)?,
        seq: r.get(3)?,
        expand: r.get(4)?,
        daily: r.get(5)?,
        rate: r.get(6)?,
        first_day: r.get(7)?,
        days: r.get(8)?,
        amount: r.get(9)?,
        commission_bps: r.get(10)?,
        hold: r.get(11)?,
        status: r.get(12)?,
        deadline: r.get(13)?,
        applied: r.get(14)?,
    })
}

fn lot(c: &Connection, id: &str) -> Result<Lot> {
    c.query_row(
        &format!("SELECT {LOT} FROM share_daily_lots WHERE id=?1"),
        params![id],
        lot_row,
    )
    .optional()?
    .ok_or_else(|| missing("daily quota lot"))
}

const OPEN_LOT: &str = "status IN ('scheduled','pending')";

/// The one purchase, renewal or expansion a subscription may have in flight.
fn open_lot(c: &Connection, sub: &str) -> Result<Option<Lot>> {
    Ok(c.batch_row(By::Subscription,
        &format!("SELECT {LOT},subscription_id FROM share_daily_lots WHERE subscription_id IN (SELECT value FROM json_each(?1)) AND {OPEN_LOT}"),
        params![sub],
        lot_row,
    )
    .optional()?)
}

impl Lot {
    fn fee(&self) -> i64 {
        day_fee(self.daily, self.rate)
    }
}

/// What each buyer holds or is about to hold, in the order they came.
fn sold_parts(c: &Connection, share: &str) -> Result<Vec<i64>> {
    Ok(c.batch_rows(crate::db::By::Share,
        "SELECT CASE WHEN s.status='renewing' THEN max(COALESCE(s.next_daily_usd,s.current_daily_usd),0)
                ELSE s.current_daily_usd END
              + CASE WHEN s.status IN ('pending','active') THEN COALESCE((SELECT SUM(l.daily_usd) FROM share_daily_lots l
                  WHERE l.subscription_id=s.id AND l.status IN ('scheduled','pending')),0) ELSE 0 END,s.share_id
         FROM share_daily_subscriptions s
         WHERE s.share_id IN (SELECT value FROM json_each(?1)) AND s.kind='paid' AND s.status!='ended' ORDER BY s.created_ms,s.id",
        params![share],
        |r| r.get(0),
    )?)
}

/// Dollars a day already promised to someone: what running subscriptions hold
/// and what is being bought right now. A cancelled period still counts until
/// the Client has confirmed that the access is gone.
fn sold(c: &Connection, share: &str) -> Result<i64> {
    Ok(sold_parts(c, share)?.iter().sum())
}

fn buyers(c: &Connection, share: &str) -> Result<i64> {
    Ok(c.query_row(
        "SELECT COUNT(*) FROM share_daily_subscriptions WHERE share_id=?1 AND kind='paid' AND status!='ended'",
        params![share],
        |r| r.get(0),
    )?)
}

fn safe_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains('@') && !name.contains(char::is_control)
}

pub(crate) fn notice_label(name: Option<String>) -> String {
    name.filter(|s| safe_name(s))
        .unwrap_or_else(|| "Share".into())
}

/// Only this subscription's closing event can replace a deleted Share.
pub(crate) fn subscription_name(
    c: &Connection,
    subscription: &str,
    current: Option<String>,
) -> Result<Option<String>> {
    let name = match current {
        Some(name) => Some(name),
        None => c.batch_scalar(
            By::Subscription,
            "SELECT (SELECT CASE WHEN json_type(detail_json,'$.share')='text'
                     THEN detail_json->>'share' END FROM share_daily_events
                     WHERE subject=?1 AND kind='closing' ORDER BY seq DESC LIMIT 1)",
            params![subscription],
        )?,
    };
    Ok(name.filter(|s| safe_name(s)))
}

fn notify(
    c: &Connection,
    audience: &str,
    user: &str,
    kind: &str,
    s: &Sub,
    key: &str,
    detail: Value,
    ts: i64,
) -> Result<()> {
    let name = subscription_name(c, &s.id, views::share_name(c, &s.share)?)?;
    let mut payload =
        json!({"share": notice_label(name), "subscriptionId": s.id, "role": audience});
    let include_share_id = match (audience, kind) {
        ("provider", "share_daily_sold" | "share_daily_claim" | "share_daily_ended")
        | ("buyer", "share_daily_exit_available") => true,
        ("buyer", "share_daily_ended") => !s.trial && detail["reason"] != "exit",
        _ => false,
    };
    if include_share_id {
        payload["shareId"] = json!(s.share);
    }
    if let (Some(to), Some(from)) = (payload.as_object_mut(), detail.as_object()) {
        to.extend(from.clone());
    }
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        audience,
        user,
        kind,
        "share_daily",
        &s.id,
        // The same event reaches both sides, and the key is unique per notice.
        &if audience == "provider" {
            format!("share_daily:{}:{kind}:{key}:provider", s.id)
        } else {
            format!("share_daily:{}:{kind}:{key}", s.id)
        },
        payload,
        &time(ts)?,
    )
}

/// A quoted sum always travels as a decimal string: it can exceed what a
/// browser number holds exactly.
fn units(value: i64) -> String {
    value.to_string()
}

/// True while this Share sells, or still owes, daily quota, or its account is
/// rented out as a whole. Seats stay out until the last buyer is gone.
pub(crate) fn occupies_share_tx(c: &Connection, share: &str) -> Result<bool> {
    Ok(whole::occupies(c, share)? || sells(c, share)?)
}

fn sells(c: &Connection, share: &str) -> Result<bool> {
    exists(
        c,
        "SELECT EXISTS(SELECT 1 FROM share_daily_offers WHERE share_id=?1 AND status!='closed')
             OR EXISTS(SELECT 1 FROM share_daily_subscriptions WHERE share_id=?1 AND status!='ended')",
        params![share],
    )
}

/// Daily quota replaces seats: while it is on sale nobody lists new seats.
/// Rentals that already run keep their own rules to the end.
pub(crate) fn ensure_seats_open_tx(c: &Connection) -> Result<()> {
    if policy(c)?.sales_enabled {
        return Err(conflict(
            "SHARE_SEATS_RETIRED",
            "Shares are now sold as daily quota; new seats cannot be listed",
            json!({}),
        ));
    }
    Ok(())
}

pub(crate) fn occupied_error() -> AppError {
    conflict(
        "SHARE_SELLS_DAILY_QUOTA",
        "This Share is sold as daily quota; close that listing and let its subscriptions end first",
        json!({}),
    )
}

/// Reconciliation: does the ledger still hold exactly what this lot owes?
pub(crate) fn lot_mismatched_tx(c: &Connection, lot: &str) -> Result<bool> {
    exists(
        c,
        &format!(
            "SELECT EXISTS(SELECT 1 FROM ({}) WHERE id=?1)
             OR NOT EXISTS(SELECT 1 FROM share_daily_lots WHERE id=?1
                UNION ALL SELECT 1 FROM share_daily_pool_members WHERE id=?1)",
            covers::MISMATCHES
        ),
        params![lot],
    )
}

fn require_sound(c: &Connection, lot: &str, ts: i64) -> Result<()> {
    if lot_mismatched_tx(c, lot)? {
        tracing::error!(lot, "daily quota lot does not match the ledger");
        return Err(conflict(
            crate::market_reconcile::FINANCE_HOLD_CODE,
            "This subscription is being reconciled",
            json!({"lotId": lot, "at": ts}),
        ));
    }
    Ok(())
}
