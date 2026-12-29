//! Notification timing is independent of settlement and the 48-hour exit clock.
//! Decide per Share and commit all the notices for one Client together.
use super::*;
use crate::market_notifications::{enqueue_user_notification_tx, opted_out_tx};
use outage::PLATFORM_JSON;
use std::collections::BTreeMap;

const WAIT: i64 = 10 * MINUTE_MS;
const DOWN: &str = "share_daily_down";
const BACK: &str = "share_daily_back";
const SKIP: &str = "outage_skipped";

/// Find Clients for the worker, then reselect that Client's due Shares in its transaction.
pub(super) fn due(c: &Connection, ts: i64, client: Option<&str>) -> Result<Vec<String>> {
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
        "SELECT DISTINCT CASE WHEN ?4 IS NULL THEN s.installation_id ELSE s.share_id END FROM share_daily_subscriptions s
         LEFT JOIN share_daily_outages o ON o.share_id=s.share_id AND o.ended_ms IS NULL
         LEFT JOIN market_maintenance m ON m.id=(SELECT id FROM market_maintenance
            WHERE installation_id=s.installation_id AND status IN ('open','finished')
              AND end_ms>o.started_ms AND start_ms<=?2+?3 AND end_ms>start_ms
            ORDER BY end_ms DESC LIMIT 1)
         LEFT JOIN share_daily_events e ON e.seq=(SELECT max(seq) FROM share_daily_events
            WHERE subject='outage:'||s.share_id)
         WHERE (?4 IS NULL OR s.installation_id=?4) AND s.kind='paid' AND s.status IN ('active','renewing') AND (
           (coalesce(m.end_ms,o.started_ms) BETWEEN ?1 AND ?2 AND o.reason NOT IN (SELECT value FROM json_each(?5))
            AND coalesce(m.end_ms,o.started_ms)+?3>COALESCE(e.created_ms,-1))
           OR (o.started_ms IS NULL AND e.kind='share_daily_down' AND
             (SELECT ended_ms FROM share_daily_outages WHERE share_id=s.share_id AND reason NOT IN (SELECT value FROM json_each(?5))
              ORDER BY started_ms DESC LIMIT 1)<=?2)) ORDER BY 1",
        params![rollout.unwrap_or(ts) - DAY_MS, ts - WAIT, WAIT, client, PLATFORM_JSON.as_str()], |r| r.get(0))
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
         WHERE share_id=?1 AND started_ms<?2 AND reason NOT IN (SELECT value FROM json_each(?3)) ORDER BY started_ms DESC LIMIT 1",
        params![share,before,PLATFORM_JSON.as_str()], |r| Ok((Span {from: r.get(0)?, to: r.get(1)?}, r.get::<_,String>(2)?))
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
    // Buyers who were told it is down must hear that it is back. A later
    // outage that arrives first joins the announced one instead of hiding it.
    let pending: Option<i64> = c
        .query_row(
            "SELECT CASE WHEN kind=?2 THEN detail_json->>'sinceMs' END FROM share_daily_events
             WHERE subject=?1 ORDER BY seq DESC LIMIT 1",
            params![format!("outage:{share}"), DOWN],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    while let Some((span, _)) = previous(run.since)? {
        let end = span.to.unwrap_or(ts);
        let told = pending.is_some_and(|since| run.since > since);
        if !told && (run.since - end >= WAIT || end + WAIT <= announced) {
            break;
        }
        run.since = span.from;
        run.down += end - run.since;
    }
    Ok(Some(run))
}

// Group on the actual cause even when different causes have the same
// buyer-facing label. Never put the provider's diagnostics in a buyer payload.
type Groups = BTreeMap<(&'static str, String, &'static str, String), Vec<Part>>;

struct Part {
    decision: usize,
    id: String,
    payload: Value,
}

struct Decision {
    subject: String,
    since: i64,
    kind: &'static str,
}

