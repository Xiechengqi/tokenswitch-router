//! Buying: quotes, the first period, expansions, trials, and what the buyer
//! wants from the next period.
//!
//! Money is reserved when the buyer submits and taken only after the Client
//! has confirmed the access, in the same transaction as that confirmation.
use super::*;
use crate::{
    market_reconcile::{FinanceScope, ensure_finance_scopes_safe_tx},
    market_wallet,
    share_market::daily::{self, DailyShare},
};
use control::Purpose;

const QUOTE_MS: i64 = 5 * MINUTE_MS;
/// How long a Client may take to confirm before the money is released.
pub(super) const CONFIRM_MS: i64 = 10 * MINUTE_MS;
const MAX_TRIALS_ACTIVE: i64 = 2;
const MAX_TRIALS_PER_DAY: i64 = 3;

#[derive(Debug, Clone)]
pub(crate) struct Buyer {
    pub id: String,
    pub email: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Quote {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maintenance: Option<Value>,
    pub official_limits: Value,
    pub id: String,
    pub kind: &'static str,
    pub offer_id: String,
    /// The quota this quote adds. Equal to `total_daily_usd` for a purchase.
    pub daily_usd: i64,
    pub total_daily_usd: i64,
    pub rate_milli: i64,
    pub first_day: i64,
    pub days: i64,
    pub amount_units: String,
    /// None: as many as the upstream account takes.
    pub parallel_limit: Option<i64>,
    pub min_parallel: Option<i64>,
    pub expires_ms: i64,
    pub funding: Value,
    pub service: Value,
    pub web_search_price_picos: Option<String>,
    pub seller_record: record::Record,
}

fn stale() -> AppError {
    conflict(
        "DAILY_QUOTE_STALE",
        "This quote is out of date; request a new one",
        json!({}),
    )
}

fn pending_change() -> AppError {
    conflict(
        "DAILY_CHANGE_PENDING",
        "An earlier change is still being applied",
        json!({}),
    )
}

/// Everything that must hold for this buyer to take new access on this offer.
fn listed_for(c: &Connection, o: &Offer, buyer: &Buyer) -> Result<()> {
    if o.status != "active" {
        return Err(conflict(
            "DAILY_OFFER_CLOSED",
            "This offer is not on sale",
            json!({}),
        ));
    }
    if o.seller == buyer.id || o.seller_email.eq_ignore_ascii_case(&buyer.email) {
        return Err(conflict(
            "DAILY_OWN_SHARE",
            "You cannot buy your own Share",
            json!({}),
        ));
    }
    if !crate::market_access::listed_share_allowed_tx(c, &o.seller, &buyer.id, &buyer.email)? {
        return Err(AppError::coded_forbidden(
            "DAILY_NOT_FOR_THIS_BUYER",
            "The seller does not sell to this account",
            json!({"reason": "not_for_you"}),
        ));
    }
    Ok(())
}

fn admit(c: &Connection, o: &Offer, buyer: &Buyer, ts: i64) -> Result<()> {
    listed_for(c, o, buyer)?;
    let share = offers::ready(c, o, ts)?;
    admit_access(c, o, buyer, &share)
}

fn admit_access(c: &Connection, o: &Offer, buyer: &Buyer, share: &DailyShare) -> Result<()> {
    // The buyer's own trial makes way for the purchase. Any other access
    // belongs to someone else's agreement and must not be overwritten.
    if let Some(grant) = share.grants.get(&buyer.email).filter(|grant| grant.active) {
        let own = exists(
            c,
            "SELECT EXISTS(SELECT 1 FROM share_daily_subscriptions
             WHERE entitlement_id=?1 AND buyer_user_id=?2 AND kind='trial')",
            params![
                grant.entitlement_id.as_deref().unwrap_or_default(),
                buyer.id
            ],
        )?;
        if !own {
            return Err(conflict(
                "DAILY_ALREADY_HAS_ACCESS",
                "This account already has access to the Share",
                json!({}),
            ));
        }
    }
    ensure_finance_scopes_safe_tx(
        c,
        &[
            FinanceScope::User(&buyer.id),
            FinanceScope::Provider(&o.seller),
        ],
    )
}

fn live(c: &Connection, buyer: &str, share: &str, kind: &str) -> Result<Option<Sub>> {
    Ok(c.query_row(
        &format!("SELECT {SUB} FROM share_daily_subscriptions WHERE buyer_user_id=?1 AND share_id=?2 AND kind=?3 AND status!='ended'"),
        params![buyer, share, kind],
        sub_row,
    )
    .optional()?)
}

/// Amounts the offer can still sell, largest useful first: it must not leave a
/// remainder below the seller's minimum that nobody could buy.
pub(super) fn choices(min: i64, left: i64) -> Vec<i64> {
    let mut out: Vec<i64> = (min..=left)
        .step_by(STEP_USD as usize)
        .filter(|daily| left - daily == 0 || left - daily >= min)
        .collect();
    out.reverse();
    out
}

fn fits(c: &Connection, o: &Offer, policy: &Policy, daily: i64) -> Result<()> {
    fits_in(
        o.least(policy),
        o.total - sold(c, &o.share)?,
        buyers(c, &o.share)?,
        policy,
        daily,
    )
}

/// Can one more buyer take this much of what is left?
pub(super) fn fits_in(min: i64, left: i64, buyers: i64, policy: &Policy, daily: i64) -> Result<()> {
    if daily % STEP_USD != 0 || daily < min {
        return Err(invalid(
            "DAILY_QUOTA_INVALID",
            "The daily quota is below the minimum or not a multiple of $5",
            json!({"minDailyUsd": min, "stepUsd": STEP_USD}),
        ));
    }
    if daily > left {
        return Err(conflict(
            "DAILY_CAPACITY_CHANGED",
            "Not enough daily quota is left",
            json!({"availableDailyUsd": left.max(0)}),
        ));
    }
    if left != daily && left - daily < min {
        let near: Vec<_> = choices(min, left).into_iter().take(20).collect();
        return Err(conflict(
            "DAILY_REMAINDER_TOO_SMALL",
            "This amount would leave a remainder nobody can buy",
            json!({"availableDailyUsd": left, "choices": near}),
        ));
    }
    if buyers >= policy.max_buyers {
        return Err(conflict(
            "DAILY_BUYERS_FULL",
            "This Share has reached its number of buyers",
            json!({"maxBuyers": policy.max_buyers}),
        ));
    }
    Ok(())
}

