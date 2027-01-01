//! One business deadline for the buyer's cards, rental drawer and reminder worker.
//! A trial consumes healthy seconds, so its projected end can move. Its period
//! identity stays fixed even when the estimate changes.
use super::*;

pub(crate) const TRIAL_END: &str =
    "coalesce(unixepoch(c.last_evaluated_at),r.activated_at)+c.trial_seconds_remaining";

pub(crate) fn ending_at() -> String {
    deadline(TRIAL_END)
}

/// The trial clock can pause. Only show a firm date on a Token listing.
pub(super) fn fixed_ending_at() -> String {
    deadline("NULL")
}

fn deadline(trial_end: &str) -> String {
    format!("CASE
    WHEN r.state!='active' OR r.cutoff_at IS NOT NULL OR r.released_at IS NOT NULL THEN NULL
    WHEN r.reclaim_cancelled_at IS NULL AND r.reclaim_effective_at IS NOT NULL THEN r.reclaim_effective_at
    WHEN c.id IS NULL AND q.free_days IS NOT NULL THEN r.grant_until
    WHEN c.status='trialing' AND c.after_trial='end' AND c.paid_started_at IS NULL
        AND c.trial_seconds_remaining>0 THEN {trial_end}
    WHEN c.status='active' AND (c.renewal_policy='manual' OR ({}) IS NULL) AND p.status='open' THEN unixepoch(p.period_end)
    END",price_changes::NEXT_PRICE)
}

const HOUR: i64 = 3600;

pub(crate) fn window(duration: i64, left: i64) -> Option<&'static str> {
    if left <= 0 || left > 72 * HOUR {
        None
    } else if duration < 72 * HOUR {
        (left <= (duration / 4).max(HOUR)).then_some("short")
    } else if left <= 24 * HOUR {
        Some("24h")
    } else {
        Some("72h")
    }
}

struct Reminder {
    lease: String,
    buyer: String,
    key: String,
    payload: Value,
}

fn due(c: &Connection, now: i64, lease: Option<&str>) -> Result<Vec<Reminder>, AppError> {
    let ending_at = ending_at();
    let price_join = price_changes::PRICE_JOIN;
    let mut stmt = c.prepare(&format!(
        "SELECT r.id,r.buyer_id,coalesce(r.host_label,r.alias),{ending_at} AS ends,
            coalesce(p.id,'initial'),
            CASE WHEN r.reclaim_cancelled_at IS NULL AND r.reclaim_effective_at IS NOT NULL THEN 'reclaim'
                 WHEN c.id IS NULL THEN 'free' WHEN c.status='trialing' THEN 'trial'
                 WHEN c.renewal_policy='automatic' THEN 'price' ELSE 'monthly' END,
            CASE WHEN c.status='trialing' THEN json_extract(q.projection_json,'$.trialSeconds') END,
            coalesce(unixepoch(p.period_start),r.created_at),pc.version
         FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
         {LEASE_TERM_JOINS} {price_join}
         WHERE r.state='active' AND (r.reclaim_mode IS NOT 'idle' OR r.reclaim_cancelled_at IS NOT NULL)
           AND (?1 IS NULL OR r.id=?1) AND ends>?2 AND ends<=?3
           AND (c.id IS NULL OR c.buyer_user_id=r.buyer_id)
           AND NOT EXISTS(SELECT 1 FROM client_market_terminations t WHERE t.installation_id=r.id)"
    )).market()?;
    let rows = stmt
        .query_map(params![lease, now, now + 72 * HOUR], |r| {
            let lease: String = r.get(0)?;
            let end: i64 = r.get(3)?;
            let period: String = r.get(4)?;
            let duration = r
                .get::<_, Option<i64>>(6)?
                .unwrap_or(end - r.get::<_, i64>(7)?);
            let Some(stage) = window(duration, end - now) else {
                return Ok(None);
            };
            let term = r.get::<_, String>(5)?;
            let suffix = if term == "price" {
                format!(":{}", &r.get::<_, String>(8)?)
            } else {
                String::new()
            };
            Ok(Some(Reminder {
                key: format!("client_lease_expiring:{lease}:{period}{suffix}:{stage}"),
                buyer: r.get(1)?,
                payload: json!({"leaseId":lease, "clientLabel":r.get::<_,String>(2)?,
                "endsAt":end, "term":term}),
                lease,
            }))
        })
        .market()?;
    rows.filter_map(Result::transpose)
        .collect::<crate::db::Result<_>>()
        .market()
}

pub(super) fn scheduled_tx(
    c: &Connection,
    lease: &str,
    buyer: &str,
    end: i64,
    now: i64,
    idle_days: Option<i64>,
) -> Result<(), AppError> {
    let label: String = c
        .query_row(
            "SELECT coalesce(host_label,alias) FROM online_client_leases WHERE id=?1",
            params![lease],
            |r| r.get(0),
        )
        .market()?;
    let mut payload = json!({"leaseId":lease,"term":"reclaim","endsAt":end,"clientLabel":label,"scheduledAt":now});
    let key = if let Some(days) = idle_days {
        payload["term"] = json!("idle");
        payload["idleDays"] = json!(days);
        "idle"
    } else {
        "scheduled"
    };
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        "buyer",
        buyer,
        "client_lease_expiring",
        "client_lease",
        lease,
        &format!("client_lease_expiring:{lease}:{key}:{now}"),
        payload,
        &reconcile::iso(now)?,
    )
}

