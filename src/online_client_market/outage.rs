//! A lease's five-minute probes are the only evidence of an interruption.
//! Settlement still decides which UTC hours are refunded.
use super::*;

const SLOT: i64 = 300;
// Three probes in a row. Each runs a few seconds into its slot, so the first
// and the last can be slightly less than two slots apart.
const STABLE: i64 = 2 * SLOT - 60;
pub(super) const EXIT: i64 = crate::share_daily::EXIT_MS / 1000;
const WEEK: i64 = crate::share_daily::WEEK_MS / 1000;

#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub started_at: Option<i64>,
    pub continuous_seconds: i64,
    pub week_seconds: i64,
    pub exit_free: bool,
    pub wait_seconds: i64,
    #[serde(skip)]
    recovered: Option<(i64, i64, i64)>, // start, first stable success, observed seconds
}

fn summarize(probes: &[(i64, bool)], now: i64) -> Status {
    let mut status = Status::default();
    let mut spans: Vec<(i64, i64)> = Vec::new();
    let mut first_up = None;
    let mut new_span = true;
    for (i, &(at, healthy)) in probes.iter().enumerate() {
        let next = probes.get(i + 1).map(|p| p.0);
        let gap = next.is_some_and(|t| t / SLOT > at / SLOT + 1);
        if healthy {
            if let Some(start) = status.started_at {
                let up = *first_up.get_or_insert(at);
                if at - up >= STABLE {
                    status.recovered = Some((start, up, status.continuous_seconds));
                    status.started_at = None;
                    status.continuous_seconds = 0;
                    new_span = true;
                }
            }
        } else {
            status.started_at.get_or_insert(at);
            first_up = None;
            if new_span {
                spans.push((at, at));
                new_span = false;
            }
            // The next failure folds any brief success back into this span.
            // A pending recovery stops the clock at the first success.
            let end = &mut spans.last_mut().unwrap().1;
            let until = if gap {
                at + SLOT
            } else {
                next.unwrap_or(now.min(at + SLOT))
            };
            status.continuous_seconds += until - *end;
            *end = until;
        }
        if gap {
            // Missing buckets prove neither continued failure nor recovery.
            first_up = None;
            new_span = true;
        }
    }
    let edge = now - WEEK;
    for &(from, to) in &spans {
        status.week_seconds += (to - from.max(edge)).max(0);
    }
    status.exit_free = status.continuous_seconds >= EXIT || status.week_seconds >= EXIT;
    if status.exit_free || status.started_at.is_none() {
        return status;
    }
    // Old downtime may roll out of the week while the tenant waits.
    let mut wait = EXIT - status.week_seconds;
    for (from, to) in spans {
        if from >= edge + wait {
            break;
        }
        wait += (to - from.max(edge)).max(0);
    }
    status.wait_seconds = wait.min(EXIT - status.continuous_seconds);
    status
}

