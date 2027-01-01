//! One UTC day of one lot at a time: refund, escrow, payout a week later.
//!
//! A settled day is final and the ledger refuses a second entry for it, so a
//! crash between any two steps is repaired by running the step again.
use super::*;
use crate::market_wallet::{self, Posting, post_journal_tx};

/// Without a signed statement the day is settled from the last snapshot.
const STATEMENT_WAIT_MS: i64 = 72 * HOUR_MS;
const ESCROW_MS: i64 = 7 * DAY_MS;
const SOURCE: &str = "share_daily_day";

/// Lots with a finished day that nobody has settled.
pub(super) fn due(c: &Connection, ts: i64) -> Result<Vec<String>> {
    rows(
        c,
        "SELECT l.id FROM share_daily_lots l WHERE l.status='active' AND l.first_day<?1
         AND (SELECT COUNT(*) FROM share_daily_settlements s WHERE s.lot_id=l.id AND s.day<?1)
             < min(l.days,?1-l.first_day)
         ORDER BY l.first_day LIMIT 200",
        params![day_of(ts)],
        |r| r.get(0),
    )
}

fn settled(c: &Connection, lot: &str) -> Result<Vec<i64>> {
    rows(
        c,
        "SELECT day FROM share_daily_settlements WHERE lot_id=?1",
        params![lot],
        |r| r.get(0),
    )
}

pub(super) fn lot_days(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let l = lot(c, id)?;
    if l.status != "active" {
        return Ok(());
    }
    require_sound(c, id, ts)?;
    let s = sub(c, &l.sub)?;
    let done = settled(c, id)?;
    // A failure streak is only recognised minutes after it began, and then
    // counts from its start. Wait that long before the day is final.
    let known = (outage::evaluated_ms(c, &s.share)? - policy(c)?.outage_minutes * MINUTE_MS)
        .min(covers::known_until(c, ts)?);
    for day in l.first_day..(l.first_day + l.days).min(day_of(ts)) {
        let end = (day + 1) * DAY_MS;
        if done.contains(&day) || known < end {
            continue;
        }
        settle_day(c, &s, &l, day, end, false, ts)?;
    }
    finish(c, id, ts)
}

/// The buyer leaves for good: today up to this moment by the usual formula,
/// every later day in full. After permanent offline removal no more daily
/// statements can arrive. Finish outstanding days from the last snapshots.
pub(super) fn stop(c: &Connection, s: &Sub, reason: &str, ts: i64) -> Result<()> {
    let from = if reason == "client_gone" {
        s.created
    } else {
        ts
    };
    for l in remaining(c, s, from)? {
        require_sound(c, &l.id, ts)?;
        let done = settled(c, &l.id)?;
        for day in l.first_day.max(day_of(from))..l.first_day + l.days {
            if !done.contains(&day) {
                let end = ts.clamp(day * DAY_MS, (day + 1) * DAY_MS);
                settle_day(c, s, &l, day, end, true, ts)?;
            }
        }
        if reason == "client_gone" {
            finish(c, &l.id, ts)?;
        }
    }
    renewal::close(c, s, reason, ts)
}

fn remaining(c: &Connection, s: &Sub, ts: i64) -> Result<Vec<Lot>> {
    rows(
        c,
        &format!(
            "SELECT {LOT} FROM share_daily_lots WHERE subscription_id=?1 AND status='active' AND first_day+days>?2"
        ),
        params![s.id, day_of(ts)],
        lot_row,
    )
}

/// Seller proceeds forgone if the buyer leaves at the first opportunity.
/// Each lot keeps its own commission rate and daily rounding.
pub(super) fn exit_cost(c: &Connection, s: &Sub, ts: i64) -> Result<i64> {
    let mut total = 0;
    for l in remaining(c, s, ts)? {
        let done = settled(c, &l.id)?;
        for day in l.first_day.max(day_of(ts))..l.first_day + l.days {
            if done.contains(&day) {
                continue;
            }
            let d = amounts(c, s, &l, day, ts.max(day * DAY_MS), true, ts)?
                .expect("an exit never waits for a statement");
            total += d.back + d.cut - commission(l.fee(), l.commission_bps) - d.cover;
        }
    }
    Ok(total)
}