fn invalid_days() -> AppError {
    invalid(
        "DAILY_PERIOD_INVALID",
        "Choose an available subscription length",
        json!({}),
    )
}

pub(super) fn quote(
    c: &Connection,
    buyer: &Buyer,
    offer_id: &str,
    daily: i64,
    days: i64,
    next_day: bool,
    ts: i64,
) -> Result<Quote> {
    let policy = require_new_rental(c)?;
    let o = offer(c, offer_id)?;
    if !o.accepts_days(days) {
        return Err(invalid_days());
    }
    admit(c, &o, buyer, ts)?;
    if let Some(s) = live(c, &buyer.id, &o.share, "paid")? {
        return Err(conflict(
            "DAILY_ALREADY_SUBSCRIBED",
            "You already subscribe to this Share; expand that subscription",
            json!({"subscriptionId": s.id}),
        ));
    }
    fits(c, &o, &policy, daily)?;
    let first = day_of(ts) + i64::from(next_day);
    save_quote(
        c, buyer, &o, None, daily, daily, o.rate, first, days, &policy, ts,
    )
}

/// Growth is charged for the days that are left, today included, at the lower
/// of the buyer's own rate and the current one.
pub(super) fn expansion_quote(
    c: &Connection,
    buyer: &Buyer,
    subscription: &str,
    to_daily: i64,
    ts: i64,
) -> Result<Quote> {
    let (policy, s, o, days) = expansion_terms(c, buyer, subscription, ts)?;
    let added = to_daily - s.current;
    let left = o.total - sold(c, &o.share)?;
    if added < STEP_USD || added % STEP_USD != 0 {
        return Err(invalid(
            "DAILY_QUOTA_INVALID",
            "The new daily quota must be higher, in steps of $5",
            json!({"currentDailyUsd": s.current, "stepUsd": STEP_USD}),
        ));
    }
    if added > left {
        return Err(conflict(
            "DAILY_CAPACITY_CHANGED",
            "Not enough daily quota is left",
            json!({"availableDailyUsd": left.max(0)}),
        ));
    }
    let rate = s.locked_rate.unwrap_or(o.rate).min(o.rate);
    save_quote(
        c,
        buyer,
        &o,
        Some(&s),
        added,
        to_daily,
        rate,
        day_of(ts),
        days,
        &policy,
        ts,
    )
}

fn expansion_terms(
    c: &Connection,
    buyer: &Buyer,
    subscription: &str,
    ts: i64,
) -> Result<(Policy, Sub, Offer, i64)> {
    let policy = require_new_rental(c)?;
    let s = owned(c, buyer, subscription)?;
    let o = offer(c, &s.offer)?;
    let days = expandable(c, &s, &o, ts)?;
    admit_expansion(c, &s, &o, ts)?;
    Ok((policy, s, o, days))
}

/// Register dependencies before the first quote check on a bell page.
pub(crate) fn prepare_advice<'a>(c: &Connection, user: &str, ids: impl Iterator<Item = &'a str>) {
    let ids: Vec<_> = ids.collect();
    c.page_keys(By::Subscription, ids.iter().copied());
    let subs: Vec<_> = ids
        .into_iter()
        .filter_map(|id| views::buyer_sub(c, user, id).ok())
        .collect();
    c.page_keys(By::Offer, subs.iter().map(|s| s.offer.as_str()));
    c.page_keys(By::Share, subs.iter().map(|s| s.share.as_str()));
    c.page_keys(By::Client, subs.iter().map(|s| s.installation.as_str()));
    c.page_keys(By::Seller, subs.iter().map(|s| s.seller.as_str()));
    c.page_keys(
        By::Key,
        subs.iter().filter_map(|s| s.overflow_key.as_deref()),
    );
}

/// The smallest expansion must pass exactly the checks of a quote, without saving one.
pub(crate) fn quota_advice(c: &Connection, user: &str, p: &mut Value, ts: i64) {
    let Some(fields) = p.as_object_mut() else {
        return;
    };
    fields.remove("overflowLimitUsd");
    fields.remove("canAdd");
    let Some(id) = p["subscriptionId"].as_str() else {
        return;
    };
    let Ok(s) = views::buyer_sub(c, user, id) else {
        return;
    };
    if s.trial || s.whole {
        return;
    }
    let buyer = Buyer {
        id: s.buyer.clone(),
        email: s.email.clone(),
    };
    let can_add = match expansion_terms(c, &buyer, id, ts) {
        Ok((_, _, o, _)) => sold(c, &o.share)
            .ok()
            .map(|sold| o.total - sold >= STEP_USD),
        Err(AppError::Coded { .. }) => Some(false),
        Err(_) => None,
    };
    if let Some(can_add) = can_add {
        p["canAdd"] = json!(can_add);
    }
    if let Ok(Some(limit)) = views::overflow_notice_limit(c, &s, ts) {
        p["overflowLimitUsd"] = json!(limit);
    }
}

fn owned(c: &Connection, buyer: &Buyer, id: &str) -> Result<Sub> {
    let s = sub(c, id)?;
    // The same answer as for an unknown id: nobody learns what others hold.
    if s.buyer != buyer.id || s.trial {
        return Err(missing("subscription"));
    }
    Ok(s)
}

/// Days an expansion bought now would cover.
fn expandable(c: &Connection, s: &Sub, o: &Offer, ts: i64) -> Result<i64> {
    let days = s.period_end().unwrap_or(0) - day_of(ts);
    if s.status != "active" || days < 1 {
        return Err(conflict(
            "DAILY_NOT_ACTIVE",
            "This subscription is not running",
            json!({"status": s.status}),
        ));
    }
    if open_lot(c, &s.id)?.is_some() {
        return Err(pending_change());
    }
    if o.status != "active" {
        return Err(conflict(
            "DAILY_OFFER_CLOSED",
            "This offer is not on sale",
            json!({}),
        ));
    }
    Ok(days)
}

