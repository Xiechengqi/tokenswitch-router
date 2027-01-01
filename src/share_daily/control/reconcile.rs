//! Compare the Client's last Share snapshot with the access already paid for.
//! One page keeps all buyers and former buyers of a Share together.
use super::*;
use crate::models::{ShareGrantManager, ShareUserGrant};

// At most 100 buyers per Share, then yield the store connection.
const PAGE: i64 = 100;
const GRACE: i64 = 2 * MINUTE_MS;
const LOOKBACK: i64 = 60 * DAY_MS;

// Seek active subscriptions by Share. For ended subscriptions go in the
// other direction: only look up entitlements actually present on the Client.
// The final row advances the cursor even if every subscription was skipped.
const CHECK: &str = "
WITH page AS MATERIALIZED (
    SELECT DISTINCT share_id FROM share_daily_subscriptions INDEXED BY idx_share_daily_sub_share
    WHERE share_id>?1 ORDER BY share_id LIMIT ?4
), eligible AS MATERIALIZED (
    SELECT h.share_id,h.installation_id,h.parallel_limit,h.user_grants_json AS grants,
           julianday(h.updated_at) AS synced,d.whole AS supports_whole
    FROM page p CROSS JOIN shares h ON h.share_id=p.share_id
    CROSS JOIN share_daily_clients d ON d.installation_id=h.installation_id
    CROSS JOIN installations i ON i.id=h.installation_id
    WHERE h.share_status='active' AND i.lifecycle='active'
      AND julianday(i.last_seen_at) BETWEEN julianday(?2) AND julianday(?3)
      AND julianday(h.updated_at)<=julianday(?3)
      AND json_valid(h.user_grants_json) AND json_type(h.user_grants_json)='object'
), targets AS (
    SELECT p.share_id,p.installation_id,p.parallel_limit,p.synced,p.supports_whole,
           live.rowid AS sid,p.grants -> ('$.' || json_quote(live.buyer_email)) AS snapshot
    FROM eligible p CROSS JOIN share_daily_subscriptions live INDEXED BY idx_share_daily_sub_share
      ON live.share_id=p.share_id AND live.status='active'
    UNION ALL
    SELECT p.share_id,p.installation_id,p.parallel_limit,p.synced,p.supports_whole,
           old.rowid,g.value
    FROM eligible p CROSS JOIN json_each(p.grants) g
    CROSS JOIN share_daily_subscriptions old ON old.entitlement_id=g.value->>'entitlementId'
    WHERE g.type='object' AND g.value->>'active'=1 AND old.status='ended'
      AND old.share_id=p.share_id AND old.buyer_email=g.key AND old.ended_ms BETWEEN ?5 AND ?6
)
SELECT s.id,s.share_id,s.entitlement_id,s.buyer_email,s.status,s.whole,s.kind='trial',
       s.trial_ends_ms,s.current_daily_usd,k.trial_usd_micros,k.max_parallel,t.parallel_limit,
       t.snapshot,CASE WHEN a.action='revoke' AND s.status='active' THEN (
           SELECT policy_json FROM share_control_operations last_grant
           WHERE subscription_id=s.id AND action='upsert' AND status='applied'
           ORDER BY share_sequence DESC LIMIT 1
       ) ELSE a.policy_json END,prior.id
FROM targets t CROSS JOIN share_daily_subscriptions s ON s.rowid=t.sid
CROSS JOIN share_daily_policy k ON k.id=1
CROSS JOIN share_control_operations a ON a.id=(
    SELECT id FROM (
        SELECT id,share_sequence FROM share_control_operations up INDEXED BY idx_share_control_subscription_action_sequence
        WHERE up.subscription_id=s.id AND up.action='upsert' AND up.status='applied'
        UNION ALL
        SELECT id,share_sequence FROM share_control_operations rev INDEXED BY idx_share_control_subscription_action_sequence
        WHERE rev.subscription_id=s.id AND rev.action='revoke' AND rev.status='applied'
        ORDER BY share_sequence DESC LIMIT 1))
