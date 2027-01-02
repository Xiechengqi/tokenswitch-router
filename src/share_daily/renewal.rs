//! The life of a subscription after its first payment: the renewal price, the
//! end of a period, waiting for money or for a broken Share, and the end.
use super::*;
use crate::market_wallet;
use control::Purpose;
use orders::NewLot;

/// The next price is fixed, and the buyer told, this long before the end.
pub(super) const LOCK_MS: i64 = 72 * HOUR_MS;
const FUND_MS: i64 = 24 * HOUR_MS;
const OUTAGE_MS: i64 = 48 * HOUR_MS;
/// Between two attempts to get a paused subscription running again.
const RETRY_MS: i64 = 5 * MINUTE_MS;

#[allow(clippy::too_many_arguments)]
pub(super) fn start_period(
    c: &Connection,
    s: &Sub,
    seq: i64,
    daily: i64,
    rate: i64,
    first: i64,
    ts: i64,
) -> Result<()> {
    let min = offer(c, &s.offer)?.min.min(daily);
    let carried = s.status != "pending" && content_notices::current(c, s, ts)?.pending();
    let sold = if carried || s.status == "pending" {
        s.sold.clone()
    } else {
        content_notices::snapshot_json(c, &s.share)?
    };
    c.execute(
        "UPDATE share_daily_subscriptions SET status='active',current_daily_usd=?2,next_daily_usd=NULL,
         locked_rate_milli=?3,period_min_usd=?4,period_seq=?5,period_first_day=?6,period_days=next_period_days,renewal_rate_milli=NULL,
         sold_json=?8,content_state_json=CASE WHEN ?9 THEN content_state_json END,confirmed_changes_json=NULL,
         renewal_confirmed=0,renewal_deadline_ms=NULL,exit_notice_ms=NULL,revision=revision+1,updated_ms=?7 WHERE id=?1",
        params![s.id, daily, rate, min, seq, first, ts, sold, carried],
    )?;
    Ok(())
}

/// No more periods. Money of days already sold keeps settling on its own.
pub(super) fn close(c: &Connection, s: &Sub, reason: &str, ts: i64) -> Result<()> {
    if matches!(s.status.as_str(), "closing" | "ended") {
        return Ok(());
    }
    if let Some(key) = &s.overflow_key {
        crate::token_market::overflow::revoke_tx(c, &s.buyer, key, ts)?;
    }
    c.execute(
        "UPDATE share_daily_subscriptions SET status='closing',end_reason=?2,renewal_deadline_ms=NULL,
         revision=revision+1,updated_ms=?3 WHERE id=?1",
        params![s.id, reason, ts],
    )?;
    let mut closing_detail = json!({"reason": reason});
    if let Some(name) = views::share_name(c, &s.share)?.filter(|s| safe_name(s)) {
        closing_detail["share"] = json!(name);
    }
    event(c, &s.id, ROUTER, "closing", closing_detail, ts)?;
    let closing = sub(c, &s.id)?;
    control::revoke(c, &closing, ts)?;
    if s.trial {
        if reason == "purchased" || (s.status == "pending" && reason != "trial_failed") {
            return Ok(());
        }
        let policy = policy(c)?;
        let o = offer(c, &s.offer)?;
        let mut detail = json!({
            "trial": true, "reason": reason, "shareId": s.share,
            "trialUsdMicros": policy.trial_usd_micros,
        });
        if policy.sales_enabled && o.status == "active" {
            let daily = o.least(&policy);
            detail["offerId"] = json!(o.id);
            detail["canRetry"] = json!(reason == "trial_failed" && o.trial);
            detail["minDailyUsd"] = json!(daily);
            detail["startingPriceCents"] = json!(monthly_price_cents(daily, o.rate));
        }
        return notify(
            c,
            "buyer",
            &s.buyer,
            "share_daily_ended",
            s,
            "end",
            detail,
            ts,
        );
    }
    if s.status == "pending" {
        return Ok(());
    }
    // refund_notices covers days settled at or after their UTC end.
    let refund: i64 = c.query_row(
        "SELECT COALESCE(SUM(refund_units),0) FROM share_daily_settlements
         WHERE subscription_id=?1 AND settled_ms=?2 AND settled_ms<(day+1)*?3",
        params![s.id, ts, DAY_MS],
        |r| r.get(0),
    )?;
    let mut detail = json!({"reason": reason});
    if refund > 0 {
        detail["refundUnits"] = json!(units(refund));
    }
    notify(
        c,
        "buyer",
        &s.buyer,
        "share_daily_ended",
        s,
        "end",
        detail.clone(),
        ts,
    )?;
    if reason == "exit" {
        let raw = c
            .query_row(&settle::exit_sql("?1"), params![s.id], |r| r.get(0))
            .optional()?;
        settle::attach_exit(&mut detail, raw);
    }
    notify(
        c,
        "provider",
        &s.seller,
        "share_daily_ended",
        s,
        "end",
        detail,
        ts,
    )
}

