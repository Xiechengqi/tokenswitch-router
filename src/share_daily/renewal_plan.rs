//! Project upcoming debits without reserving money. Only the buyer sees this plan.
use super::*;

pub(super) struct Due {
    pub sub: Sub,
    pub at: i64,
    pub amount: i64,
    pub cumulative: i64,
    committed: i64,
    pub available: i64,
}

impl Due {
    fn covered(&self) -> bool {
        self.cumulative <= self.available
    }

    pub fn shortfall(&self) -> i64 {
        self.cumulative.saturating_sub(self.available).max(0)
    }
}

pub(super) struct Plan(Vec<Due>);

impl Plan {
    pub fn get(&self, id: &str) -> Option<&Due> {
        self.0.iter().find(|d| d.sub.id == id)
    }

    /// The page's one total. Paused subscriptions take a top-up first, so the
    /// gap covers them together with everything due in the next 30 days.
    pub fn summary(&self) -> Value {
        let Some(last) = self.0.last() else {
            return Value::Null;
        };
        let active = self.0.iter().filter(|d| d.sub.status == "active");
        let paused = self.0.iter().filter(|d| d.sub.status == "renewing");
        let needed = self.0.iter().map(|d| d.amount).sum::<i64>() + last.committed;
        json!({
            "totalUnits": units(active.clone().map(|d| d.amount).sum()),
            "availableUnits": units(last.available),
            "firstShortfallMs": active.clone().find(|d| !d.covered()).map(|d| d.at),
            "pausedCount": paused.clone().count(),
            "pausedUnits": units(paused.map(|d| d.amount).sum()),
            "shortfallUnits": units((needed - last.available).max(0)),
        })
    }
}

/// Same order as Turn and Resume. A price increase can be previewed for its
/// own confirmation notice, but never consumes another subscription's funds.
pub(super) fn plan(
    c: &Connection,
    buyer: &str,
    ts: i64,
    through: i64,
    preview: Option<&str>,
) -> Result<Plan> {
    let subs = rows(
        c,
        &format!(
            "SELECT {SUB} FROM share_daily_subscriptions WHERE buyer_user_id=?1 AND kind='paid'
         AND status IN ('active','renewing') AND period_first_day<=?2
         ORDER BY period_first_day,id"
        ),
        params![buyer, day_of(through) - PERIOD_DAYS],
        sub_row,
    )?;
    let mut items = Vec::new();
    let (mut upcoming, mut waiting) = (0_i64, 0_i64);
    let mut funds = None;
    for s in subs {
        let at = renewal::end_ms(&s);
        if s.status == "active" && at <= ts {
            continue;
        }
        let o = offer(c, &s.offer)?;
        let confirm = match renewal::refusal(&s, &o) {
            Some("price_not_confirmed") if preview == Some(&s.id) => true,
            Some(_) => continue,
            None => false,
        };
        // Paused orders are outside the 30-day forecast. Count earlier unpaid
        // retries for their top-up links, never a lot already held in escrow.
        let subtotal = if s.status == "renewing" {
            if renewal::waiting_reason(c, &s)?.as_deref() != Some("balance")
                || open_lot(c, &s.id)?.is_some()
            {
                continue;
            }
            &mut waiting
        } else {
            &mut upcoming
        };
        let amount = day_fee(s.next(), s.renewal_rate.unwrap_or(o.rate)) * PERIOD_DAYS;
        let due = at.max(ts);
        if funds.as_ref().is_none_or(|(time, _)| *time != due) {
            funds = Some((due, orders::funding(c, buyer, 0, due)?));
        }
        let (_, wallet) = funds.as_ref().unwrap();
        let total = subtotal
            .checked_add(amount)
            .ok_or_else(|| AppError::Internal("renewal total overflow".into()))?;
        if !confirm {
            *subtotal = total;
        }
        let cumulative = total
            .checked_add(wallet.committed_units)
            .ok_or_else(|| AppError::Internal("renewal commitments overflow".into()))?;
        items.push(Due {
            sub: s,
            at,
            amount,
            cumulative,
            committed: wallet.committed_units,
            available: wallet.available_units,
        });
    }
    Ok(Plan(items))
}

const SHORT: &str = "share_daily_renewal_short";