LEFT JOIN share_daily_subscriptions prior ON s.status='active' AND t.snapshot->>'active'=1
    AND prior.entitlement_id=t.snapshot->>'entitlementId' AND prior.status='ended'
    AND prior.share_id=s.share_id AND prior.buyer_email=s.buyer_email
WHERE s.installation_id=t.installation_id AND s.whole<=t.supports_whole
  AND (s.status='ended' OR (s.kind='trial' AND s.trial_ends_ms>?6)
       OR (s.kind='paid' AND s.period_first_day+s.period_days>?7))
  AND a.product='daily' AND round((t.synced-julianday(coalesce(a.applied_at,a.updated_at)))*86400000)>=?8
  AND NOT EXISTS(SELECT 1 FROM share_daily_operations o INDEXED BY idx_share_daily_operation_open
      WHERE o.subscription_id=s.id AND o.handled=0)
  AND NOT EXISTS(SELECT 1 FROM share_daily_lots l INDEXED BY uq_share_daily_open_lot
      WHERE l.subscription_id=s.id AND l.status IN ('scheduled','pending'))
  AND NOT EXISTS(SELECT 1 FROM share_control_operations busy INDEXED BY idx_share_control_subscription_action_sequence
      WHERE busy.subscription_id=s.id AND busy.status IN ('pending','dispatched'))
  AND NOT EXISTS(SELECT 1 FROM share_daily_events e WHERE e.subject=s.id
      AND e.kind='grant_reconciled' AND e.created_ms>?9)
UNION ALL SELECT max(share_id),NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL
FROM page HAVING count(*)=?4";

fn arguments(after: &str, ts: i64) -> Result<crate::db::ParamsList> {
    Ok(params![
        after,
        time(ts - crate::notifications::MIN_OFFLINE_ALERT_SECS * 1000)?,
        time(ts)?,
        PAGE,
        ts - LOOKBACK,
        ts,
        day_of(ts),
        GRACE,
        ts - HEAL_MS
    ])
}

struct Repair {
    recipient: Recipient,
    grant: Option<ShareUserPolicy>,
    reason: &'static str,
}

fn compare(
    recipient: Recipient,
    ended: bool,
    mut limits: Limits,
    snapshot: Option<&str>,
    applied: Option<&str>,
) -> Option<Repair> {
    // A malformed/legacy row is not evidence of a missing grant.
    let grant = snapshot
        .map(serde_json::from_str::<ShareUserGrant>)
        .transpose()
        .ok()?;
    if let Some(g) = &grant
        && (!g.email.eq_ignore_ascii_case(&recipient.email)
            || g.pending_value_quota.is_some()
            || (g.active && g.manager != ShareGrantManager::RouterShareMarket))
    {
        return None;
    }
    let matches = |g: &ShareUserGrant| g.entitlement_id.as_deref() == Some(&recipient.entitlement);
    if ended {
        let g = grant.as_ref()?;
        return (g.active && matches(g)).then_some(Repair {
            recipient,
            grant: None,
            reason: "stale",
        });
    }

    // Reuse the negotiated tariff and operations. A change to the site's
    // trial offer cannot raise the cap of an already running trial.
    let prior = serde_json::from_str::<ShareUserPolicy>(applied?).ok()?;
    let tariff = if limits.whole {
        TARIFF_POLICY
    } else {
        let quota = prior.value_quota.as_ref()?;
        if limits.trial {
            limits.trial_micros = limits
                .trial_micros
                .min(quota.limit_usd_micros.parse().ok()?);
        }
        &quota.tariff_policy_id
    };
    let expected = limits.terms(tariff, prior.allowed_operations);
    let reason = match grant {
        None => "missing",
        Some(g) if !g.active => "inactive",
        Some(g) if !matches(&g) => "missing",
        Some(g) => {
            let actual = &g.policy;
            if !limits.whole && (actual.value_quota.is_none() || !actual.daily_quota) {
                return None;
            }
            // The Client supplies anchors and materializes the original
            // trial's relative expiry on its own clock.
            if actual.parallel_limit == expected.parallel_limit
                && actual.value_quota == expected.value_quota
                && actual.token_period == expected.token_period
                && actual.daily_quota == expected.daily_quota
                && actual.expires_at.is_some() == limits.trial
            {
                return None;
            }
            "quota"
        }
    };
    Some(Repair {
        recipient,
        grant: Some(expected),
        reason,
    })
}

