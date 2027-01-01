//! Paid, non-exclusive daily grants already decoded by the Share ACL.
use super::*;
use crate::models::{ShareGrantManager, ShareUserGrant};
use std::{collections::BTreeMap, sync::LazyLock};
use tokio::sync::watch;

#[derive(Debug)]
pub(crate) struct Grant {
    pub entitlement: String,
    pub daily: i64,
    pub limit: usize,
}

pub(crate) enum Admission {
    Immediate,
    Ordinary,
    Daily(Grant),
}

// A single daily buyer or a trial has no shared grant. Keep their original
// admission without another ACL read or treating them as an ordinary caller.
pub(crate) fn admission(grants: &BTreeMap<String, ShareUserGrant>, email: &str) -> Admission {
    if grants
        .get(email)
        .is_some_and(|g| g.policy.daily_quota && g.manager == ShareGrantManager::RouterShareMarket)
    {
        shared_grant(grants, email).map_or(Admission::Immediate, Admission::Daily)
    } else {
        Admission::Ordinary
    }
}

fn paid(g: &ShareUserGrant) -> bool {
    g.active
        && g.role == "shareto"
        && g.policy.expires_at.is_none_or(|until| until > now())
        && g.manager == ShareGrantManager::RouterShareMarket
        && g.policy.daily_quota
        && g.policy.token_period == ShareTokenPeriod::Day
}

pub(crate) fn shared_grant(
    grants: &BTreeMap<String, ShareUserGrant>,
    email: &str,
) -> Option<Grant> {
    if grants.len() < 2 {
        return None;
    }
    let g = grants.get(email).filter(|g| paid(g))?;
    if !grants
        .iter()
        .any(|(key, other)| key != email && paid(other))
    {
        return None;
    }
    let daily = g
        .policy
        .value_quota
        .as_ref()?
        .limit_usd_micros
        .parse::<i64>()
        .ok()?
        / 1_000_000;
    (daily > 0).then_some(Grant {
        entitlement: g.entitlement_id.clone()?,
        daily,
        limit: g.policy.parallel_limit? as usize,
    })
}

pub(crate) fn portion(total: i64, daily: i64, sum: i64, cap: i64) -> i64 {
    ((i128::from(total) * i128::from(daily) / i128::from(sum.max(1)))
        .max(1)
        .min(i128::from(cap))) as i64
}

// A revoke can precede the Client's ACL update. Wake waiters even if no
// request finishes. They read the committed state under the store lock.
pub(crate) static REVOKED: LazyLock<watch::Sender<()>> = LazyLock::new(|| watch::channel(()).0);

pub(crate) fn remaining(c: &Connection, entitlement: &str, ts: i64) -> Result<Option<u64>> {
    let end = c.query_row(
        "SELECT period_first_day+period_days FROM share_daily_subscriptions
         WHERE entitlement_id=?1 AND period_first_day<=?2 AND status='active' AND kind='paid' AND whole=0 AND current_daily_usd>0",
        params![entitlement, day_of(ts)], |r| r.get::<_, Option<i64>>(0),
    ).optional()?.flatten();
    Ok(end
        // Active past its end: the worker renews or closes it within seconds.
        // Ask again until it has, as a running grant still serves requests.
        .map(|end| (end * DAY_MS - ts).max(1000) as u64))
}

pub(super) fn minimum(share: Option<i64>, cap: Option<i64>, daily: i64, sold: i64) -> Option<i64> {
    let cap = cap?;
    Some(
        share
            .filter(|n| *n > 0)
            .map_or(cap, |n| portion(n, daily, sold, cap)),
    )
}

// One event per affected subscription per worker pass, never a write on
// admission. Keep the seconds of misses for the seller's rolling 24 hours.
#[derive(Default, serde::Deserialize, Serialize)]
struct Counts {
    queued: u64,
    longest_ms: u64,
    misses: BTreeMap<i64, u64>,
    /// Not started because of the buyer's own limit. The seller cannot fix it.
    #[serde(default)]
    own: u64,
}

impl Counts {
    fn add(&mut self, other: &Self) {
        self.queued += other.queued;
        self.own += other.own;
        self.longest_ms = self.longest_ms.max(other.longest_ms);
        for (&second, &n) in &other.misses {
            *self.misses.entry(second).or_default() += n;
        }
    }
}

type Batch = BTreeMap<(String, String), Counts>;
static PENDING: LazyLock<std::sync::Mutex<Batch>> = LazyLock::new(Default::default);

fn pending() -> std::sync::MutexGuard<'static, Batch> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

fn subject(share: &str, day: i64) -> String {
    format!("daily-queue:{share}:{day}")
}