pub(super) fn end_ms(s: &Sub) -> i64 {
    s.period_end().unwrap_or(0) * DAY_MS
}

pub(super) fn waiting_reason_sql(subject: &'static str) -> String {
    format!(
        "SELECT json_extract(detail_json,'$.reason') FROM share_daily_events
         WHERE subject={subject} AND kind='renewal_waiting' ORDER BY seq DESC LIMIT 1"
    )
}

pub(super) fn waiting_reason(c: &Connection, s: &Sub) -> Result<Option<String>> {
    if s.status != "renewing" {
        return Ok(None);
    }
    Ok(c.batch_scalar(
        By::Subscription,
        &format!("SELECT ({})", waiting_reason_sql("?1")),
        params![s.id],
    )?)
}

/// Fixes the price of the next period and tells the buyer what it will cost.
pub(super) fn lock_price(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let s = sub(c, id)?;
    if s.status != "active" || s.trial || ts < end_ms(&s) - LOCK_MS {
        return Ok(());
    }
    let o = offer(c, &s.offer)?;
    if s.next() == 0 || s.declined || o.status == "closed" {
        return Ok(());
    }
    let state = content_notices::current(c, &s, ts)?;
    if s.renewal_rate.is_some() {
        // Weekly sales can stop after the price was locked. Keep that rate.
        if s.next_days != s.renewal_days(&o) {
            remind(c, &s, &o, &state, ts)?;
        }
        return Ok(());
    }
    let confirm = state.needs_consent(&s) || s.needs_confirmation(&o);
    c.execute(
        "UPDATE share_daily_subscriptions SET renewal_rate_milli=?2,revision=revision+1,updated_ms=?3 WHERE id=?1",
        params![s.id, o.rate, ts],
    )?;
    event(
        c,
        &s.id,
        ROUTER,
        "renewal_priced",
        json!({"rateMilli": o.rate, "dailyUsd": s.next(), "days":s.renewal_days(&o), "confirm": confirm}),
        ts,
    )?;
    remind(c, &sub(c, id)?, &o, &state, ts)
}

pub(super) fn remind(
    c: &Connection,
    s: &Sub,
    o: &Offer,
    state: &content::State,
    ts: i64,
) -> Result<()> {
    let at = end_ms(s);
    let id = &s.id;
    let changes = state.changes(true);
    // Wait for the seller's grace period before mentioning a change to the buyer.
    if at <= ts || state.pending() {
        return Ok(());
    }
    let plan = renewal_plan::plan(c, &s.buyer, ts, at, Some(id))?;
    let Some(due) = plan.get(id) else {
        return Ok(());
    };
    let higher = s
        .renewal_rate
        .is_some_and(|rate| rate > s.locked_rate.unwrap_or(rate))
        && !s.confirmed;
    let days = s.renewal_days(o);
    let changed = days != s.next_days;
    let confirm = changed || higher || state.needs_consent(s);
    let mut detail = json!({"amountUnits": units(due.amount), "dailyUsd": (!s.whole).then(|| s.next()), "confirm": confirm,
        "days":days, "termChanged":changed, "changes":changes, "higher":higher, "atMs": at, "observedMs":ts, "periodSeq": s.seq,
        "shortfallUnits": units(due.shortfall())});
    let fit = fit::review(c, s, o, &policy(c)?, ts)?.fit;
    if !fit.is_null() {
        detail["fit"] = fit;
    }
    notify(
        c,
        "buyer",
        &s.buyer,
        "share_daily_renewal",
        s,
        &format!("{}:{days}:{changed}", s.seq),
        detail,
        ts,
    )
}