pub(super) fn exit_view(c: &Connection, s: &Sub, ts: i64) -> Result<Option<Exit>> {
    exit_clock(c, s, ts, &content_notices::current(c, s, ts)?)
}

pub(super) fn exit_clock(
    c: &Connection,
    s: &Sub,
    ts: i64,
    state: &content::State,
) -> Result<Option<Exit>> {
    if s.status != "active" || s.trial {
        return Ok(None);
    }
    // Service has run without a break since the last period that began with a
    // reservation; a renewal in time is debited directly.
    let since: Option<i64> = c.batch_scalar(
        crate::db::By::Subscription,
        "SELECT MAX(applied_ms) FROM share_daily_lots WHERE subscription_id=?1 AND kind='base'
         AND hold_id IS NOT NULL AND status IN ('active','closed')",
        params![s.id],
    )?;
    let Some(since) = since else {
        return Ok(None);
    };
    let mut spans = outage::spans(c, &s.share, ts - 60 * DAY_MS)?;
    spans.retain(|span| span.to.is_none_or(|end| end > since));
    Ok(Some(Exit {
        breach: whole::breach(c, s, state)?,
        ..Exit::new(&spans, since, ts)
    }))
}

fn exit_detail(c: &Connection, share: &str, clock: Exit, ts: i64) -> Result<Value> {
    if let Some(cause) = clock.breach {
        return Ok(json!({"at": ts, "cause": cause}));
    }
    let (window, down, from) = clock.window.expect("allowed outage exit");
    let mut detail = json!({"at": ts, "cause": "outage", "window": window, "downMs": down});
    // Short recoveries count towards the continuous clock, but cannot be
    // attributed to either side. Only classify actual interruptions.
    let mut platform = 0;
    let mut seller = 0;
    for (span, reason) in rows(
        c,
        "SELECT started_ms,ended_ms,reason FROM share_daily_outages WHERE share_id=?1
         AND started_ms<?3 AND (ended_ms IS NULL OR ended_ms>?2)",
        params![share, from, ts],
        |r| {
            Ok((
                Span {
                    from: r.get(0)?,
                    to: r.get(1)?,
                },
                r.get::<_, String>(2)?,
            ))
        },
    )? {
        let ms = down_ms(&[span], from, ts);
        if outage::is_platform(&reason) {
            platform += ms;
        } else {
            seller += ms;
        }
    }
    if platform > 0 {
        if seller == 0 {
            detail["platform"] = json!(true);
        } else {
            detail["platformMs"] = json!(platform);
        }
    }
    Ok(detail)
}

pub(super) fn exit_sql(subject: &str) -> String {
    format!(
        "SELECT detail_json FROM share_daily_events WHERE subject={subject} AND kind='exit'
             ORDER BY seq DESC LIMIT 1"
    )
}

/// Seller-only facts. Older events contain just the timestamp.
pub(super) fn attach_exit(target: &mut Value, raw: Option<String>) {
    let Some(mut detail) = raw.and_then(|s| serde_json::from_str::<Value>(&s).ok()) else {
        return;
    };
    for key in ["cause", "downMs", "window", "platform", "platformMs"] {
        if let Some(value) = detail.get_mut(key) {
            target[key] = value.take();
        }
    }
}

pub(super) fn exit(c: &Connection, buyer: &orders::Buyer, id: &str, ts: i64) -> Result<()> {
    let s = orders::owned_by(c, buyer, id)?;
    if s.end_reason.as_deref() == Some("exit") {
        return Ok(());
    }
    let clock = exit_view(c, &s, ts)?;
    let Some(allowed) = clock.filter(Exit::allowed) else {
        return Err(conflict(
            "DAILY_EXIT_NOT_ALLOWED",
            "Early exit is not available for this subscription",
            json!({
                "continuousMs": clock.map_or(0, |clock| clock.continuous_ms),
                "weekMs": clock.map_or(0, |clock| clock.week_ms),
                "requiredMs": EXIT_MS,
            }),
        ));
    };
    event(
        c,
        &s.id,
        &buyer.id,
        "exit",
        exit_detail(c, &s.share, allowed, ts)?,
        ts,
    )?;
    stop(c, &s, "exit", ts)?;
    if let Some(lot) = open_lot(c, &s.id)? {
        orders::fail(c, &sub(c, &s.id)?, &lot, "exit", ts)?;
    }
    Ok(())
}