/// Every period ends at UTC midnight. Exactly one indexed start day falls
/// in (now, now + 24h]. A batch key contains each |subscription:period|.
pub(super) fn short_buyers(c: &Connection, ts: i64) -> Result<Vec<String>> {
    use crate::market_reconcile::{ensure_finance_scopes_safe_tx, is_finance_hold};
    if let Err(error) = ensure_finance_scopes_safe_tx(c, &[]) {
        return if is_finance_hold(&error) {
            Ok(Vec::new())
        } else {
            Err(error)
        };
    }
    rows(
        c,
        "SELECT DISTINCT s.buyer_user_id FROM share_daily_subscriptions s
         JOIN share_daily_offers o ON o.id=s.offer_id
         WHERE s.status='active' AND s.period_first_day=?1 AND s.kind='paid'
           AND COALESCE(s.next_daily_usd,s.current_daily_usd)>0 AND s.seller_declined=0
           AND o.status!='closed' AND s.renewal_rate_milli IS NOT NULL
           AND (s.renewal_confirmed=1 OR s.renewal_rate_milli<=s.locked_rate_milli)
           AND NOT EXISTS (SELECT 1 FROM market_notification_outbox m
               WHERE m.recipient_user_id=s.buyer_user_id AND m.event_kind=?2
                 AND instr(m.dedupe_key,'|'||s.id||':'||s.period_seq||'|')>0)",
        params![day_of(ts) + 1 - PERIOD_DAYS, SHORT],
        |r| r.get(0),
    )
}

pub(super) fn remind(c: &Connection, buyer: &str, ts: i64) -> Result<()> {
    let plan = plan(c, buyer, ts, ts + DAY_MS, None)?;
    let mut key = String::from("|");
    let mut batch = Vec::new();
    for d in &plan.0 {
        let s = &d.sub;
        if s.status != "active" || s.renewal_rate.is_none() || d.covered() {
            continue;
        }
        let part = format!("{}:{}|", s.id, s.seq);
        if renewal::finance_held(c, s)?
            || exists(
                c,
                "SELECT EXISTS(SELECT 1 FROM market_notification_outbox
             WHERE recipient_user_id=?1 AND event_kind=?2 AND instr(dedupe_key,?3)>0)",
                params![buyer, SHORT, format!("|{part}")],
            )?
        {
            continue;
        }
        key.push_str(&part);
        batch.push(d);
    }
    let Some(first) = batch.first() else {
        return Ok(());
    };
    // Each gap already includes all earlier charges. Never add gaps together.
    let last = batch.last().unwrap();
    notify(
        c,
        "buyer",
        buyer,
        SHORT,
        &first.sub,
        &key,
        json!({"atMs": first.at, "periodSeq": first.sub.seq, "count": batch.len(),
               "shortfallUnits": units(last.shortfall())}),
        ts,
    )
}

/// Recheck before each channel, including retries after a top-up or a hold.
pub(crate) fn current_tx(
    c: &Connection,
    buyer: &str,
    kind: &str,
    p: &Value,
    ts: i64,
) -> Result<bool> {
    let Some(id) = p["subscriptionId"].as_str() else {
        return Ok(false);
    };
    let s = sub(c, id)?;
    if s.buyer != buyer || p["periodSeq"] != s.seq {
        return Ok(false);
    }
    let held = renewal::finance_held(c, &s)?;
    let paused = kind == "share_daily_paused";
    if paused {
        let reason = renewal::waiting_reason(c, &s)?;
        if reason.as_deref() != p["reason"].as_str()
            || held != (p["reason"] == "finance_hold")
            || open_lot(c, id)?.is_some()
            || s.deadline.is_some_and(|end| end <= ts)
        {
            return Ok(false);
        }
        if p["reason"] != "balance" {
            return Ok(true);
        }
    } else if s.status != "active"
        || p["atMs"] != renewal::end_ms(&s)
        || renewal::end_ms(&s) <= ts
        || held != (p["financeHold"] == true)
        || (p["confirm"] == true && s.confirmed)
    {
        return Ok(false);
    }
    let plan = plan(
        c,
        buyer,
        ts,
        renewal::end_ms(&s).max(ts),
        (p["confirm"] == true).then_some(id),
    )?;
    let Some(due) = plan.get(id) else {
        return Ok(false);
    };
    // The buyer may be spending or topping up right now, so the exact amount
    // moves between the scan and the delivery. Only the advice must still hold.
    if kind == SHORT {
        let key = p["notificationEventKey"].as_str().unwrap_or_default();
        for d in plan.0.iter().filter(|d| d.at == due.at && !d.covered()) {
            if key.contains(&format!("|{}:{}|", d.sub.id, d.sub.seq))
                && !renewal::finance_held(c, &d.sub)?
            {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    Ok(p["amountUnits"] == units(due.amount)
        && (held || (p["shortfallUnits"] == "0") == due.covered()))
}