/// Why there will be no next period, if so.
pub(super) fn refusal(c: &Connection, s: &Sub, o: &Offer, ts: i64) -> Result<Option<&'static str>> {
    if let Some(reason) = stopped(s, o) {
        return Ok(Some(reason));
    }
    Ok(consent_refusal(s, o, &content_notices::current(c, s, ts)?))
}

pub(super) fn needs_confirmation(s: &Sub, o: &Offer, state: &content::State) -> bool {
    !state.pending() && s.renewal_rate.is_some() && consent_refusal(s, o, state).is_some()
}

pub(super) fn stopped(s: &Sub, o: &Offer) -> Option<&'static str> {
    if s.next() == 0 {
        Some("cancelled")
    } else if s.declined {
        Some("seller_declined")
    } else if o.status == "closed" {
        Some("offer_closed")
    } else {
        None
    }
}

pub(super) fn consent_refusal(s: &Sub, o: &Offer, state: &content::State) -> Option<&'static str> {
    if state.needs_consent(s) {
        Some("content_not_confirmed")
    } else if s.needs_confirmation(o) {
        Some("price_not_confirmed")
    } else {
        None
    }
}

/// The period is over: take the next one, wait, or end.
pub(super) fn turn(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let s = sub(c, id)?;
    if s.status != "active" || s.trial || ts < end_ms(&s) {
        return Ok(());
    }
    // An expansion in flight is settled first; it takes minutes at most.
    if open_lot(c, &s.id)?.is_some() {
        return Ok(());
    }
    let o = offer(c, &s.offer)?;
    if let Some(reason) = refusal(c, &s, &o, ts)? {
        return close(c, &s, reason, ts);
    }
    let rate = s.renewal_rate.unwrap_or(o.rate);
    let amount = s.renewal_amount(&o);
    if let Some(reason) = waiting_for(c, &s, amount, ts)? {
        return pause(c, &s, reason, amount, ts);
    }
    renew(c, &s, rate, amount, ts)
}

fn waiting_for(c: &Connection, s: &Sub, amount: i64, ts: i64) -> Result<Option<&'static str>> {
    Ok(if outage::open(c, &s.share)? {
        Some("unavailable")
    } else if orders::funding(c, &s.buyer, amount, ts)?.shortfall_units > 0 {
        Some("balance")
    } else {
        None
    })
}

/// A resumed renewal also takes the current terms before requesting access.
/// A buyer who has search keeps it while the seller still offers it, so an
/// account that cannot search for a moment does not cost a whole period.
pub(super) fn reset_search(c: &Connection, s: &Sub) -> Result<bool> {
    let o = offer(c, &s.offer)?;
    let included = o.allow_web_search && (s.allow_web_search || search::included(c, &o)?);
    if included == s.allow_web_search {
        return Ok(false);
    }
    c.execute(
        "UPDATE share_daily_subscriptions SET allow_web_search=?2 WHERE id=?1",
        params![s.id, included],
    )?;
    Ok(true)
}

/// Access is already there, so the money can be taken at once.
fn renew(c: &Connection, s: &Sub, rate: i64, amount: i64, ts: i64) -> Result<()> {
    let at = time(ts)?;
    let terms = crate::market_commission::terms_at_tx(c, &at)?;
    let (lot_id, seq, daily, first) = (id("sdl"), s.seq + 1, s.next(), day_of(ts));
    let journal = market_wallet::debit_available_tx(
        c,
        &s.buyer,
        amount,
        "unfulfilled",
        &lot_id,
        "share_daily",
        &lot_id,
        "debit",
        &at,
    )?;
    c.execute(
        "INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,period_seq,kind,daily_usd,
         rate_milli,first_day,days,amount_units,commission_bps,commission_version,request_key,debit_journal_id,status,
         applied_ms,created_ms,updated_ms)
         VALUES(?1,?2,?3,?4,?5,'base',?6,?7,?8,?9,?10,?11,?12,?13,?14,'active',?15,?15,?15)",
        params![
            lot_id,
            s.id,
            s.buyer,
            s.seller,
            seq,
            daily,
            rate,
            first,
            s.next_days,
            amount,
            terms.rate_bps,
            terms.policy_version,
            format!("router:renew:{}:{seq}", s.id),
            journal.id,
            // The service never stopped, so the first day counts in full.
            first * DAY_MS
        ],
    )?;
    start_period(c, s, seq, daily, rate, first, ts)?;
    if reset_search(c, s)? || daily != s.current {
        control::queue(c, &sub(c, &s.id)?, Purpose::Resize, daily, None, ts)?;
    }
    event(
        c,
        &s.id,
        ROUTER,
        "renewed",
        json!({"lotId": lot_id, "days":s.next_days, "dailyUsd": daily, "rateMilli": rate, "amountUnits": units(amount)}),
        ts,
    )?;
    let detail = json!({"renewed": true, "days":s.next_days, "dailyUsd": (!s.whole).then_some(daily), "amountUnits": units(amount)});
    notify(
        c,
        "buyer",
        &s.buyer,
        "share_daily_started",
        s,
        &lot_id,
        detail.clone(),
        ts,
    )?;
    notify(
        c,
        "provider",
        &s.seller,
        "share_daily_sold",
        s,
        &lot_id,
        detail,
        ts,
    )
}