fn admit_expansion(c: &Connection, s: &Sub, o: &Offer, ts: i64) -> Result<()> {
    offers::ready(c, o, ts)?;
    ensure_finance_scopes_safe_tx(
        c,
        &[
            FinanceScope::User(&s.buyer),
            FinanceScope::Provider(&s.seller),
        ],
    )
}

/// A whole Share runs as many requests as it could for its seller.
pub(super) fn concurrency(
    whole: bool,
    daily: i64,
    policy: &Policy,
    share: Option<i64>,
) -> Option<i64> {
    if whole {
        share.filter(|limit| *limit > 0)
    } else {
        Some(parallel(daily, policy.max_parallel, share))
    }
}

#[allow(clippy::too_many_arguments)]
fn save_quote(
    c: &Connection,
    buyer: &Buyer,
    o: &Offer,
    s: Option<&Sub>,
    added: i64,
    total: i64,
    rate: i64,
    first: i64,
    days: i64,
    policy: &Policy,
    ts: i64,
) -> Result<Quote> {
    let amount = day_fee(added, rate) * days;
    let terms = crate::market_commission::terms_at_tx(c, &time(ts)?)?;
    let share = crate::share_market::daily::share_tx(c, &o.share)?.ok_or_else(stale)?;
    let parallel_limit = concurrency(o.whole, total, policy, share.parallel_limit);
    let min_parallel = if o.whole {
        None
    } else {
        concurrency::minimum(
            share.parallel_limit,
            parallel_limit,
            total,
            sold(c, &o.share)? + added,
        )
    };
    let sold = content_notices::snapshot(c, &share)?;
    let mut official_limits = limits::view(&share, ts).official;
    if share.custom {
        official_limits = Value::Null;
    }
    let q = Quote {
        web_search_price_picos: if s.map_or(o.allow_web_search, |s| s.allow_web_search) {
            search::support(c, &o.share, Some(&share))?.price_picos
        } else {
            None
        },
        maintenance: maintenance::view(c, &o.installation, ts, None, None)?,
        official_limits,
        id: id("sdq"),
        kind: if s.is_some() { "expand" } else { "base" },
        offer_id: o.id.clone(),
        daily_usd: added,
        total_daily_usd: total,
        rate_milli: rate,
        first_day: first,
        days,
        amount_units: units(amount),
        parallel_limit,
        min_parallel,
        expires_ms: ts + QUOTE_MS,
        funding: json!(funding(c, &buyer.id, amount, ts)?),
        seller_record: record::one(c, &o.seller, ts)?,
        // Laid over the shop item, so an ordinary source says so.
        service: json!({"providerIdentity":share.identity(),"subscriptionLevel":share.level(),
            "fixedModel":share.capability.as_ref().and_then(views::fixed_model),
            "source":source::view(&share)}),
    };
    // Unused quotes are worthless after they expire.
    c.execute(
        "DELETE FROM share_daily_quotes WHERE buyer_user_id=?1 AND expires_ms<?2
         AND NOT EXISTS(SELECT 1 FROM share_daily_lots WHERE quote_id=share_daily_quotes.id)",
        params![buyer.id, ts],
    )?;
    c.execute(
        "INSERT INTO share_daily_quotes(id,kind,buyer_user_id,offer_id,offer_revision,subscription_id,
         subscription_revision,daily_usd,rate_milli,first_day,days,amount_units,commission_bps,commission_version,
         expires_ms,created_ms,sold_json,web_search_price_picos) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
        params![
            q.id,
            q.kind,
            buyer.id,
            o.id,
            o.revision,
            s.map(|s| s.id.as_str()),
            s.map(|s| s.revision),
            added,
            rate,
            first,
            days,
            amount,
            terms.rate_bps,
            terms.policy_version,
            q.expires_ms,
            ts,
            json!(sold).to_string(),
            q.web_search_price_picos
        ],
    )?;
    Ok(q)
}

/// Balance next to the price. Money other running contracts need today comes
/// first, exactly as for a seat.
pub(super) fn funding(
    c: &Connection,
    buyer: &str,
    amount: i64,
    ts: i64,
) -> Result<market_wallet::WalletQuoteFunding> {
    let wallet = market_wallet::wallet_snapshot_tx(c, buyer)?;
    let committed =
        crate::market_platform_contracts::prior_due_funding_units_tx(c, buyer, None, &time(ts)?)?;
    let total = amount
        .checked_add(committed)
        .ok_or_else(|| AppError::Internal("wallet funding commitments overflow".into()))?;
    Ok(market_wallet::WalletQuoteFunding {
        asset_code: wallet.asset_code,
        available_units: wallet.available_units,
        held_units: wallet.held_units,
        committed_units: committed,
        required_units: amount,
        shortfall_units: total.saturating_sub(wallet.available_units).max(0),
    })
}

pub(super) fn require_funding(c: &Connection, buyer: &str, amount: i64, ts: i64) -> Result<()> {
    let funding = funding(c, buyer, amount, ts)?;
    if funding.shortfall_units != 0 {
        return Err(conflict(
            "MARKET_WALLET_REQUIRED",
            "Insufficient platform balance",
            json!(funding),
        ));
    }
    Ok(())
}

struct SavedQuote {
    kind: String,
    offer: String,
    offer_revision: i64,
    sub: Option<String>,
    sub_revision: Option<i64>,
    daily: i64,
    rate: i64,
    first_day: i64,
    days: i64,
    bps: i64,
    version: i64,
    expires: i64,
    sold: Option<String>,
    web_search_price_picos: Option<String>,
}