pub(super) fn sweep(c: &Connection, client: &str, ts: i64) -> Result<()> {
    let mut groups = Groups::new();
    let mut decisions = Vec::new();
    for share in due(c, ts, Some(client))? {
        collect(c, client, &share, ts, &mut groups, &mut decisions)?;
    }
    for ((role, user, kind, reason), parts) in groups {
        // The seller already gets one alert for the whole Client.
        if kind == DOWN && role == "provider" && reason == "share_offline" {
            continue;
        }
        for part in &parts {
            decisions[part.decision].kind = kind;
        }
        // Sorted by share_id. The first member uniquely identifies this batch,
        // and retains the historical key for a single notice.
        let first = &parts[0];
        let since = decisions[first.decision].since;
        let id = &first.id;
        let mut key = format!("daily-outage:{role}:{id}:{since}:{kind}");
        if let Some(end) = first.payload["maintenanceEndMs"].as_i64() {
            key.push_str(&format!(":{end}"));
        }
        let payload = if parts.len() == 1 {
            first.payload.clone()
        } else {
            json!({"role":role, "items":parts.iter().map(|part| &part.payload).collect::<Vec<_>>()})
        };
        enqueue_user_notification_tx(
            c,
            role,
            &user,
            kind,
            "share_daily",
            id,
            &key,
            payload,
            &time(ts)?,
        )?;
    }
    for d in decisions {
        event(
            c,
            &d.subject,
            ROUTER,
            d.kind,
            json!({"sinceMs":d.since}),
            ts,
        )?;
    }
    Ok(())
}