/// Unpaid time is not served. The quota stays reserved until the deadline.
fn pause(c: &Connection, s: &Sub, reason: &str, amount: i64, ts: i64) -> Result<()> {
    let grace = if reason == "unavailable" {
        OUTAGE_MS
    } else {
        FUND_MS
    };
    let deadline = s.deadline.unwrap_or(ts + grace);
    c.execute(
        "UPDATE share_daily_subscriptions SET status='renewing',renewal_deadline_ms=?2,
         renewal_rate_milli=COALESCE(renewal_rate_milli,(SELECT rate_milli FROM share_daily_offers WHERE id=offer_id)),
         revision=revision+1,updated_ms=?3 WHERE id=?1",
        params![s.id, deadline, ts],
    )?;
    if s.status == "active" {
        control::revoke(c, &sub(c, &s.id)?, ts)?;
    }
    event(
        c,
        &s.id,
        ROUTER,
        "renewal_waiting",
        json!({"reason": reason, "deadlineMs": deadline}),
        ts,
    )?;
    let short = if reason == "balance" {
        renewal_plan::plan(c, &s.buyer, ts, ts, None)?
            .get(&s.id)
            .map_or(0, |d| d.shortfall())
    } else {
        0
    };
    notify(
        c,
        "buyer",
        &s.buyer,
        "share_daily_paused",
        s,
        &format!("{}:{reason}", s.seq),
        json!({"reason": reason, "deadlineMs": deadline, "days":s.next_days, "amountUnits": units(amount),
               "periodSeq": s.seq, "shortfallUnits": units(short)}),
        ts,
    )
}

/// One attempt to continue a paused subscription.
pub(super) fn resume(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let s = sub(c, id)?;
    if s.status != "renewing" || open_lot(c, &s.id)?.is_some() {
        return Ok(());
    }
    let o = offer(c, &s.offer)?;
    if let Some(reason) = refusal(c, &s, &o, ts)? {
        return close(c, &s, reason, ts);
    }
    let rate = s.renewal_rate.unwrap_or(o.rate);
    let amount = s.renewal_amount(&o);
    if let Some(reason) = waiting_for(c, &s, amount, ts)? {
        // Legacy finance_hold rows have no deadline. Start the full grace
        // period on this pass if the subscription still cannot renew.
        if s.deadline.is_some_and(|deadline| deadline <= ts) {
            return close(c, &s, reason, ts);
        }
        if s.deadline.is_none() || waiting_reason(c, &s)?.as_deref() != Some(reason) {
            return pause(c, &s, reason, amount, ts);
        }
        return Ok(());
    }
    if recently_failed(c, &s.id, ts)? {
        if s.deadline.is_some_and(|deadline| deadline <= ts) {
            return close(c, &s, "balance", ts);
        }
        return Ok(());
    }
    let terms = crate::market_commission::terms_at_tx(c, &time(ts)?)?;
    let tries: i64 = c.query_row(
        "SELECT COUNT(*) FROM share_daily_lots WHERE subscription_id=?1",
        params![s.id],
        |r| r.get(0),
    )?;
    let lot = orders::reserve(
        c,
        NewLot {
            sub: &s,
            seq: s.seq + 1,
            expand: false,
            daily: s.next(),
            rate,
            first_day: day_of(ts),
            days: s.next_days,
            bps: terms.rate_bps,
            version: terms.policy_version,
            key: &format!("router:resume:{}:{tries}", s.id),
            quote: None,
        },
        false,
        ts,
    )?;
    orders::begin(c, &s, &lot, ts)
}

