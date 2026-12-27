//! Notification timing is independent of settlement and the 48-hour exit clock.
//! Each Share's decision and its in-app notices commit together.
use super::*;

const WAIT: i64 = 10 * MINUTE_MS;
const DOWN: &str = "share_daily_down";
const BACK: &str = "share_daily_back";
const SKIP: &str = "outage_skipped";

pub(super) fn due(c: &Connection, ts: i64) -> Result<Vec<String>> {
    // Freeze the rollout boundary once. Restarting during a long incident
    // must not move it forward, or lose a recovery after the first day.
    let rollout = c.query_row(
        "SELECT created_ms FROM share_daily_events WHERE subject='outage-notices' ORDER BY seq LIMIT 1",
        [], |r| r.get::<_, i64>(0),
    ).optional()?;
    if rollout.is_none() {
        event(c, "outage-notices", ROUTER, "enabled", json!({}), ts)?;
    }
    // An outage is recorded with its first failure, a few minutes in the past,
    // which can be before the last recovery notice. It is only settled by an
    // event at least WAIT after its start.
    rows(c,
        "SELECT DISTINCT s.share_id FROM share_daily_subscriptions s
         LEFT JOIN share_daily_outages o ON o.share_id=s.share_id AND o.ended_ms IS NULL
         LEFT JOIN share_daily_events e ON e.seq=(SELECT max(seq) FROM share_daily_events
            WHERE subject='outage:'||s.share_id)
         WHERE s.kind='paid' AND s.status IN ('active','renewing') AND (
           (o.started_ms BETWEEN ?1 AND ?2 AND o.reason!='router_gap' AND o.started_ms+?3>COALESCE(e.created_ms,-1))
           OR (o.started_ms IS NULL AND e.kind='share_daily_down' AND
             (SELECT ended_ms FROM share_daily_outages WHERE share_id=s.share_id
              ORDER BY started_ms DESC LIMIT 1)<=?2))",
        params![rollout.unwrap_or(ts) - DAY_MS, ts - WAIT, WAIT], |r| r.get(0))
}

/// Read only the latest run, stopping at the first stable recovery. Short
/// gaps join incidents but do not count towards time actually lost. Nothing
/// joins an incident whose recovery was already announced.
struct Incident {
    since: i64,
    latest: Span,
    reason: String,
    down: i64,
}

fn incident(c: &Connection, share: &str, ts: i64) -> Result<Option<Incident>> {
    // The DB adapter buffers query_map in full. Seek by (share_id, started_ms)
    // so that a single alert never reads years of unrelated history.
    let previous = |before: i64| {
        c.query_row(
        "SELECT started_ms,ended_ms,reason FROM share_daily_outages
         WHERE share_id=?1 AND started_ms<?2 AND reason!='router_gap' ORDER BY started_ms DESC LIMIT 1",
        params![share,before], |r| Ok((Span {from: r.get(0)?, to: r.get(1)?}, r.get::<_,String>(2)?))
    ).optional()
    };
    let Some((latest, reason)) = previous(i64::MAX)? else {
        return Ok(None);
    };
    let mut run = Incident {
        since: latest.from,
        latest,
        reason,
        down: latest.to.unwrap_or(ts) - latest.from,
    };
    let announced: i64 = c.query_row(
        "SELECT COALESCE(max(created_ms),0) FROM share_daily_events WHERE subject=?1 AND kind=?2",
        params![format!("outage:{share}"), BACK],
        |r| r.get(0),
    )?;
    while let Some((span, _)) = previous(run.since)? {
        let end = span.to.unwrap_or(ts);
        if run.since - end >= WAIT || end + WAIT <= announced {
            break;
        }
        run.since = span.from;
        run.down += end - run.since;
    }
    Ok(Some(run))
}