/// The quota of a whole day: every lot that covers it.
pub(super) fn quota_on(c: &Connection, sub: &str, day: i64) -> Result<i64> {
    Ok(c.batch_scalar(
        crate::db::By::Subscription,
        "SELECT COALESCE(SUM(daily_usd),0) FROM share_daily_lots WHERE subscription_id=?1
         AND status IN ('active','closed') AND ?2 BETWEEN first_day AND first_day+days-1",
        params![sub, day],
    )?)
}

struct Amounts {
    service: i64,
    down: i64,
    quota: i64,
    used: Option<i128>,
    source: &'static str,
    back: i64,
    cut: i64,
    platform: i64,
    cover: i64,
}

/// `end` is when the service of that day ended. `now` settles without waiting
/// for a statement.
fn amounts(
    c: &Connection,
    s: &Sub,
    l: &Lot,
    day: i64,
    end: i64,
    now: bool,
    ts: i64,
) -> Result<Option<Amounts>> {
    let start = (day * DAY_MS).max(l.applied.unwrap_or(0));
    let service = (end - start).max(0) / 1000;
    let spans = outage::spans(c, &s.share, start)?;
    let down = (down_ms(&spans, start, end.max(start)) / 1000).min(service);
    let quota = quota_on(c, &s.id, day)?;
    let (used, source) = if down == 0 {
        (None, "not_needed")
    } else if s.whole {
        // Without a quota only the time counts.
        (Some(0), "none")
    } else {
        match usage::on(c, &s.id, day)? {
            Some((used, true)) => (Some(used), "final"),
            _ if !now && ts < end + STATEMENT_WAIT_MS => return Ok(None),
            Some((used, false)) => (Some(used), "snapshot"),
            None => (Some(0), "none"),
        }
    };
    let fee = l.fee();
    let refund_for = |seconds| refund(fee, service, seconds, used.unwrap_or(0), quota_picos(quota));
    let back = refund_for(down);
    let cut = commission(fee - back, l.commission_bps);
    let platform = if back > 0 && down > 0 {
        covers::platform_seconds(c, &s.share, &spans, start, end)?
    } else {
        0
    };
    let cover = covers::amount(fee, l.commission_bps, back, refund_for(down - platform));
    Ok(Some(Amounts {
        service,
        down,
        quota,
        used,
        source,
        back,
        cut,
        platform,
        cover,
    }))
}

fn settle_day(
    c: &Connection,
    s: &Sub,
    l: &Lot,
    day: i64,
    end: i64,
    now: bool,
    ts: i64,
) -> Result<()> {
    let Some(Amounts {
        service,
        down,
        quota,
        used,
        source,
        back,
        cut,
        platform,
        cover,
    }) = amounts(c, s, l, day, end, now, ts)?
    else {
        return Ok(());
    };
    let fee = l.fee();
    c.execute(
        "INSERT INTO share_daily_settlements(lot_id,day,subscription_id,fee_units,service_seconds,down_seconds,quota_usd,
         used_picos,usage_source,refund_units,commission_units,payout,unlock_ms,settled_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        params![
            l.id,
            day,
            s.id,
            fee,
            service,
            down,
            quota,
            used.map(|used| used.to_string()),
            source,
            back,
            cut,
            if back == fee { "none" } else { "pending" },
            ts + ESCROW_MS,
            ts
        ],
    )?;
    if back == 0 {
        return Ok(());
    }
    covers::record(c, l, day, cover, platform, ts)?;
    market_wallet::credit_wallet_from_liability_tx(
        c,
        &s.buyer,
        back,
        "unfulfilled",
        &l.id,
        SOURCE,
        &format!("{}:{day}", l.id),
        "refund",
        &time(ts)?,
    )?;
    Ok(())
}

