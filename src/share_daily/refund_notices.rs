//! A receipt is independent of the wallet posting. Settlement rows are never
//! deleted. Seek by insertion order so a late statement can reopen an old day.
use super::*;
use crate::market_common::MONEY_UNITS_PER_MINOR;
use crate::market_notifications::{enqueue_user_notification_tx, opted_out_tx};

const CURSOR: &str = "refund-notices";
const REFUND: &str = "share_daily_refunded";

fn latest(c: &Connection, subject: &str) -> Result<Option<i64>> {
    Ok(c.query_row(
        "SELECT detail_json->>'through' FROM share_daily_events WHERE subject=?1 ORDER BY seq DESC LIMIT 1",
        params![subject], |r| r.get(0),
    ).optional()?)
}

fn last_row(c: &Connection) -> Result<i64> {
    Ok(c.query_row(
        "SELECT COALESCE(MAX(rowid),0) FROM share_daily_settlements",
        [],
        |r| r.get(0),
    )?)
}

/// Freeze the rollout boundary before the first pass can settle any lots.
pub(super) fn start(c: &Connection, ts: i64) -> Result<()> {
    if latest(c, CURSOR)?.is_none() {
        event(
            c,
            CURSOR,
            ROUTER,
            "enabled",
            json!({"through":last_row(c)?}),
            ts,
        )?;
    }
    Ok(())
}

pub(super) fn due(c: &Connection, ts: i64) -> Result<Vec<String>> {
    let after = latest(c, CURSOR)?.unwrap_or(0);
    let last = last_row(c)?;
    if last <= after {
        return Ok(vec![]);
    }
    // An early exit settles today and future days before their UTC end.
    // Its refund belongs to the termination notice, never a downtime receipt.
    let todo = rows(c,
        "SELECT MIN(d.rowid)
         FROM share_daily_settlements d JOIN share_daily_subscriptions s ON s.id=d.subscription_id
         WHERE d.rowid>?1 AND d.rowid<=?2 AND d.refund_units>0 AND d.settled_ms>=(d.day+1)*?3
           AND d.rowid>COALESCE((SELECT detail_json->>'through' FROM share_daily_events
             WHERE subject='daily-refund:'||s.buyer_user_id||':'||d.day ORDER BY seq DESC LIMIT 1),0)
         GROUP BY s.buyer_user_id,d.day ORDER BY MIN(d.rowid)",
        params![after,last,DAY_MS],|r| r.get::<_,i64>(0))?;
    // Never pass an unfinished buyer, even if the process stops between jobs.
    let through = todo.first().map_or(last, |row| row - 1);
    if through > after {
        event(c, CURSOR, ROUTER, "scan", json!({"through":through}), ts)?;
    }
    Ok(todo.iter().map(i64::to_string).collect())
}

pub(super) fn send(c: &Connection, row: &str, ts: i64) -> Result<()> {
    let (buyer, day): (String, i64) = c.query_row(
        "SELECT s.buyer_user_id,d.day FROM share_daily_settlements d
         JOIN share_daily_subscriptions s ON s.id=d.subscription_id WHERE d.rowid=?1",
        params![row],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let key = format!("daily-refund:{buyer}:{day}");
    let previous = latest(c, &key)?;
    let dedupe = match previous {
        Some(_) => format!("{key}:late:{}", day_of(ts)),
        None => key.to_owned(),
    };
    if exists(
        c,
        "SELECT EXISTS(SELECT 1 FROM market_notification_outbox WHERE dedupe_key=?1)",
        params![dedupe],
    )? {
        return Ok(());
    }
    let parts = rows(
        c,
        "SELECT s.share_id, h.subdomain, SUM(d.refund_units), MAX(d.rowid), MIN(d.settled_ms), s.id
         FROM share_daily_lots l JOIN share_daily_subscriptions s ON s.id=l.subscription_id
         JOIN share_daily_settlements d ON d.lot_id=l.id AND d.day=?2
         LEFT JOIN shares h ON h.share_id=s.share_id
         WHERE l.buyer_user_id=?1 AND d.rowid>?3 AND d.settled_ms>=?4
         GROUP BY s.id ORDER BY s.id",
        params![buyer, day, previous.unwrap_or(0), (day + 1) * DAY_MS],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
            ))
        },
    )?;
    let mut start = ts;
    let mut through = 0;
    let mut total = 0;
    let names = c.page();
    names.page_keys(
        By::Subscription,
        parts.iter().filter(|p| p.1.is_none()).map(|p| p.5.as_str()),
    );
    let mut shares = std::collections::BTreeMap::new();
    for (id, name, amount, row, settled, sub) in parts {
        start = start.min(settled);
        through = through.max(row);
        if amount > 0 {
            total += amount;
            let (label, sum) = shares.entry(id).or_insert((None, 0));
            if label.is_none() {
                *label = subscription_name(&names, &sub, name)?;
            }
            *sum += amount;
        }
    }
    if total == 0 {
        return Ok(());
    }
    if (ts < start + HOUR_MS || total < MONEY_UNITS_PER_MINOR) && exists(c,
        "SELECT EXISTS(SELECT 1 FROM share_daily_lots l
         WHERE l.buyer_user_id=?1 AND l.status='active' AND ?2 BETWEEN first_day AND first_day+days-1
           AND NOT EXISTS(SELECT 1 FROM share_daily_settlements d WHERE d.lot_id=l.id AND d.day=?2))",
        params![buyer,day])? {
        return Ok(());
    }
    // An old per-lot receipt also covers this day if another lot arrives
    // after rollout. Never replay its money as a new total.
    let legacy = exists(c,
        "SELECT EXISTS(SELECT 1 FROM market_notification_outbox WHERE recipient_user_id=?1
         AND event_kind=?2 AND payload_json->>'day'=?3 AND json_type(payload_json,'$.items') IS NULL)",
        params![buyer,REFUND,day])?;
    let send = !legacy && total >= MONEY_UNITS_PER_MINOR && !opted_out_tx(c, &buyer, REFUND)?;
    if send {
        let mut parts: Vec<_> = shares.into_iter().collect();
        parts.sort_by_key(|(_, (_, amount))| std::cmp::Reverse(*amount));
        let items: Vec<_> = parts.into_iter().map(|(id, (name, amount))|
            json!({"shareId":id,"share":notice_label(name),"amountUnits":units(amount)})
        ).collect();
        enqueue_user_notification_tx(
            c,
            "buyer",
            &buyer,
            REFUND,
            "share_daily",
            &key,
            &dedupe,
            json!({"day":day,"role":"buyer","amountUnits":units(total),"items":items,"late":previous.is_some()}),
            &time(ts)?,
        )?;
    }
    event(
        c,
        &key,
        ROUTER,
        if send { REFUND } else { "refund_skipped" },
        json!({"through":through}),
        ts,
    )
}