fn collect(
    c: &Connection,
    client: &str,
    share: &str,
    ts: i64,
    groups: &mut Groups,
    decisions: &mut Vec<Decision>,
) -> Result<()> {
    let Some(run) = incident(c, share, ts)? else {
        return Ok(());
    };
    let subject = format!("outage:{share}");
    let last = c.query_row(
        "SELECT kind,detail_json->>'sinceMs',created_ms FROM share_daily_events WHERE subject=?1 ORDER BY seq DESC LIMIT 1",
        params![subject], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?)),
    ).optional()?;
    let same = last
        .as_ref()
        .is_some_and(|(_, since, _)| *since == run.since);
    let mark = |kind| event(c, &subject, ROUTER, kind, json!({"sinceMs": run.since}), ts);
    let window = maintenance::overlap(c, client, run.latest.from, ts)?;
    let kind = if let Some(end) = run.latest.to {
        // A recovery inside the window must not be replayed at the next sweep.
        if window.is_some_and(|until| until > end) {
            return mark(SKIP);
        }
        if ts - end < WAIT || !last.as_ref().is_some_and(|(kind, _, _)| kind == DOWN) {
            return Ok(());
        }
        // Another incident intervened before a pending recovery was processed.
        if !same {
            return mark(SKIP);
        }
        BACK
    } else {
        let announced =
            same && window.is_none_or(|until| last.as_ref().is_some_and(|(_, _, at)| *at >= until));
        if announced || ts - window.unwrap_or(run.latest.from) < WAIT {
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
    let label = notice_label(
        c.query_row(
            "SELECT subdomain FROM shares WHERE share_id=?1",
            params![share],
            |r| r.get::<_, String>(0),
        )
        .optional()?,
    );
    let decision = decisions.len();
    let account = if kind == DOWN {
        limits::account_limit_tx(c, share, ts)?.filter(|limit| limit.interrupted)
    } else {
        None
    };
    let limited = account.filter(|a| a.reason == limits::AccountReason::Limit);
    let quota_down = kind == DOWN && run.reason == "quota_blocked";
    let reset = if let Some(limit) = limited {
        limit.reset
    } else if quota_down {
        limits::quota_reset_tx(c, share, ts)?
    } else {
        None
    };
    decisions.push(Decision {
        subject,
        since: run.since,
        kind: SKIP,
    });
    let mut send = |role: &'static str, user: &str, id: &str| -> Result<()> {
        if opted_out_tx(c, user, kind)? {
            return Ok(());
        }
        // The outbox is the in-app feed. A new subscriber, a different
        // seller or someone who opted out never inherits a recovery.
        let mut p = json!({"share": label, "role": role, "outageSinceMs": run.latest.from});
        if quota_down || (role == "buyer" && limited.is_some()) {
            p["outageResetMs"] = json!(reset);
        }
        if kind == DOWN
            && let Some(until) = window
        {
            p["overdue"] = json!(true);
            p["maintenanceEndMs"] = json!(until);
        }
        if role == "buyer" {
            p["subscriptionId"] = json!(id);
        } else {
            p["shareId"] = json!(share);
        }
        if let Some(end) = run.latest.to {
            // The per-Share DOWN decision and outbox entry have the same
            // timestamp, even after a brief recovery or a worker restart.
            let prior = c
                .query_row(
                    "SELECT id FROM market_notification_outbox
                     WHERE recipient_user_id=?1 AND created_at=?2 AND audience=?3
                       AND event_kind='share_daily_down' AND (status!='suppressed' OR read_at IS NOT NULL)
                       AND (dedupe_key=?4 OR COALESCE(payload_json->>'subscriptionId',payload_json->>'shareId')=?5
                            OR EXISTS(SELECT 1 FROM json_each(payload_json,'$.items') i
                            WHERE COALESCE(i.value->>'subscriptionId', i.value->>'shareId')=?5))",
                    params![user, time(last.as_ref().unwrap().2)?, role,
                        format!("daily-outage:{role}:{id}:{}:{DOWN}", run.since), id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            let Some(prior) = prior else { return Ok(()) };
            p["downId"] = json!(prior);
            p["endedMs"] = json!(end);
            p["downMs"] = json!(run.down);
        } else if role == "buyer" {
            let reason = if limited.is_some() {
                "quota"
            } else {
                outage::buyer_reason(&run.reason)
            };
            p["reason"] = json!(reason);
            if account.is_some() || reason == "offline" {
                let setting = views::overflow(c, &sub(c, id)?, ts)?;
                if !setting.is_null() {
                    let consent = if account.is_some() {
                        "account"
                    } else {
                        "outage"
                    };
                    p["overflowLimitUsd"] = if setting[consent] == true {
                        json!(setting["limitUsd"].as_i64().unwrap_or(0))
                    } else {
                        json!(0)
                    };
                }
            }
        } else {
            p["reason"] = json!(run.reason);
            p["affectedBuyers"] = json!(subs.len());
        }
        groups
            .entry((role, user.to_owned(), kind, run.reason.clone()))
            .or_default()
            .push(Part {
                decision,
                id: id.to_owned(),
                payload: p,
            });
        Ok(())
    };
    for (id, buyer, _) in &subs {
        send("buyer", buyer, id)?;
    }
    send("provider", seller, share)
}

pub(crate) fn current_items_tx(
    c: &Connection,
    user: &str,
    kind: &str,
    items: &[Value],
) -> Result<Vec<Value>> {
    let mut live = Vec::new();
    for p in items {
        if current_tx(c, user, kind, p)? {
            live.push(p.clone());
        }
    }
    Ok(live)
}

/// Recheck the exact interval before each channel. Even a second outage
/// that ended in the meantime makes a queued recovery obsolete.
pub(crate) fn current_tx(c: &Connection, user: &str, kind: &str, p: &Value) -> Result<bool> {
    if let Some(items) = p["items"].as_array() {
        for part in items {
            if current_tx(c, user, kind, part)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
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
          AND (m.read_at IS NOT NULL OR (m.status='sent' AND NOT EXISTS(
              SELECT 1 FROM market_notification_deliveries d WHERE d.event_id=m.id AND d.status='sent'))
            OR EXISTS(SELECT 1 FROM market_notification_deliveries d WHERE d.event_id=m.id AND d.status='sent'
              AND (json_type(d.envelope_json,'$.outageIds') IS NULL
                OR ?3 IN (SELECT value FROM json_each(d.envelope_json,'$.outageIds'))))))",
        params![field("downId"),user,field("subscriptionId").or_else(||field("shareId"))])? { return Ok(false); }
    exists(
        c,
        "SELECT EXISTS(SELECT 1 FROM share_daily_subscriptions s
         JOIN share_daily_outages o ON o.share_id=s.share_id
         WHERE s.kind='paid' AND s.status IN ('active','renewing')
         AND ((?1='buyer' AND s.id=?2 AND s.buyer_user_id=?3)
           OR (?1='provider' AND s.share_id=?4 AND s.provider_user_id=?3))
         AND o.started_ms=?5 AND o.ended_ms IS ?6 AND o.reason NOT IN (SELECT value FROM json_each(?9))
         AND NOT EXISTS(SELECT 1 FROM market_maintenance m WHERE m.installation_id=s.installation_id
             AND m.status IN ('open','finished') AND m.start_ms<=?7 AND m.end_ms>m.start_ms
             AND (m.end_ms>?7 OR (?6 IS NULL AND m.end_ms>coalesce(?8,?5))))
         AND NOT EXISTS(SELECT 1 FROM share_daily_outages n WHERE n.share_id=o.share_id
            AND n.started_ms>o.started_ms AND (n.ended_ms IS NULL OR n.reason NOT IN (SELECT value FROM json_each(?9)))))",
        params![
            field("role"),
            field("subscriptionId"),
            user,
            field("shareId"),
            p["outageSinceMs"].as_i64(),
            end,
            now(),
            p["maintenanceEndMs"].as_i64(),
            PLATFORM_JSON.as_str()
        ],
    )
}