pub(super) fn unlocked(c: &Connection, ts: i64) -> Result<Vec<(String, i64)>> {
    rows(
        c,
        &format!("SELECT lot_id,day,unlock_ms FROM share_daily_settlements WHERE payout='pending' AND unlock_ms<=?1
         AND (retry_ms IS NULL OR retry_ms<=?1) UNION ALL {} ORDER BY unlock_ms LIMIT 200", covers::DUE),
        params![ts],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

/// The seller's income after commission, once the escrow week has passed.
pub(super) fn pay(c: &Connection, lot_id: &str, day: i64, ts: i64) -> Result<()> {
    let row: Option<(i64, i64, bool)> = c
        .query_row(
            "SELECT fee_units-refund_units,commission_units,payout='pending' FROM share_daily_settlements
             WHERE lot_id=?1 AND day=?2 AND payout IN ('pending','none','credited') AND unlock_ms<=?3",
            params![lot_id, day, ts],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((income, cut, pending)) = row else {
        return Ok(());
    };
    require_sound(c, lot_id, ts)?;
    if !pending {
        return covers::pay(c, lot_id, day, ts);
    }
    let l = lot(c, lot_id)?;
    let (source, at) = (format!("{lot_id}:{day}"), time(ts)?);
    if income > cut {
        market_wallet::credit_wallet_from_liability_tx(
            c,
            &l.seller,
            income - cut,
            "unfulfilled",
            lot_id,
            SOURCE,
            &source,
            "credit",
            &at,
        )?;
    }
    if cut > 0 {
        post_journal_tx(
            c,
            SOURCE,
            &source,
            "commission",
            &format!("{lot_id}:{day}:{cut}"),
            &[
                Posting {
                    kind: "unfulfilled",
                    subject_id: lot_id,
                    signed_units: cut,
                },
                Posting {
                    kind: "platform_commission_revenue",
                    subject_id: lot_id,
                    signed_units: -cut,
                },
            ],
            &at,
        )?;
    }
    c.execute(
        "UPDATE share_daily_settlements SET payout='credited',paid_ms=?3 WHERE lot_id=?1 AND day=?2 AND payout='pending'",
        params![lot_id, day, ts],
    )?;
    covers::pay(c, lot_id, day, ts)?;
    finish(c, lot_id, ts)
}

/// A dispute the buyer won: the rest of that day's fee goes back as well.
pub(super) fn give_back(c: &Connection, s: &Sub, lot_id: &str, day: i64, ts: i64) -> Result<i64> {
    require_sound(c, lot_id, ts)?;
    let income: i64 = c.query_row(
        "SELECT fee_units-refund_units FROM share_daily_settlements WHERE lot_id=?1 AND day=?2 AND payout='disputed'",
        params![lot_id, day],
        |r| r.get(0),
    )?;
    market_wallet::credit_wallet_from_liability_tx(
        c,
        &s.buyer,
        income,
        "unfulfilled",
        lot_id,
        SOURCE,
        &format!("{lot_id}:{day}"),
        "claim",
        &time(ts)?,
    )?;
    c.execute(
        "UPDATE share_daily_settlements SET payout='refunded',paid_ms=?3 WHERE lot_id=?1 AND day=?2",
        params![lot_id, day, ts],
    )?;
    covers::void(c, lot_id, day)?;
    finish(c, lot_id, ts)?;
    Ok(income)
}

fn finish(c: &Connection, lot_id: &str, ts: i64) -> Result<()> {
    c.execute(
        "UPDATE share_daily_lots SET status='closed',updated_ms=?2 WHERE id=?1 AND status='active'
         AND days=(SELECT COUNT(*) FROM share_daily_settlements WHERE lot_id=?1 AND payout IN ('none','credited','refunded'))",
        params![lot_id, ts],
    )?;
    Ok(())
}