pub(crate) fn queue_contract_tx(c: &Connection, id: &str, now: i64) -> Result<(), AppError> {
    let lease: String = c
        .query_row(
            "SELECT product_ref FROM market_platform_contracts WHERE id=?1",
            params![id],
            |row| row.get(0),
        )
        .market()?;
    queue_tx(c, now, Some(&lease))?;
    Ok(())
}

pub(crate) fn queue_tx(c: &Connection, now: i64, lease: Option<&str>) -> Result<usize, AppError> {
    let mut queued = 0;
    for mut r in due(c, now, lease)? {
        if c.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_notification_outbox WHERE dedupe_key=?1)",
            params![r.key],
            |row| row.get::<_, bool>(0),
        )
        .market()?
        {
            continue;
        }
        if r.payload["term"] == "reclaim" {
            crate::client_market_termination::reclaim_notice_tx(c, &r.lease, &mut r.payload)?;
        }
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            "buyer",
            &r.buyer,
            "client_lease_expiring",
            "client_lease",
            &r.lease,
            &r.key,
            r.payload,
            &reconcile::iso(now)?,
        )?;
        queued += 1;
    }
    Ok(queued)
}

pub(crate) fn current_tx(
    c: &Connection,
    now: i64,
    buyer: &str,
    p: &Value,
) -> Result<bool, AppError> {
    let Some(lease) = p["notificationObjectId"].as_str() else {
        return Ok(false);
    };
    if p["term"] == "idle" {
        return idle::notice_current_tx(c, lease, buyer, p["scheduledAt"].as_i64(), now);
    }
    if let Some(requested) = p["scheduledAt"].as_i64() {
        return c.query_row("SELECT EXISTS(SELECT 1 FROM online_client_leases WHERE id=?1 AND buyer_id=?2
            AND state='active' AND cutoff_at IS NULL AND released_at IS NULL AND reclaim_cancelled_at IS NULL
            AND reclaim_requested_at=?3 AND reclaim_effective_at=?4 AND reclaim_effective_at>?5)",
            params![lease,buyer,requested,p["endsAt"].as_i64(),now+72*HOUR],|r|r.get(0)).market();
    }
    Ok(due(c, now, Some(lease))?.iter().any(|r| {
        r.buyer == buyer
            && p["notificationEventKey"] == r.key
            && p["term"] == r.payload["term"]
            && p["leaseId"] == lease
            && (p["term"] == "trial" || p["endsAt"] == r.payload["endsAt"])
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;

    #[test]
    fn reminder_boundaries_are_exclusive_and_short_terms_have_one_window() {
        for (hours, left, expected) in [
            (72, 72 * HOUR + 1, None),
            (72, 72 * HOUR, Some("72h")),
            (72, 24 * HOUR + 1, Some("72h")),
            (72, 24 * HOUR, Some("24h")),
            (72, 0, None),
            (24, 6 * HOUR + 1, None),
            (24, 6 * HOUR, Some("short")),
            (24, 1, Some("short")),
            (2, HOUR + 1, None),
            (2, HOUR, Some("short")),
            (1, 600, Some("short")),
        ] {
            assert_eq!(window(hours * HOUR, left), expected);
        }
    }

    #[test]
    fn only_finite_free_rentals_warn_and_reclaims_override_the_rolling_grant() {
        let c = crate::test_support::database().unwrap();
        let start = "2026-01-01T00:00:00Z";
        let now = DateTime::parse_from_rfc3339(start).unwrap().timestamp();
        crate::test_support::online_listing(&c, "host", "seller", "seller@example.org");
        crate::test_support::online_lease(&c, "lease", "host", "seller", "buyer", start);
        c.execute(
            "UPDATE online_client_leases SET grant_until=?1",
            params![now + 24 * HOUR],
        )
        .unwrap();
        assert!(due(&c, now + 18 * HOUR, None).unwrap().is_empty());
        c.execute("UPDATE online_client_quotes SET free_days=1", [])
            .unwrap();
        assert_eq!(queue_tx(&c, now + 18 * HOUR - 1, None).unwrap(), 0);
        assert_eq!(queue_tx(&c, now + 18 * HOUR, None).unwrap(), 1);
        assert_eq!(queue_tx(&c, now + 23 * HOUR, None).unwrap(), 0);
        let r = due(&c, now + 18 * HOUR, None).unwrap().pop().unwrap();
        assert_eq!(r.payload["term"], "free");
        let mut p = r.payload;
        p["notificationObjectId"] = json!(r.lease);
        p["notificationEventKey"] = json!(r.key);
        assert!(current_tx(&c, now + 18 * HOUR, "buyer", &p).unwrap());
        assert!(!current_tx(&c, now + 18 * HOUR, "seller", &p).unwrap());
        c.execute("UPDATE online_client_quotes SET free_days=NULL", [])
            .unwrap();
        c.execute(
            "UPDATE online_client_leases SET reclaim_effective_at=?1,reclaim_requested_at=?2,
            reclaim_mode='notice',reclaim_reason='need_machine'",
            params![now + 22 * HOUR, now],
        )
        .unwrap();
        let reclaim = due(&c, now + 20 * HOUR, None).unwrap().pop().unwrap();
        assert_eq!(reclaim.payload["term"], "reclaim");
        assert_eq!(reclaim.payload["endsAt"], now + 22 * HOUR);
        assert!(!current_tx(&c, now + 20 * HOUR, "buyer", &p).unwrap());
        c.execute(
            "UPDATE online_client_leases SET reclaim_cancelled_at=?1",
            params![now + 20 * HOUR],
        )
        .unwrap();
        assert!(due(&c, now + 20 * HOUR, None).unwrap().is_empty());
    }
}