pub(crate) fn status_tx(c: &Connection, lease: &str, now: i64) -> Result<Option<Status>, AppError> {
    let active = c.query_row(
        "SELECT installation_id,activated_at FROM online_client_leases r
         WHERE r.id=?1 AND r.state='active' AND r.activated_at<=?2 AND r.grant_until>?2
           AND r.cutoff_at IS NULL AND r.released_at IS NULL
           AND (r.reclaim_cancelled_at IS NOT NULL OR r.reclaim_effective_at IS NULL OR r.reclaim_effective_at>?2)
           AND NOT EXISTS(SELECT 1 FROM client_market_terminations t WHERE t.installation_id=r.id)",
        params![lease,now], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?))
    ).optional().market()?;
    let Some((host, start)) = active else {
        return Ok(None);
    };
    let edge = (now - WEEK - STABLE - SLOT).max(start);
    // Healthy leases need no probe history in memory. If a failure reaches
    // the window boundary, keep the original start for the outbox key.
    let first: Option<i64> = c
        .query_row(
            "SELECT min(bucket) FROM online_client_probes WHERE installation_id=?1 AND lease_id=?2
         AND bucket BETWEEN ?3 AND ?4 AND checked_at BETWEEN ?5 AND ?6 AND healthy=0",
            params![host, lease, edge / SLOT, now / SLOT, start, now],
            |r| r.get(0),
        )
        .market()?;
    let Some(first) = first else {
        return Ok(Some(Status::default()));
    };
    let from = if first <= (now - WEEK) / SLOT {
        start / SLOT
    } else {
        first
    };
    let mut stmt = c.prepare(
        "SELECT checked_at,healthy FROM online_client_probes WHERE installation_id=?1 AND lease_id=?2
         AND bucket BETWEEN ?3 AND ?4 AND checked_at BETWEEN ?5 AND ?6 ORDER BY bucket"
    ).market()?;
    let probes = stmt
        .query_map(params![host, lease, from, now / SLOT, start, now], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .market()?
        .collect::<crate::db::Result<Vec<_>>>()
        .market()?;
    let mut status = summarize(&probes, now);
    // One missed check is not an interruption yet: no page may say so.
    if status.continuous_seconds < STABLE {
        status.started_at = None;
    }
    Ok(Some(status))
}

const DOWN: &str = "client_lease_down";
const BACK: &str = "client_lease_back";
const FREE: &str = "client_lease_exit_free";

/// Only committed unavailable segments credited the wallet. Count the entire
/// overlapping billing segment, including a partial first or last UTC hour.
pub(crate) fn refunded_tx(
    c: &Connection,
    lease: &str,
    start: i64,
    end: i64,
) -> Result<(i64, i64, bool), AppError> {
    c.query_row(
        "SELECT coalesce(sum(s.amount_units) FILTER (WHERE NOT s.service_available),0),
                coalesce(sum(unixepoch(s.ended_at)-unixepoch(s.started_at)) FILTER (WHERE NOT s.service_available),0),
                coalesce(max(unixepoch(s.ended_at)),0)<?3
         FROM market_platform_contracts k JOIN market_platform_periods p ON p.contract_id=k.id
         JOIN market_platform_monthly_segments s ON s.period_id=p.id
         WHERE k.product_kind='client_host' AND k.product_ref=?1
           AND unixepoch(s.ended_at)>?2 AND unixepoch(s.started_at)<?3",
        params![lease,start,end], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))
    ).market()
}