fn saved_quote(c: &Connection, buyer: &str, id: &str, ts: i64) -> Result<(SavedQuote, Offer)> {
    let q = c
        .query_row(
            "SELECT kind,offer_id,offer_revision,subscription_id,subscription_revision,daily_usd,rate_milli,first_day,
             days,commission_bps,commission_version,expires_ms,sold_json,web_search_price_picos FROM share_daily_quotes q WHERE id=?1 AND buyer_user_id=?2
             AND NOT EXISTS(SELECT 1 FROM share_daily_lots WHERE quote_id=q.id)",
            params![id, buyer],
            |r| {
                Ok(SavedQuote {
                    kind: r.get(0)?,
                    offer: r.get(1)?,
                    offer_revision: r.get(2)?,
                    sub: r.get(3)?,
                    sub_revision: r.get(4)?,
                    daily: r.get(5)?,
                    rate: r.get(6)?,
                    first_day: r.get(7)?,
                    days: r.get(8)?,
                    bps: r.get(9)?,
                    version: r.get(10)?,
                    expires: r.get(11)?,
                    sold: r.get(12)?,
                    web_search_price_picos: r.get(13)?,
                })
            },
        )
        .optional()?
        .ok_or_else(stale)?;
    let o = offer(c, &q.offer)?;
    if q.expires <= ts
        || q.offer_revision != o.revision
        || (q.kind == "base"
            && (!o.accepts_days(q.days) || q.web_search_price_picos != search::offer_price(c, &o)?))
        || q.sold.is_none()
        || q.sold != content_notices::snapshot_json(c, &o.share)?
    {
        return Err(stale());
    }
    Ok((q, o))
}

pub(super) fn check_key(key: &str) -> Result<()> {
    if !(8..=100).contains(&key.len()) || key.starts_with("router:") {
        return Err(invalid(
            "DAILY_REQUEST_KEY_INVALID",
            "requestKey must be 8 to 100 characters",
            json!({}),
        ));
    }
    Ok(())
}

pub(super) fn reused_key() -> AppError {
    conflict(
        "DAILY_REQUEST_KEY_REUSED",
        "This requestKey was used for another order",
        json!({}),
    )
}

/// The order an earlier delivery of this very request created.
pub(super) fn repeated(
    c: &Connection,
    buyer: &str,
    key: &str,
    quote: &str,
) -> Result<Option<String>> {
    check_key(key)?;
    let found: Option<(String, Option<String>)> = c
        .query_row(
            "SELECT subscription_id,quote_id FROM share_daily_lots WHERE buyer_user_id=?1 AND request_key=?2",
            params![buyer, key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match found {
        Some((sub, saved)) if saved.as_deref() == Some(quote) => Ok(Some(sub)),
        Some(_) => Err(reused_key()),
        None => Ok(None),
    }
}

pub(super) struct NewLot<'a> {
    pub sub: &'a Sub,
    pub seq: i64,
    pub expand: bool,
    pub daily: i64,
    pub rate: i64,
    pub first_day: i64,
    pub days: i64,
    pub bps: i64,
    pub version: i64,
    pub key: &'a str,
    pub quote: Option<&'a str>,
}

/// A lot whose money is reserved but not yet taken.
pub(super) fn reserve(c: &Connection, n: NewLot<'_>, scheduled: bool, ts: i64) -> Result<Lot> {
    let lot_id = id("sdl");
    let amount = day_fee(n.daily, n.rate) * n.days;
    require_funding(c, &n.sub.buyer, amount, ts)?;
    let hold = market_wallet::reserve_wallet_tx(
        c,
        &n.sub.buyer,
        "share_daily",
        &lot_id,
        "service",
        amount,
        None,
        &time(ts)?,
    )?;
    insert_lot(c, &lot_id, &hold, &n, scheduled, ts)
}

fn insert_lot(
    c: &Connection,
    id: &str,
    hold: &str,
    n: &NewLot<'_>,
    scheduled: bool,
    ts: i64,
) -> Result<Lot> {
    let amount = day_fee(n.daily, n.rate) * n.days;
    c.execute(
        "INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,period_seq,kind,daily_usd,
         rate_milli,first_day,days,amount_units,commission_bps,commission_version,request_key,quote_id,hold_id,status,
         deadline_ms,created_ms,updated_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?19)",
        params![
            id,
            n.sub.id,
            n.sub.buyer,
            n.sub.seller,
            n.seq,
            if n.expand { "expand" } else { "base" },
            n.daily,
            n.rate,
            n.first_day,
            n.days,
            amount,
            n.bps,
            n.version,
            n.key,
            n.quote,
            hold,
            if scheduled { "scheduled" } else { "pending" },
            (!scheduled).then_some(ts + CONFIRM_MS),
            ts
        ],
    )?;
    lot(c, id)
}

/// Money a buyer has had reserved since joining a group.
pub(super) struct Prepaid<'a> {
    pub id: &'a str,
    pub hold: &'a str,
    pub buyer: &'a Buyer,
    pub daily: i64,
    pub bps: i64,
    pub version: i64,
}

/// The first period on that very reservation: it keeps its id, so the money
/// does not move until the Client has confirmed the access.
pub(super) fn from_pool(
    c: &Connection,
    o: &Offer,
    paid: &Prepaid<'_>,
    first: i64,
    ts: i64,
) -> Result<String> {
    let s = insert_sub(
        c,
        o,
        paid.buyer,
        false,
        PERIOD_DAYS,
        content_notices::snapshot_json(c, &o.share)?,
        ts,
    )?;
    let lot = insert_lot(
        c,
        paid.id,
        paid.hold,
        &NewLot {
            sub: &s,
            seq: 1,
            expand: false,
            daily: paid.daily,
            rate: o.rate,
            first_day: first,
            days: PERIOD_DAYS,
            bps: paid.bps,
            version: paid.version,
            key: &format!("router:pool:{}", paid.id),
            quote: None,
        },
        true,
        ts,
    )?;
    event(
        c,
        &s.id,
        &paid.buyer.id,
        "purchased",
        json!({"lotId": lot.id, "dailyUsd": lot.daily, "rateMilli": lot.rate, "firstDay": first, "days":lot.days,
            "amountUnits": units(lot.amount), "pool": true}),
        ts,
    )?;
    Ok(s.id)
}