pub(crate) fn record(
    share: &str,
    entitlement: &str,
    waited: bool,
    ms: u64,
    missed: bool,
    personal: bool,
) {
    // A wait nobody can feel is not worth a line on the card.
    let waited = waited && ms >= 1000;
    if !waited && !missed {
        return;
    }
    let ts = now();
    let mut batch = pending();
    let counts = batch
        .entry((subject(share, day_of(ts)), entitlement.to_owned()))
        .or_default();
    if waited {
        counts.queued += 1;
        counts.longest_ms = counts.longest_ms.max(ms);
    }
    if missed {
        if personal {
            counts.own += 1
        } else {
            *counts.misses.entry(ts / 1000).or_default() += 1;
        }
    }
}

pub(crate) fn flush(c: &Connection, ts: i64) {
    let batch = std::mem::take(&mut *pending());
    if batch.is_empty() {
        return;
    }
    if let Err(error) = atomic(c, |c| {
        for ((key, entitlement), counts) in &batch {
            event(c, key, entitlement, "concurrency", json!(counts), ts)?;
        }
        Ok(())
    }) {
        tracing::warn!(%error, "daily queue statistics deferred");
        let mut pending = pending();
        for (key, counts) in batch {
            pending.entry(key).or_default().add(&counts);
        }
    }
}

fn counts(c: &Connection, share: &str, day: i64, entitlement: Option<&str>) -> Result<Counts> {
    let key = subject(share, day);
    let mut total = Counts::default();
    for (actor, raw) in c.batch_rows(
        By::Share,
        "SELECT e.actor,e.detail_json,k.value FROM json_each(?1) k JOIN share_daily_events e
         ON e.subject='daily-queue:'||k.value||':'||?2",
        params![share, day],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )? {
        if entitlement.is_some_and(|id| id != actor) {
            continue;
        }
        let part = serde_json::from_str(&raw)
            .map_err(|e| AppError::Internal(format!("daily queue counts: {e}")))?;
        total.add(&part);
    }
    for ((subject, actor), part) in pending().iter() {
        if *subject == key && entitlement.is_none_or(|id| id == actor) {
            total.add(part);
        }
    }
    Ok(total)
}

pub(super) fn today(c: &Connection, s: &Sub, day: i64) -> Result<Value> {
    let total = counts(c, &s.share, day, Some(&s.entitlement))?;
    let missed = total.misses.values().sum::<u64>() + total.own;
    Ok(if total.queued + missed == 0 {
        Value::Null
    } else {
        json!({"queued":total.queued, "longestMs":total.longest_ms, "missed":missed})
    })
}

pub(super) fn pressure(
    c: &Connection,
    share: &str,
    limit: Option<i64>,
    parts: &[i64],
    ts: i64,
) -> Result<Value> {
    let mut missed = 0u64;
    for day in [day_of(ts) - 1, day_of(ts)] {
        missed += counts(c, share, day, None)?
            .misses
            .range((ts - DAY_MS) / 1000 + 1..)
            .map(|(_, n)| n)
            .sum::<u64>();
    }
    if missed == 0 {
        return Ok(Value::Null);
    }
    let max = policy(c)?.max_parallel;
    let sold: i64 = parts
        .iter()
        .filter(|n| **n > 0)
        .map(|n| parallel(*n, max, limit))
        .sum();
    Ok(json!({"missed":missed, "sold":sold, "total":limit.filter(|v| *v > 0)}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trials_whole_rentals_and_a_single_paid_grant_skip_the_queue() {
        let buyer = ShareUserGrant {
            active: true,
            email: "a".into(),
            role: "shareto".into(),
            manager: ShareGrantManager::RouterShareMarket,
            entitlement_id: Some("ent".into()),
            policy: ShareUserPolicy {
                token_period: ShareTokenPeriod::Day,
                daily_quota: true,
                parallel_limit: Some(5),
                value_quota: Some(crate::share_value_pricing::ValueQuota {
                    limit_usd_micros: "30000000".into(),
                    tariff_policy_id: crate::share_value_pricing::TARIFF_POLICY.into(),
                    unpriced_usage: Default::default(),
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut grants = BTreeMap::from([("a".to_owned(), buyer.clone())]);
        assert!(shared_grant(&grants, "a").is_none());
        let mut other = buyer;
        other.email = "b".into();
        other.entitlement_id = Some("ent-b".into());
        grants.insert("b".into(), other);
        let paid = shared_grant(&grants, "a").unwrap();
        assert_eq!((paid.daily, paid.limit), (30, 5));
        grants.get_mut("b").unwrap().policy.token_period = ShareTokenPeriod::Lifetime;
        assert!(shared_grant(&grants, "a").is_none());
        assert!(shared_grant(&grants, "b").is_none());
        grants.get_mut("b").unwrap().policy = ShareUserPolicy::default();
        assert!(shared_grant(&grants, "a").is_none());
    }

    #[test]
    fn the_full_share_estimate_has_a_floor_and_a_ceiling() {
        assert_eq!(minimum(Some(12), Some(7), 60, 240), Some(3));
        assert_eq!(minimum(Some(6), Some(5), 30, 360), Some(1));
        assert_eq!(minimum(Some(12), Some(5), 30, 30), Some(5));
        assert_eq!(minimum(Some(-1), Some(5), 30, 360), Some(5));
    }
}