/// Called in the sample transaction. A deployment can report an ongoing
/// incident, but never replays a closed one without its original down notice.
pub(super) fn notify_tx(
    c: &Connection,
    lease: &str,
    buyer: &str,
    label: &str,
    now: i64,
) -> Result<(), AppError> {
    use crate::market_notifications::{enqueue_user_notification_tx, opted_out_tx};
    let Some(s) = status_tx(c, lease, now)? else {
        return Ok(());
    };
    let (start, end, seconds) = match (s.started_at, s.recovered) {
        (Some(start), _) if s.continuous_seconds >= STABLE => (start, None, s.continuous_seconds),
        (None, Some((start, end, seconds))) if seconds >= STABLE => (start, Some(end), seconds),
        _ => return Ok(()),
    };
    let window = crate::share_daily::maintenance::lease_overlap(c, lease, start, now)?;
    let key = |kind: &str| match (kind, window) {
        (DOWN, Some(until)) => format!("{kind}:{lease}:{start}:{until}"),
        _ => format!("{kind}:{lease}:{start}"),
    };
    let sent = |kind: &str| {
        c.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_notification_outbox WHERE dedupe_key=?1)",
            params![key(kind)],
            |r| r.get::<_, bool>(0),
        )
        .market()
    };
    let down = sent(DOWN)?;
    if end.is_some() {
        if !down || sent(BACK)? {
            return Ok(());
        }
    } else if down && (!s.exit_free || sent(FREE)?) {
        return Ok(());
    }
    let queue = |kind: &str, mut payload: Value| -> Result<(), AppError> {
        if let Some(until) = window {
            if kind == DOWN {
                if now * 1000 < until + 600_000 {
                    return Ok(());
                }
                payload["overdue"] = json!(true);
                payload["maintenanceEndMs"] = json!(until);
            }
            if kind == BACK && end.is_some_and(|t| t * 1000 < until) {
                return Ok(());
            }
        }
        if !opted_out_tx(c, buyer, kind)? {
            enqueue_user_notification_tx(
                c,
                "buyer",
                buyer,
                kind,
                "client_lease",
                lease,
                &key(kind),
                payload,
                &reconcile::iso(now)?,
            )?;
        }
        Ok(())
    };
    let term = c.query_row(
        "SELECT CASE WHEN paid_started_at IS NULL OR unixepoch(paid_started_at)>?2 THEN 'trial' ELSE 'monthly' END
         FROM market_platform_contracts WHERE product_kind='client_host' AND product_ref=?1",
        params![lease,start], |r| r.get::<_,String>(0)
    ).optional().market()?.unwrap_or_else(|| "free".into());
    let mut payload = json!({"leaseId":lease,"clientLabel":label,"startedAt":start,"term":term,"seconds":seconds});
    if let Some(end) = end {
        if term == "monthly" {
            let (units, _, pending) = refunded_tx(c, lease, start, end)?;
            payload["refundUnits"] = json!(units.to_string());
            payload["pending"] = json!(pending);
        }
        queue(BACK, payload)?;
    } else {
        if !down {
            queue(DOWN, payload.clone())?;
        }
        if s.exit_free && term == "monthly" {
            payload["continuous"] = json!(s.continuous_seconds >= EXIT);
            queue(FREE, payload)?;
        }
    }
    Ok(())
}

