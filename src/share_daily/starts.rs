//! A reserved first period stays scheduled until the Share can accept a grant.
use super::*;

const REMIND_MS: i64 = 10 * MINUTE_MS;

/// Re-read under the writer lock, even when the worker just selected this id.
pub(super) fn waiting(c: &Connection, s: &Sub, ts: i64) -> Result<Option<Lot>> {
    if s.trial || s.status != "pending" {
        return Ok(None);
    }
    Ok(open_lot(c, &s.id)?.filter(|l| {
        l.status == "scheduled" && !l.expand && l.seq == 1 && l.first_day <= day_of(ts)
    }))
}

pub(super) fn begin(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let s = sub(c, id)?;
    if let Some(lot) = waiting(c, &s, ts)?
        && !outage::open(c, &s.share)?
    {
        orders::begin(c, &s, &lot, ts)?;
    }
    Ok(())
}

pub(super) fn cancel(c: &Connection, buyer: &orders::Buyer, id: &str, ts: i64) -> Result<()> {
    let gone = || {
        conflict(
            "DAILY_NOT_WAITING",
            "This order is not waiting to start",
            json!({}),
        )
    };
    let s = orders::owned_by(c, buyer, id).map_err(|e| match e {
        AppError::NotFound(_) => gone(),
        other => other,
    })?;
    let lot = waiting(c, &s, ts)?.ok_or_else(gone)?;
    event(
        c,
        id,
        &buyer.id,
        "cancel_start",
        json!({"lotId":lot.id}),
        ts,
    )?;
    orders::fail(c, &s, &lot, "start_cancelled", ts)
}

// Separate from Begin's 200 slots. Skip previously announced waits, but keep
// checking expiry and a change from platform trouble to seller trouble.
pub(super) fn due(c: &Connection, ts: i64) -> Result<Vec<String>> {
    rows(c,
        "SELECT s.id FROM share_daily_lots l INDEXED BY idx_share_daily_lot_work
         CROSS JOIN share_daily_subscriptions s ON s.id=l.subscription_id
         CROSS JOIN share_daily_outages o ON o.share_id=s.share_id AND o.ended_ms IS NULL
         WHERE l.status='scheduled' AND l.first_day<=?1 AND l.kind='base' AND l.period_seq=1
           AND s.kind='paid' AND s.status='pending' AND (
             (l.first_day<?1 AND o.reason NOT IN (SELECT value FROM json_each(?2)))
             OR (l.first_day<=?3 AND o.started_ms<=?4 AND (
               NOT EXISTS (SELECT 1 FROM share_daily_events WHERE subject=s.id AND kind='start_waiting')
               OR (o.reason NOT IN (SELECT value FROM json_each(?2)) AND NOT EXISTS (
                 SELECT 1 FROM share_daily_events WHERE subject='start:'||s.share_id||':'||l.first_day
                   AND kind='start_waiting')))))
         LIMIT 200",
        params![day_of(ts), &*outage::PLATFORM_JSON, day_of(ts - REMIND_MS), ts - REMIND_MS],
        |r| r.get(0))
}

pub(super) fn wait(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let s = sub(c, id)?;
    let Some(lot) = waiting(c, &s, ts)? else {
        return Ok(());
    };
    let Some((since, reason)) = outage::current(c, &s.share)? else {
        return Ok(());
    };
    let platform = outage::is_platform(&reason);
    let deadline = (lot.first_day + 1) * DAY_MS;
    if !platform && ts >= deadline {
        return orders::fail(c, &s, &lot, "start_unavailable", ts);
    }
    if ts - since.max(lot.first_day * DAY_MS) < REMIND_MS {
        return Ok(());
    }
    orders::notify_waiting(c, &s, &lot, (!platform).then_some(deadline), &reason, ts)
}

/// The listing covers all due orders. A reminder covers just one UTC start day.
pub(super) fn summary(
    c: &Connection,
    seller: &str,
    share: &str,
    day: i64,
    offer: Option<&str>,
) -> Result<Value> {
    let starts = c.batch_rows(
        By::Share,
        "SELECT s.offer_id,l.amount_units,l.first_day,s.share_id
         FROM share_daily_subscriptions s CROSS JOIN share_daily_lots l ON l.subscription_id=s.id
         WHERE s.share_id IN (SELECT value FROM json_each(?1)) AND s.provider_user_id=?2
           AND s.kind='paid' AND s.status='pending'
           AND l.status IN ('scheduled','pending') AND l.status='scheduled' AND l.kind='base'
           AND l.period_seq=1 AND l.first_day<=?3",
        params![share, seller, day],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )?;
    let mut count = 0;
    let mut amount = 0;
    let mut first = day;
    for (id, fee, start) in starts {
        if offer.map_or(start == day, |o| o == id) {
            count += 1;
            amount += fee;
            first = first.min(start);
        }
    }
    Ok(if count == 0 {
        Value::Null
    } else {
        json!({"count":count,"amountUnits":units(amount),"deadlineMs":(first+1)*DAY_MS})
    })
}

pub(super) fn seller_notice(
    c: &Connection,
    seller: &str,
    share: &str,
    day: i64,
    reason: &str,
) -> Result<Value> {
    let mut p = summary(c, seller, share, day, None)?;
    if !p.is_null() {
        p["role"] = json!("provider");
        p["shareId"] = json!(share);
        p["share"] = json!(notice_label(views::share_name(c, share)?));
        p["offline"] = json!(reason == outage::OFFLINE);
    }
    Ok(p)
}

/// Recheck the order count and amount before each external delivery.
pub(crate) fn current_tx(
    c: &Connection,
    seller: &str,
    p: &Value,
    ts: i64,
) -> Result<Option<Value>> {
    let Some(share) = p["shareId"].as_str() else {
        return Ok(None);
    };
    let Some((since, reason)) = outage::current(c, share)? else {
        return Ok(None);
    };
    let day = day_of(ts);
    if p["role"] != "provider"
        || p["deadlineMs"] != (day + 1) * DAY_MS
        || outage::is_platform(&reason)
        || ts - since.max(day * DAY_MS) < REMIND_MS
    {
        return Ok(None);
    }
    let live = seller_notice(c, seller, share, day, &reason)?;
    Ok((!live.is_null()).then_some(live))
}

pub(super) fn buyer_current(
    c: &Connection,
    s: &Sub,
    buyer: &str,
    p: &Value,
    ts: i64,
) -> Result<bool> {
    let Some(lot) = waiting(c, s, ts)? else {
        return Ok(false);
    };
    let Some((since, reason)) = outage::current(c, &s.share)? else {
        return Ok(false);
    };
    let platform = outage::is_platform(&reason);
    Ok(s.buyer == buyer
        && ts - since.max(lot.first_day * DAY_MS) >= REMIND_MS
        && if platform {
            p["deadlineMs"].is_null()
        } else {
            lot.first_day == day_of(ts) && p["deadlineMs"] == (lot.first_day + 1) * DAY_MS
        })
}