pub(super) fn purchase(
    c: &Connection,
    buyer: &Buyer,
    quote_id: &str,
    key: &str,
    ts: i64,
) -> Result<String> {
    if let Some(found) = repeated(c, &buyer.id, key, quote_id)? {
        return Ok(found);
    }
    let policy = require_new_rental(c)?;
    let (q, o) = saved_quote(c, &buyer.id, quote_id, ts)?;
    if q.kind != "base" {
        return Err(stale());
    }
    admit(c, &o, buyer, ts)?;
    if let Some(s) = live(c, &buyer.id, &o.share, "paid")? {
        return Err(conflict(
            "DAILY_ALREADY_SUBSCRIBED",
            "You already subscribe to this Share; expand that subscription",
            json!({"subscriptionId": s.id}),
        ));
    }
    fits(c, &o, &policy, q.daily)?;
    let s = insert_sub(c, &o, buyer, false, q.days, q.sold, ts)?;
    // A quote taken just before midnight starts on the day it is used.
    let first = q.first_day.max(day_of(ts));
    let scheduled = first > day_of(ts);
    let lot = reserve(
        c,
        NewLot {
            sub: &s,
            seq: 1,
            expand: false,
            daily: q.daily,
            rate: q.rate,
            first_day: first,
            days: q.days,
            bps: q.bps,
            version: q.version,
            key,
            quote: Some(quote_id),
        },
        scheduled,
        ts,
    )?;
    event(
        c,
        &s.id,
        &buyer.id,
        "purchased",
        json!({"lotId": lot.id, "dailyUsd": lot.daily, "rateMilli": lot.rate, "firstDay": first, "days":lot.days,
            "amountUnits": units(lot.amount)}),
        ts,
    )?;
    if !scheduled {
        begin(c, &s, &lot, ts)?;
    }
    Ok(s.id)
}

fn insert_sub(
    c: &Connection,
    o: &Offer,
    buyer: &Buyer,
    trial: bool,
    days: i64,
    sold: Option<String>,
    ts: i64,
) -> Result<Sub> {
    let new = id(if trial { "sdt" } else { "sds" });
    c.execute(
        "INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,
         provider_user_id,entitlement_id,status,created_ms,updated_ms,whole,sold_json,period_days,next_period_days,allow_web_search)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'pending',?10,?10,?11,?12,?13,?13,?14)",
        params![
            new,
            if trial { "trial" } else { "paid" },
            o.id,
            o.share,
            o.installation,
            buyer.id,
            buyer.email,
            o.seller,
            Uuid::new_v4().to_string(),
            ts,
            o.whole,
            sold,
            days,
            search::included(c,o)?
        ],
    )?;
    sub(c, &new)
}

/// Asks the Client for the access a base lot pays for. The per-Share sequence
/// guarantees that a trial is gone before the paid grant arrives.
pub(super) fn begin(c: &Connection, s: &Sub, lot: &Lot, ts: i64) -> Result<()> {
    if let Some(trial) = live(c, &s.buyer, &s.share, "trial")?
        && trial.status != "closing"
    {
        renewal::close(c, &trial, "purchased", ts)?;
    }
    c.execute(
        "UPDATE share_daily_lots SET status='pending',deadline_ms=?2,updated_ms=?3 WHERE id=?1 AND status IN ('scheduled','pending')",
        params![lot.id, ts + CONFIRM_MS, ts],
    )?;
    if s.status == "renewing" {
        renewal::reset_search(c, s)?;
    }
    control::queue(
        c,
        &sub(c, &s.id)?,
        Purpose::Activate,
        lot.daily,
        Some(&lot.id),
        ts,
    )?;
    Ok(())
}

pub(super) fn expand(
    c: &Connection,
    buyer: &Buyer,
    subscription: &str,
    quote_id: &str,
    key: &str,
    next_days: Option<i64>,
    ts: i64,
) -> Result<String> {
    if let Some(found) = repeated(c, &buyer.id, key, quote_id)? {
        return Ok(found);
    }
    require_new_rental(c)?;
    let (q, o) = saved_quote(c, &buyer.id, quote_id, ts)?;
    let s = owned(c, buyer, subscription)?;
    if q.kind != "expand"
        || q.sub.as_deref() != Some(s.id.as_str())
        || q.sub_revision != Some(s.revision)
        || q.first_day != day_of(ts)
    {
        return Err(stale());
    }
    if expandable(c, &s, &o, ts)? != q.days {
        return Err(stale());
    }
    admit_expansion(c, &s, &o, ts)?;
    let left = o.total - sold(c, &o.share)?;
    if q.daily > left {
        return Err(conflict(
            "DAILY_CAPACITY_CHANGED",
            "Not enough daily quota is left",
            json!({"availableDailyUsd": left.max(0)}),
        ));
    }
    let lot = reserve(
        c,
        NewLot {
            sub: &s,
            seq: s.seq,
            expand: true,
            daily: q.daily,
            rate: q.rate,
            first_day: q.first_day,
            days: q.days,
            bps: q.bps,
            version: q.version,
            key,
            quote: Some(quote_id),
        },
        false,
        ts,
    )?;
    if next_days.is_some() {
        update_next(c, &s, &o, s.next(), next_days, ts)?;
    }
    event(
        c,
        &s.id,
        &buyer.id,
        "expansion_ordered",
        json!({"lotId": lot.id, "addedDailyUsd": lot.daily, "rateMilli": lot.rate, "days": lot.days,
            "amountUnits": units(lot.amount)}),
        ts,
    )?;
    control::queue(
        c,
        &s,
        Purpose::Expand,
        s.current + lot.daily,
        Some(&lot.id),
        ts,
    )?;
    Ok(s.id)
}

