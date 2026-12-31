//! A trial is an order, never wallet credit. The retained orders are the
//! only quota ledger. Admission, selection and insertion share the write lock.
use super::*;
use scheduler::Offer;
use spend::BalanceLevel;
use std::collections::HashMap;

pub(super) const LIMIT: i64 = billing::MINIMUM;
pub(super) const DAY_LIMIT: i64 = 10 * LIMIT;
pub(super) const BUSY: &str = "token_market_trial_busy";
const WINDOW: i64 = 7 * demand::DAY_MS;

struct Account {
    remaining: i64,
    expires: Option<i64>,
    busy: bool,
    enabled: bool,
}

pub(super) fn enabled(c: &Connection) -> Result<bool> {
    Ok(c.query_row(
        "SELECT trials_enabled FROM token_market_settings WHERE id=1",
        [],
        |r| r.get(0),
    )?)
}

fn account(c: &Connection, buyer: &str, ts: i64) -> Result<Option<Account>> {
    let enabled:Option<bool>=c.query_row(
        "SELECT trials_enabled FROM token_market_settings WHERE id=1 AND enabled=1
         AND EXISTS(SELECT 1 FROM users WHERE id=?1 AND status='active' AND email_verified_at IS NOT NULL)
         AND NOT EXISTS(SELECT 1 FROM token_market_orders WHERE buyer=?1 AND paid_units>0)",
        params![buyer],|r|r.get(0)).optional()?;
    let Some(enabled) = enabled else {
        return Ok(None);
    };
    let (first, spent, held, active, unsettled): (Option<i64>, i64, i64, i64, i64) = c.query_row(
        "SELECT min(started_ms),coalesce(sum(trial_value_units),0),
          coalesce(sum(trial_reserve_units) FILTER(WHERE settlement_seq IS NULL),0),
          count(*) FILTER(WHERE status='active'),
          count(*) FILTER(WHERE settlement_seq IS NULL)
         FROM token_market_orders WHERE buyer=?1 AND trial_value_units IS NOT NULL",
        params![buyer],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let expires = first.map(|t| t.saturating_add(WINDOW));
    let remaining = if expires.is_some_and(|end| ts >= end) {
        0
    } else {
        (LIMIT - spent).max(0)
    };
    Ok(Some(Account {
        remaining,
        expires,
        // Delivery frees an execution slot. Its reservation and the larger
        // limit on unverified orders last until settlement.
        busy: active >= 2 || unsettled >= 6 || held >= remaining,
        enabled,
    }))
}

pub(super) fn running(c: &Connection, buyer: &str, ts: i64) -> Result<bool> {
    Ok(account(c, buyer, ts)?.is_some_and(|a| a.enabled && a.expires.is_some() && a.remaining > 0))
}

// Allocate against the UTC admission day even when a retry crosses midnight.
// An in-flight order occupies at least one ordinary reservation on its seller.
pub(super) fn given(
    c: &Connection,
    seller: &str,
    ts: i64,
    replacing: Option<&str>,
) -> Result<(i64, i64)> {
    let day = ts.div_euclid(demand::DAY_MS) * demand::DAY_MS;
    Ok(c.query_row(
        "SELECT coalesce(sum(trial_value_units),0),
           coalesce(sum(reserve_units) FILTER(WHERE settlement_seq IS NULL AND id IS NOT ?4),0)
         FROM token_market_orders WHERE seller=?1 AND started_ms>=?2 AND started_ms<?3
         AND trial_value_units IS NOT NULL",
        params![seller, day, day + demand::DAY_MS, replacing],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

pub(super) fn can_give(
    c: &Connection,
    seller: &str,
    ts: i64,
    replacing: Option<&str>,
) -> Result<bool> {
    let (used, held) = given(c, seller, ts, replacing)?;
    // A reviewed seller stays in paid supply, but cannot sponsor a trial.
    Ok(used.saturating_add(held) < DAY_LIMIT
        && crate::market_reconcile::finance_hold_tx(c, seller)?.is_none())
}

pub(super) fn filter(
    c: &Connection,
    offers: &mut Vec<Offer>,
    buyer: &str,
    ts: i64,
    replacing: Option<&str>,
) -> Result<Vec<Offer>> {
    let mut sellers = HashMap::new();
    for o in offers
        .iter_mut()
        .filter(|o| o.allow_trial && o.seller != buyer)
    {
        o.search = None;
        if let std::collections::hash_map::Entry::Vacant(e) = sellers.entry(o.seller.clone()) {
            e.insert(can_give(c, &o.seller, ts, replacing)?);
        }
    }
    // Keep the other offers for a read-only capacity check if dispatch fails.
    Ok(offers
        .extract_if(.., |o| {
            !o.allow_trial || sellers.get(&o.seller) != Some(&true)
        })
        .collect())
}

pub(super) fn low(available: i64, reason: Option<&str>, search: bool) -> AppError {
    let mut details = json!({"minimumUnits":billing::MINIMUM,"neededUnits":billing::MINIMUM,"availableUnits":available,"trial":reason});
    if search {
        details["trialSearchExcluded"] = json!(true);
    }
    AppError::Coded {
        status: axum::http::StatusCode::PAYMENT_REQUIRED,
        code: "token_market_balance_low",
        message: "Token Market requires at least $0.10 in available balance".into(),
        details,
    }
}

pub(super) fn busy(zh: bool) -> AppError {
    AppError::Coded {
        status: axum::http::StatusCode::TOO_MANY_REQUESTS,
        code: BUSY,
        message: if zh {
            "前面的免费试用请求还没结束，请稍等几秒再试。"
        } else {
            "Earlier free trial requests are still running. Try again in a few seconds."
        }
        .into(),
        details: json!({"retryAfterSeconds":1}),
    }
}

pub(super) enum Supply<'a> {
    SearchDenied,
    Evaluated {
        offers: &'a mut Vec<Offer>,
        required_search: bool,
    },
}

pub(super) enum Funding {
    Wallet(i64),
    Busy(i64),
    Out(i64),
    Trial { paid_only: Vec<Offer> },
}

pub(super) fn require_finance(c: &Connection, buyer: &str) -> Result<()> {
    use crate::market_reconcile::{FinanceScope, ensure_finance_scopes_safe_tx, is_finance_hold};
    match ensure_finance_scopes_safe_tx(c, &[FinanceScope::User(buyer)]) {
        Err(e) if is_finance_hold(&e) => {
            Err(low(spend::admission_level_tx(c, buyer)?.1, None, false))
        }
        result => result,
    }
}

pub(super) fn funding(
    c: &Connection,
    buyer: &str,
    ts: i64,
    overflow: bool,
    supply: Supply<'_>,
) -> Result<Funding> {
    let (level, available) = spend::admission_level_tx(c, buyer)?;
    match level {
        BalanceLevel::Busy => return Ok(Funding::Busy(available)),
        BalanceLevel::Out if !overflow => {}
        BalanceLevel::Out => return Ok(Funding::Out(available)),
        _ => return Ok(Funding::Wallet(available)),
    }
    let Some(a) = account(c, buyer, ts)? else {
        return Ok(Funding::Out(available));
    };
    billing::require_buyer_tx(c, buyer)?;
    require_finance(c, buyer)?;
    let trial_offers = match supply {
        Supply::SearchDenied => None,
        Supply::Evaluated {
            offers,
            required_search,
        } => {
            // Zero remaining also makes held >= remaining true.
            if !required_search && a.remaining > 0 && a.busy {
                return Err(busy(false));
            }
            // Leave restart waits, retry hints and counting to normal admission.
            if offers.is_empty() {
                return Ok(Funding::Out(available));
            }
            (!required_search).then_some(offers)
        }
    };
    if a.remaining == 0 {
        return Err(low(available, Some("used"), false));
    }
    let Some(offers) = trial_offers else {
        return Err(low(available, None, true));
    };
    if a.enabled {
        let paid_only = filter(c, offers, buyer, ts, None)?;
        if !offers.is_empty() {
            return Ok(Funding::Trial { paid_only });
        }
    }
    Err(low(available, Some("none_available"), false))
}

// The historical orders table has a unique, non-null hold FK. This row is
// born released. It neither opens a wallet nor posts even one unit.
pub(super) fn placeholder(c: &Connection, buyer: &str, order: &str, at: &str) -> Result<String> {
    let hold = Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO market_wallet_holds(id,user_id,asset_code,source_kind,source_id,purpose,
        amount_units,remaining_units,status,created_at,updated_at)
        VALUES(?1,?2,'USD','token_order',?3,'trial',1,0,'released',?4,?4)",
        params![hold, buyer, order, at],
    )?;
    Ok(hold)
}

pub(super) fn summary(c: &Connection, buyer: &str, ts: i64) -> Result<Value> {
    let Some(a) = account(c, buyer, ts)? else {
        return Ok(Value::Null);
    };
    if !a.enabled && a.remaining > 0 {
        return Ok(Value::Null);
    }
    if let Err(e) = billing::require_buyer_tx(c, buyer).and_then(|_| require_finance(c, buyer)) {
        if matches!(
            e.code(),
            Some("token_market_balance_low" | "model_temporarily_unavailable")
        ) {
            return Ok(Value::Null);
        }
        return Err(e);
    }
    Ok(
        json!({"remainingUnits":a.remaining.to_string(),"expiresMs":a.expires,"used":a.remaining==0}),
    )
}

pub(super) fn stats(c: &Connection, ts: i64) -> Result<Value> {
    Ok(c.query_row("WITH recent AS (
       SELECT buyer,min(started_ms) first_ms,count(*) n FROM token_market_orders
       WHERE trial_value_units IS NOT NULL AND started_ms BETWEEN ?1 AND ?2 GROUP BY buyer)
       SELECT count(*),coalesce(sum(n),0),count(*) FILTER(WHERE EXISTS(
         SELECT 1 FROM token_market_orders o WHERE o.buyer=recent.buyer AND paid_units>0
         AND o.settled_ms>recent.first_ms AND o.settled_ms<=?2)) FROM recent",
       params![ts-WINDOW,ts],|r|Ok(json!({"buyers":r.get::<_,i64>(0)?,"orders":r.get::<_,i64>(1)?,"converted":r.get::<_,i64>(2)?})))?)
}