/// The worker holds the store connection from the read through enqueue. A
/// revoke must precede any new grant to the same email in the Share queue.
pub(in crate::share_daily) fn page(c: &Connection, ts: i64, after: &str) -> Result<Option<String>> {
    let mut next = None;
    let work = rows(c, CHECK, arguments(after, ts)?, |r| {
        let Some(share) = r.get(1)? else {
            next = r.get(0)?;
            return Ok(None);
        };
        let prior: Option<String> = r.get(14)?;
        Ok(compare(
            Recipient {
                id: r.get(0)?,
                share,
                entitlement: r.get(2)?,
                email: r.get(3)?,
            },
            r.get::<_, String>(4)? == "ended",
            Limits {
                whole: r.get(5)?,
                trial: r.get(6)?,
                trial_ends: r.get(7)?,
                daily: r.get(8)?,
                trial_micros: r.get(9)?,
                max_parallel: r.get(10)?,
                share_limit: r.get(11)?,
            },
            r.get::<_, Option<String>>(12)?.as_deref(),
            r.get::<_, Option<String>>(13)?.as_deref(),
        )
        .map(|repair| (repair, prior)))
    })?;
    let mut repairs: Vec<_> = work.into_iter().flatten().collect();
    repairs.sort_by_key(|(item, _)| item.grant.is_some());
    let mut revoked = std::collections::HashSet::new();
    for (item, prior) in repairs {
        // A stale grant may itself be in flight or cooling down. Do not
        // send a replacement ahead of its revocation.
        if prior.is_some_and(|id| !revoked.contains(&id)) {
            continue;
        }
        let purpose = if item.grant.is_some() {
            Purpose::Restore
        } else {
            Purpose::Revoke
        };
        let id = item.recipient.id.clone();
        let result = atomic(c, |c| {
            let operation = enqueue(c, item.recipient, purpose, None, item.grant, ts)?;
            event(
                c,
                &id,
                ROUTER,
                "grant_reconciled",
                json!({
                    "operationId": operation, "purpose": purpose.name(), "reason": item.reason,
                }),
                ts,
            )
        });
        if let Err(error) = result {
            tracing::error!(id, %error, "daily grant repair deferred");
        } else if purpose == Purpose::Revoke {
            revoked.insert(id);
        }
    }
    Ok(next)
}

#[test]
fn reconciliation_seeks_shares_grants_and_pending_work_by_key() {
    let c = crate::test_support::database().unwrap();
    let plan = rows(
        &c,
        &format!("EXPLAIN QUERY PLAN {CHECK}"),
        arguments("", now()).unwrap(),
        |r| r.get::<_, String>(3),
    )
    .unwrap()
    .join("\n");
    assert!(!plan.contains("TEMP B-TREE"), "{plan}");
    for lookup in [
        "idx_share_daily_sub_share (share_id>?)",
        "SEARCH h ",
        "SEARCH live ",
        "SEARCH old ",
        "SEARCH up ",
        "SEARCH rev ",
        "SEARCH busy ",
        "idx_share_daily_operation_open",
        "uq_share_daily_open_lot",
        "idx_share_daily_event_subject",
    ] {
        assert!(plan.contains(lookup), "missing {lookup}\n{plan}");
    }
}