/// The Client confirmed. The day that counts is today, not the day of the
/// order: a base period moves, an expansion loses the days that have passed.
pub(super) fn activate(c: &Connection, s: &Sub, lot: &Lot, ts: i64) -> Result<()> {
    let today = day_of(ts);
    let (first, days) = if lot.expand {
        (
            today.max(lot.first_day),
            s.period_end().unwrap_or(0) - today.max(lot.first_day),
        )
    } else {
        (today.max(lot.first_day), lot.days)
    };
    let expected = if lot.expand {
        s.status == "active" && lot.seq == s.seq
    } else {
        matches!(s.status.as_str(), "pending" | "renewing")
    };
    if !expected || days < 1 {
        return fail(c, s, lot, "period_over", ts);
    }
    if s.status == "renewing"
        && let Some(reason) = renewal::refusal(c, s, &offer(c, &s.offer)?, ts)?
    {
        fail(c, s, lot, reason, ts)?;
        return renewal::close(c, s, reason, ts);
    }
    if s.status == "renewing" && (lot.days != s.next_days || lot.daily != s.next()) {
        return fail(c, s, lot, "plan_changed", ts);
    }
    let amount = lot.fee() * days;
    let hold = lot
        .hold
        .as_deref()
        .ok_or_else(|| AppError::Internal("pending daily lot has no reservation".into()))?;
    let at = time(ts)?;
    let journal = market_wallet::capture_hold_tx(
        c,
        hold,
        amount,
        "unfulfilled",
        &lot.id,
        "share_daily",
        &lot.id,
        &at,
    )?;
    market_wallet::release_hold_tx(c, hold, &at)?;
    c.execute(
        "UPDATE share_daily_lots SET status='active',first_day=?2,days=?3,amount_units=?4,debit_journal_id=?5,
         applied_ms=?6,deadline_ms=NULL,updated_ms=?6 WHERE id=?1",
        params![lot.id, first, days, amount, journal.id, ts],
    )?;
    if lot.expand {
        // Growing does not undo a cut the buyer has already planned.
        c.execute(
            "UPDATE share_daily_subscriptions SET current_daily_usd=current_daily_usd+?2,revision=revision+1,updated_ms=?3
             WHERE id=?1",
            params![s.id, lot.daily, ts],
        )?;
    } else {
        renewal::start_period(c, s, lot.seq, lot.daily, lot.rate, first, ts)?;
    }
    event(
        c,
        &s.id,
        ROUTER,
        "lot_started",
        json!({"lotId": lot.id, "firstDay": first, "days": days, "amountUnits": units(amount)}),
        ts,
    )?;
    let detail = json!({"dailyUsd": if lot.expand { s.current + lot.daily } else { lot.daily },
        "expanded": lot.expand, "renewed": s.status == "renewing", "days": days, "amountUnits": units(amount)});
    notify(
        c,
        "buyer",
        &s.buyer,
        "share_daily_started",
        s,
        &lot.id,
        detail.clone(),
        ts,
    )?;
    notify(
        c,
        "provider",
        &s.seller,
        "share_daily_sold",
        s,
        &lot.id,
        detail,
        ts,
    )
}

/// One buyer per subscription, one seller reminder per Share and scheduled day.
pub(super) fn notify_waiting(
    c: &Connection,
    s: &Sub,
    lot: &Lot,
    deadline: Option<i64>,
    reason: &str,
    ts: i64,
) -> Result<()> {
    fn told(c: &Connection, subject: &str) -> Result<bool> {
        exists(
            c,
            "SELECT EXISTS(SELECT 1 FROM share_daily_events WHERE subject=?1 AND kind='start_waiting')",
            params![subject],
        )
    }

    if !told(c, &s.id)? {
        notify(
            c,
            "buyer",
            &s.buyer,
            "share_daily_paused",
            s,
            &lot.id,
            json!({"waitingStart":true,"days":lot.days,"amountUnits":units(lot.amount),
                   "deadlineMs":deadline}),
            ts,
        )?;
        event(
            c,
            &s.id,
            ROUTER,
            "start_waiting",
            json!({"lotId":lot.id}),
            ts,
        )?;
    }
    let key = format!("start:{}:{}", s.share, lot.first_day);
    if deadline.is_some() && !told(c, &key)? {
        let payload = starts::seller_notice(c, &s.seller, &s.share, lot.first_day, reason)?;
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            "provider",
            &s.seller,
            "share_daily_order_waiting",
            "share_daily",
            &s.share,
            &key,
            payload,
            &time(ts)?,
        )?;
        // Record the decision even when the seller opted out.
        event(c, &key, ROUTER, "start_waiting", json!({}), ts)?;
    }
    Ok(())
}

/// No access, no charge. Whatever the Client may have applied is put back.
pub(super) fn fail(c: &Connection, s: &Sub, lot: &Lot, reason: &str, ts: i64) -> Result<()> {
    if let Some(hold) = &lot.hold {
        market_wallet::release_hold_tx(c, hold, &time(ts)?)?;
    }
    c.execute(
        "UPDATE share_daily_lots SET status='failed',failure=?2,deadline_ms=NULL,updated_ms=?3 WHERE id=?1",
        params![lot.id, reason, ts],
    )?;
    let reached = control::withdraw(c, s, reason, ts)?;
    if lot.expand {
        // After the period the renewal decides what the buyer gets.
        if reached && s.status == "active" {
            control::queue(c, s, Purpose::Restore, s.current, None, ts)?;
        }
    } else if s.status == "pending" {
        renewal::close(c, s, reason, ts)?;
    } else if reached {
        control::queue(c, s, Purpose::Revoke, 0, None, ts)?;
    }
    event(
        c,
        &s.id,
        ROUTER,
        "lot_failed",
        json!({"lotId": lot.id, "reason": reason, "releasedUnits": units(lot.amount)}),
        ts,
    )?;
    if reason == "start_cancelled" {
        return Ok(());
    }
    if (lot.expand || lot.seq == 1)
        && matches!(
            reason,
            "client_refused" | "client_silent" | "start_unavailable"
        )
    {
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            "provider",
            &s.seller,
            "share_daily_order_failed",
            "share_daily",
            &s.share,
            &format!("daily-order-failed:{}:{}", s.share, day_of(ts)),
            json!({"role":"provider", "shareId":s.share, "share":notice_label(views::share_name(c, &s.share)?),
                "reason":reason, "amountUnits":units(lot.amount)}),
            &time(ts)?,
        )?;
    }
    notify(
        c,
        "buyer",
        &s.buyer,
        "share_daily_failed",
        s,
        &lot.id,
        json!({"reason": reason, "amountUnits": units(lot.amount), "expanded": lot.expand,
            "kept": lot.expand && s.status == "active"}),
        ts,
    )
}