pub(super) fn sweep(c: &Connection, share: &str, ts: i64) -> Result<()> {
    let Some(run) = incident(c, share, ts)? else {
        return Ok(());
    };
    let subject = format!("outage:{share}");
    let last = c.query_row(
        "SELECT kind,detail_json->>'sinceMs' FROM share_daily_events WHERE subject=?1 ORDER BY seq DESC LIMIT 1",
        params![subject], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?)),
    ).optional()?;
    let same = last.as_ref().is_some_and(|(_, since)| *since == run.since);
    let mark = |kind| event(c, &subject, ROUTER, kind, json!({"sinceMs": run.since}), ts);
    let kind = if let Some(end) = run.latest.to {
        if ts - end < WAIT || !last.is_some_and(|(kind, _)| kind == DOWN) {
            return Ok(());
        }
        // Another incident intervened before a pending recovery was processed.
        if !same {
            return mark(SKIP);
        }
        BACK
    } else {
        if same || ts - run.latest.from < WAIT {
            return Ok(());
        }
        let capped = exists(
            c,
            "SELECT COUNT(*)>=2 FROM share_daily_events WHERE subject=?1 AND kind=?2 AND created_ms>?3",
            params![subject, DOWN, ts - DAY_MS],
        )?;
        if capped {
            return mark(SKIP);
        }
        DOWN
    };

    let subs = rows(
        c,
        "SELECT id,buyer_user_id,provider_user_id FROM share_daily_subscriptions
         WHERE share_id=?1 AND kind='paid' AND status IN ('active','renewing')",
        params![share],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )?;
    let Some((_, _, seller)) = subs.first() else {
        return Ok(());
    };
    let label = c
        .query_row(
            "SELECT subdomain FROM shares WHERE share_id=?1",
            params![share],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .filter(|s| !s.is_empty() && !s.contains('@') && !s.contains(char::is_control))
        .unwrap_or_else(|| "Share".into());
    let mut sent = false;
    let mut send = |role: &str, user: &str, id: &str| -> Result<()> {
        let key = |event: &str| format!("daily-outage:{role}:{id}:{}:{event}", run.since);
        if exists(
            c,
            "SELECT EXISTS(SELECT 1 FROM market_notification_preferences
            WHERE user_id=?1 AND event_kind=?2 AND enabled=0)",
            params![user, kind],
        )? {
            return Ok(());
        }
        // The outbox is the in-app feed. A new subscriber, a different
        // seller or someone who opted out never inherits a recovery.
        let mut p = json!({"share": label, "role": role, "outageSinceMs": run.latest.from});
        if role == "buyer" {
            p["subscriptionId"] = json!(id);
        } else {
            p["shareId"] = json!(share);
        }
        if let Some(end) = run.latest.to {
            let prior = c
                .query_row(
                    "SELECT id FROM market_notification_outbox WHERE dedupe_key=?1
                 AND recipient_user_id=?2 AND (status!='suppressed' OR read_at IS NOT NULL)",
                    params![key(DOWN), user],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            let Some(prior) = prior else { return Ok(()) };
            p["downId"] = json!(prior);
            p["endedMs"] = json!(end);
            p["downMs"] = json!(run.down);
        } else if role == "buyer" {
            p["reason"] = json!(outage::buyer_reason(&run.reason));
        } else {
            p["reason"] = json!(run.reason);
            p["affectedBuyers"] = json!(subs.len());
            if run.reason == "quota_blocked" {
                p["outageResetMs"] =
                    json!(crate::share_market::daily::quota_reset_tx(c, share, ts)?);
            }
        }
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            role,
            user,
            kind,
            "share_daily",
            id,
            &key(kind),
            p,
            &time(ts)?,
        )?;
        sent = true;
        Ok(())
    };
    for (id, buyer, _) in &subs {
        send("buyer", buyer, id)?;
    }
    if kind == BACK || run.reason != "share_offline" {
        send("provider", seller, share)?;
    }
    mark(if sent { kind } else { SKIP })
}

/// Recheck the exact interval before each channel. Even a second outage
/// that ended in the meantime makes a queued recovery obsolete.
pub(crate) fn current_tx(c: &Connection, user: &str, kind: &str, p: &Value) -> Result<bool> {
    let field = |key: &str| p[key].as_str();
    let end = p["endedMs"].as_i64();
    if (kind == BACK) != end.is_some() {
        return Ok(false);
    }
    // External recoveries require a read or a successful delivery, including
    // when the other channel is still waiting on a retry.
    if kind == BACK && !exists(c,
        "SELECT EXISTS(SELECT 1 FROM market_notification_outbox m
         WHERE m.id=?1 AND m.event_kind='share_daily_down' AND m.recipient_user_id=?2
          AND (m.read_at IS NOT NULL OR m.status='sent' OR EXISTS(
             SELECT 1 FROM market_notification_deliveries d WHERE d.event_id=m.id AND d.status='sent')))",
        params![field("downId"),user])? { return Ok(false); }
    exists(c,
        "SELECT EXISTS(SELECT 1 FROM share_daily_subscriptions s
         JOIN share_daily_outages o ON o.share_id=s.share_id
         WHERE s.kind='paid' AND s.status IN ('active','renewing')
         AND ((?1='buyer' AND s.id=?2 AND s.buyer_user_id=?3)
           OR (?1='provider' AND s.share_id=?4 AND s.provider_user_id=?3 AND (?6 IS NOT NULL OR o.reason!='share_offline')))
         AND o.started_ms=?5 AND o.ended_ms IS ?6 AND o.reason!='router_gap'
         AND NOT EXISTS(SELECT 1 FROM share_daily_outages n WHERE n.share_id=o.share_id
            AND n.started_ms>o.started_ms AND n.reason!='router_gap'))",
        params![field("role"),field("subscriptionId"),user,field("shareId"),p["outageSinceMs"].as_i64(),end])
}