pub(crate) fn current_tx(
    c: &Connection,
    buyer: &str,
    kind: &str,
    p: &Value,
    now: i64,
) -> Result<bool, AppError> {
    let (Some(lease), Some(start)) = (p["leaseId"].as_str(), p["startedAt"].as_i64()) else {
        return Ok(false);
    };
    if !c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM online_client_leases WHERE id=?1 AND buyer_id=?2)",
            params![lease, buyer],
            |r| r.get::<_, bool>(0),
        )
        .market()?
    {
        return Ok(false);
    }
    if kind != FREE
        && let Some(until) = crate::share_daily::maintenance::lease_overlap(c, lease, start, now)?
        && (until > now * 1000 || (kind == DOWN && p["maintenanceEndMs"].as_i64() != Some(until)))
    {
        return Ok(false);
    }
    let Some(s) = status_tx(c, lease, now)? else {
        return Ok(false);
    };
    Ok(match kind {
        DOWN => s.started_at == Some(start),
        BACK => s.started_at.is_none() && s.recovered.is_some_and(|r| r.0 == start),
        FREE => s.exit_free,
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(from: i64, until: i64, healthy: bool) -> Vec<(i64, bool)> {
        (from..until)
            .step_by(SLOT as usize)
            .map(|t| (t, healthy))
            .collect()
    }

    #[test]
    fn free_exit_and_recovery_can_each_be_muted_after_a_disconnect() {
        let c = crate::test_support::database().unwrap();
        let start = 1_800_000_000;
        let at = reconcile::iso(start).unwrap();
        crate::test_support::online_listing(&c, "host", "seller", "seller@example.test");
        crate::test_support::online_lease(&c, "lease", "host", "seller", "buyer", &at);
        c.execute(
            "INSERT INTO market_platform_contracts
             (id,product_kind,product_ref,trial_scope_ref,quote_id,request_fingerprint,buyer_user_id,
              provider_user_id,offer_revision,billing_model,cycle_price_minor,renewal_policy,status,
              created_at,updated_at,paid_started_at,current_period_sequence)
             VALUES ('lease','client_host','lease','host','lease','lease','buyer','seller',1,
                     'calendar_month',100,'manual','active',?1,?1,?1,1)",
            params![at],
        ).unwrap();
        let eligible = start + EXIT;
        let recovered = eligible + 3 * SLOT;
        c.execute(
            "WITH RECURSIVE probes(t) AS (VALUES(?1) UNION ALL SELECT t+?2 FROM probes WHERE t<?3)
             INSERT INTO online_client_probes(installation_id,lease_id,bucket,checked_at,healthy,seller_id)
             SELECT 'host','lease',t/?2,t,t>?4,'seller' FROM probes",
            params![start, SLOT, recovered, eligible],
        ).unwrap();
        let notify = |ts| notify_tx(&c, "lease", "buyer", "Client", ts).unwrap();
        let count = |kind: &str| {
            c.query_row(
            "SELECT count(*) FROM market_notification_outbox WHERE recipient_user_id='buyer' AND event_kind=?1",
            params![kind], |row| row.get::<_, i64>(0),
        ).unwrap()
        };
        notify(start + 2 * SLOT);
        assert_eq!(count(DOWN), 1);
        for (kind, ts) in [(FREE, eligible), (BACK, recovered)] {
            c.execute(
                "INSERT INTO market_notification_preferences VALUES('buyer',?1,0,?2)",
                params![kind, at],
            )
            .unwrap();
            notify(ts);
            assert_eq!(count(kind), 0);
            c.execute(
                "UPDATE market_notification_preferences SET enabled=1 WHERE event_kind=?1",
                params![kind],
            )
            .unwrap();
            notify(ts);
            assert_eq!(count(kind), 1);
        }
    }

    #[test]
    fn recovery_needs_three_probes_and_excludes_the_confirmation_delay() {
        let mut p = vec![
            (0, false),
            (300, true),
            (600, false),
            (915, true),
            (1212, true),
        ];
        let s = summarize(&p, 1212);
        assert_eq!(
            (s.started_at, s.continuous_seconds, s.week_seconds),
            (Some(0), 915, 915)
        );
        p.push((1506, true));
        let s = summarize(&p, 1506);
        assert_eq!(s.recovered, Some((0, 915, 915)));
        assert_eq!(
            (s.started_at, s.continuous_seconds, s.week_seconds),
            (None, 0, 915)
        );
    }

    #[test]
    fn missing_buckets_neither_accrue_downtime_nor_prove_recovery() {
        assert_eq!(summarize(&[(0, false)], WEEK).week_seconds, SLOT);
        let p = [(0, false), (3600, false), (3900, true), (7500, true)];
        let s = summarize(&p, 7500);
        assert_eq!((s.week_seconds, s.recovered), (600, None));
        assert!(!summarize(&[(0, false), (EXIT, false)], EXIT).exit_free);
    }

    #[test]
    fn exact_exit_boundaries_and_rolling_grace() {
        let p = samples(0, EXIT, false);
        assert!(!summarize(&p, EXIT - 1).exit_free);
        assert!(summarize(&p, EXIT).exit_free);
        let mut p = samples(0, EXIT / 2, false);
        p.extend(samples(EXIT / 2, EXIT, true));
        p.extend(samples(EXIT, EXIT + EXIT / 2, false));
        let end = EXIT + EXIT / 2;
        assert_eq!(summarize(&p, end - 1).wait_seconds, 1);
        assert!(summarize(&p, end).exit_free);
        p.extend(samples(end, end + 3 * SLOT, true));
        let s = summarize(&p, WEEK);
        assert!(s.exit_free && s.started_at.is_none());
        assert!(!summarize(&p, WEEK + 1).exit_free);
        p.push((WEEK + SLOT, false));
        assert_eq!(summarize(&p, WEEK + SLOT).wait_seconds, EXIT / 2);
    }
}