pub(super) fn trial(c: &Connection, buyer: &Buyer, offer_id: &str, ts: i64) -> Result<String> {
    let o = offer(c, offer_id)?;
    if let Some(s) = live(c, &buyer.id, &o.share, "trial")? {
        return Ok(s.id);
    }
    admit_trial(c, &o, buyer, ts)?;
    let s = insert_sub(c, &o, buyer, true, PERIOD_DAYS, None, ts)?;
    c.execute(
        "INSERT INTO market_share_trial_scopes(id,buyer_user_id,provider_user_id,share_id,ended_reason,ended_at)
         VALUES(?1,?2,?3,?4,'daily_trial',?5)",
        params![s.id, s.buyer, s.seller, s.share, time(ts)?],
    )?;
    control::queue(c, &s, Purpose::Trial, 0, None, ts)?;
    event(
        c,
        &s.id,
        &buyer.id,
        "trial_ordered",
        json!({"offerId": o.id}),
        ts,
    )?;
    Ok(s.id)
}

fn admit_trial(c: &Connection, o: &Offer, buyer: &Buyer, ts: i64) -> Result<()> {
    require_new_rental(c)?;
    if live(c, &buyer.id, &o.share, "paid")?.is_some() {
        return Err(conflict(
            "DAILY_ALREADY_SUBSCRIBED",
            "You already subscribe to this Share",
            json!({}),
        ));
    }
    admit(c, o, buyer, ts)?;
    if !o.trial {
        return Err(conflict(
            "DAILY_TRIAL_OFF",
            "This offer has no trial",
            json!({}),
        ));
    }
    if tried(c, buyer, o)? {
        return Err(conflict(
            "DAILY_TRIAL_USED",
            "You have already tried this Share",
            json!({}),
        ));
    }
    if !trial_slots(c, &o.share, ts)? {
        return Err(conflict(
            "DAILY_TRIAL_BUSY",
            "Trials on this Share are taken for now",
            json!({}),
        ));
    }
    Ok(())
}

/// The smallest order that leaves a sellable remainder, including a whole Share.
fn starting_quota(
    c: &Connection,
    buyer: &Buyer,
    o: &Offer,
    policy: &Policy,
) -> Result<Option<i64>> {
    if views::subscribed(c, &buyer.id, &o.id)? {
        return Ok(None);
    }
    let parts = sold_parts(c, &o.share)?;
    let left = o.total - parts.iter().sum::<i64>();
    let min = o.least(policy);
    let Some(&daily) = choices(min, left).last() else {
        return Ok(None);
    };
    fits_in(min, left, parts.len() as i64, policy, daily)?;
    Ok(Some(daily))
}

pub(crate) fn can_rent(c: &Connection, buyer: &Buyer, id: &str, ts: i64) -> Result<bool> {
    let policy = require_new_rental(c)?;
    let o = offer(c, id)?;
    admit(c, &o, buyer, ts)?;
    Ok(starting_quota(c, buyer, &o, &policy)?.is_some())
}

/// Keep the listing during a temporary outage. Starting a new trial, unlike
/// viewing the offer, still requires a ready Share and an unused trial slot.
pub(crate) fn trial_advice(c: &Connection, user: &str, p: &mut Value, ts: i64) {
    let Some(fields) = p.as_object_mut() else {
        return;
    };
    for key in ["offerId", "minDailyUsd", "startingPriceCents", "canRetry"] {
        fields.remove(key);
    }
    if p["rentalsPaused"] != false {
        return;
    }
    let Some(id) = p["subscriptionId"].as_str() else {
        return;
    };
    let Ok(s) = views::buyer_sub(c, user, id) else {
        return;
    };
    if !s.trial {
        return;
    }
    let (Ok(policy), Ok(o)) = (require_sales(c), offer(c, &s.offer)) else {
        return;
    };
    let buyer = Buyer {
        id: s.buyer,
        email: s.email,
    };
    if s.share != o.share || s.seller != o.seller || listed_for(c, &o, &buyer).is_err() {
        return;
    }
    let Ok(share) = daily::share_tx(c, &o.share) else {
        return;
    };
    if offers::check_listing(c, &o, share.as_ref())
        .and_then(|share| admit_access(c, &o, &buyer, share))
        .is_err()
    {
        return;
    }
    let Ok(Some(daily)) = starting_quota(c, &buyer, &o, &policy) else {
        return;
    };
    p["offerId"] = json!(o.id);
    p["minDailyUsd"] = json!(daily);
    p["startingPriceCents"] = json!(monthly_price_cents(daily, o.rate));
    if p["reason"] == "trial_failed"
        && matches!(live(c, user, &o.share, "trial"), Ok(None))
        && admit_trial(c, &o, &buyer, ts).is_ok()
    {
        p["canRetry"] = json!(true);
    }
}

/// One trial per buyer, seller and Share, seats included.
pub(super) fn tried(c: &Connection, buyer: &Buyer, o: &Offer) -> Result<bool> {
    Ok(c.batch_rows(
        By::Share,
        "SELECT provider_user_id,share_id FROM market_share_trial_scopes WHERE buyer_user_id=?2
         AND share_id IN (SELECT value FROM json_each(?1))",
        params![o.share, buyer.id],
        |r| r.get::<_, String>(0),
    )?
    .contains(&o.seller))
}