fn recently_failed(c: &Connection, sub: &str, ts: i64) -> Result<bool> {
    exists(
        c,
        "SELECT EXISTS(SELECT 1 FROM share_daily_lots WHERE subscription_id=?1 AND status='failed' AND updated_ms>?2)",
        params![sub, ts - RETRY_MS],
    )
}

/// The seller lets one buyer go at the end of the period, never earlier.
pub(super) fn decline(c: &Connection, seller: &str, id: &str, on: bool, ts: i64) -> Result<()> {
    let s = sub(c, id)?;
    if s.seller != seller || s.trial {
        return Err(missing("subscription"));
    }
    if s.status != "active" || ts >= end_ms(&s) - LOCK_MS {
        return Err(conflict(
            "DAILY_DECLINE_TOO_LATE",
            "A renewal can be declined until 72 hours before the period ends",
            json!({"deadlineMs": end_ms(&s) - LOCK_MS}),
        ));
    }
    if s.declined == on {
        return Ok(());
    }
    c.execute(
        "UPDATE share_daily_subscriptions SET seller_declined=?2,revision=revision+1,updated_ms=?3 WHERE id=?1",
        params![s.id, on, ts],
    )?;
    event(
        c,
        &s.id,
        seller,
        "renewal_declined",
        json!({"declined": on}),
        ts,
    )?;
    notify(
        c,
        "buyer",
        &s.buyer,
        "share_daily_declined",
        &s,
        &format!("{}:{ts}", s.seq),
        json!({"declined": on, "atMs": end_ms(&s)}),
        ts,
    )
}

/// Trials end by the clock or by their dollar, and trials the Client never
/// confirmed are given back.
pub(super) fn trial(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let s = sub(c, id)?;
    if !s.trial {
        return Ok(());
    }
    match s.status.as_str() {
        "pending" if ts - s.created >= 10 * MINUTE_MS => {
            orders::trial_failed(c, &s, "client_silent", ts)
        }
        "active" if s.trial_ends.is_some_and(|end| end <= ts) => close(c, &s, "trial_over", ts),
        "active" if usage::spent_trial(c, &s)? => close(c, &s, "trial_spent", ts),
        _ => Ok(()),
    }
}

/// Another machine took over this Client's address; its Shares are gone.
pub(crate) fn retire_installation_tx(
    c: &Connection,
    installation: &str,
    reason: &str,
    ts: i64,
) -> Result<()> {
    let shares: Vec<String> = rows(
        c,
        "SELECT share_id FROM share_daily_offers WHERE installation_id=?1 AND status!='closed'
         UNION SELECT share_id FROM share_daily_subscriptions WHERE installation_id=?1 AND status!='ended'",
        params![installation],
        |r| r.get(0),
    )?;
    for share in shares {
        retire_share_tx(c, &share, reason, ts)?;
    }
    Ok(())
}

/// The Share is gone or belongs to someone else. Days the buyers paid for and
/// will not get are refunded in full.
pub(crate) fn retire_share_tx(c: &Connection, share: &str, reason: &str, ts: i64) -> Result<()> {
    if reason == "client_gone" {
        c.execute(
            "INSERT INTO share_daily_events(subject,actor,kind,detail_json,created_ms)
             SELECT id,?2,'offer_status',json_object('from',status,'to','closed','reason',?3),?4
             FROM share_daily_offers WHERE share_id=?1 AND status!='closed'",
            params![share, ROUTER, reason, ts],
        )?;
    }
    c.execute(
        "UPDATE share_daily_offers SET status='closed',revision=revision+1,updated_ms=?2 WHERE share_id=?1 AND status!='closed'",
        params![share, ts],
    )?;
    let live = rows(
        c,
        &format!(
            "SELECT {SUB} FROM share_daily_subscriptions WHERE share_id=?1 AND status!='ended'"
        ),
        params![share],
        sub_row,
    )?;
    for s in live {
        if s.trial {
            close(c, &s, reason, ts)?;
        } else {
            settle::stop(c, &s, reason, ts)?;
        }
        let s = sub(c, &s.id)?;
        if let Some(lot) = open_lot(c, &s.id)? {
            orders::fail(c, &s, &lot, reason, ts)?;
        }
        // Nobody is left to confirm a revocation, so none is waited for.
        control::abandon(c, &s, reason, ts)?;
    }
    Ok(())
}