pub(super) fn trial_slots(c: &Connection, share: &str, ts: i64) -> Result<bool> {
    let (active, today): (i64, i64) = c.batch_row(By::Share,
        "SELECT COALESCE(SUM(s.status!='ended'),0),COALESCE(SUM(s.created_ms>=?2 AND COALESCE(s.end_reason,'')!='trial_failed'),0),k.value
         FROM json_each(?1) k LEFT JOIN share_daily_subscriptions s ON s.share_id=k.value AND s.kind='trial'
         GROUP BY k.value",
        params![share, day_of(ts) * DAY_MS],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(active < MAX_TRIALS_ACTIVE && today < MAX_TRIALS_PER_DAY)
}

pub(super) fn trial_started(c: &Connection, s: &Sub, ts: i64) -> Result<()> {
    let ends = ts + policy(c)?.trial_hours * HOUR_MS;
    c.execute(
        "UPDATE share_daily_subscriptions SET status='active',trial_ends_ms=?2,revision=revision+1,updated_ms=?3
         WHERE id=?1 AND status='pending'",
        params![s.id, ends, ts],
    )?;
    event(
        c,
        &s.id,
        ROUTER,
        "trial_started",
        json!({"endsMs": ends}),
        ts,
    )
}

/// A trial that never ran does not use up the buyer's one trial.
pub(super) fn trial_failed(c: &Connection, s: &Sub, reason: &str, ts: i64) -> Result<()> {
    c.execute(
        "DELETE FROM market_share_trial_scopes WHERE id=?1",
        params![s.id],
    )?;
    event(
        c,
        &s.id,
        ROUTER,
        "trial_failed",
        json!({"reason": reason}),
        ts,
    )?;
    renewal::close(c, s, "trial_failed", ts)
}

/// What the buyer wants after this period. 0 cancels; nothing changes before.
pub(super) fn set_next(
    c: &Connection,
    buyer: &Buyer,
    subscription: &str,
    daily: i64,
    days: Option<i64>,
    revision: i64,
    ts: i64,
) -> Result<()> {
    let s = owned(c, buyer, subscription)?;
    if s.revision != revision {
        return Err(changed(&s));
    }
    if !matches!(s.status.as_str(), "active" | "renewing") {
        return Err(conflict(
            "DAILY_NOT_ACTIVE",
            "This subscription is not running",
            json!({"status": s.status}),
        ));
    }
    if !s.accepts_next(daily) {
        return Err(invalid(
            "DAILY_QUOTA_INVALID",
            "The next period can keep, reduce or cancel the quota; expand to get more",
            json!({"minDailyUsd": s.next_min(), "maxDailyUsd": s.current, "stepUsd": STEP_USD}),
        ));
    }
    update_next(c, &s, &offer(c, &s.offer)?, daily, days, ts)
}

fn update_next(
    c: &Connection,
    s: &Sub,
    o: &Offer,
    daily: i64,
    days: Option<i64>,
    ts: i64,
) -> Result<()> {
    if let Some(days) = days {
        if !o.accepts_days(days) || (days == WEEK_DAYS && !s.allows_week(o)) {
            return Err(invalid_days());
        }
        // Editing quota must not silently accept a seller-imposed longer term.
        if s.next_days != s.renewal_days(o) {
            return Err(changed(s));
        }
    }
    let days = days.unwrap_or(s.next_days);
    if s.status == "renewing"
        && (days != s.next_days || daily != s.next())
        && let Some(lot) = open_lot(c, &s.id)?
    {
        fail(c, s, &lot, "plan_changed", ts)?;
    }
    c.execute(
        "UPDATE share_daily_subscriptions SET next_daily_usd=?2,next_period_days=?4,revision=revision+1,updated_ms=?3 WHERE id=?1",
        params![s.id, (daily != s.current).then_some(daily), ts, days],
    )?;
    event(
        c,
        &s.id,
        &s.buyer,
        "next_set",
        json!({"from": s.next(), "to": daily, "days":days}),
        ts,
    )?;
    if s.renewal_rate.is_some()
        && daily > 0
        && (days != s.next_days || s.next_days != s.renewal_days(o))
    {
        let updated = sub(c, &s.id)?;
        renewal::remind(
            c,
            &updated,
            o,
            &content_notices::current(c, &updated, ts)?,
            ts,
        )?;
    }
    Ok(())
}

pub(super) fn changed(s: &Sub) -> AppError {
    conflict(
        "DAILY_REVISION_CHANGED",
        "This subscription changed; reload and retry",
        json!({"revision": s.revision}),
    )
}

pub(super) fn confirm_renewal(
    c: &Connection,
    buyer: &Buyer,
    subscription: &str,
    rate: i64,
    changes: &[content::Change],
    term: Option<(i64, i64)>,
    ts: i64,
) -> Result<()> {
    let s = owned(c, buyer, subscription)?;
    // The buyer agrees to a number, not to whatever is current on arrival.
    if s.renewal_rate != Some(rate) || !matches!(s.status.as_str(), "active" | "renewing") {
        return Err(changed(&s));
    }
    let days = s.renewal_days(&offer(c, &s.offer)?);
    if term.map_or(s.days == WEEK_DAYS || s.next_days == WEEK_DAYS, |terms| {
        terms != (days, s.revision)
    }) || (s.status == "active" && ts >= renewal::end_ms(&s))
    {
        return Err(changed(&s));
    }
    let state = content_notices::current(c, &s, ts)?;
    if state.pending() || !content::same_terms(&state.changes(true), changes) {
        return Err(changed(&s));
    }
    let changes = state.changes(true);
    if s.confirmed && days == s.next_days && !state.needs_consent(&s) {
        return Ok(());
    }
    c.execute(
        "UPDATE share_daily_subscriptions SET renewal_confirmed=1,next_period_days=?4,confirmed_changes_json=?3,revision=revision+1,updated_ms=?2 WHERE id=?1",
        params![s.id, ts,json!(changes).to_string(),days],
    )?;
    event(
        c,
        &s.id,
        &buyer.id,
        "renewal_confirmed",
        json!({"rateMilli": rate,"days":days,"changes":changes}),
        ts,
    )
}

pub(super) fn owned_by(c: &Connection, buyer: &Buyer, id: &str) -> Result<Sub> {
    owned(c, buyer, id)
}
