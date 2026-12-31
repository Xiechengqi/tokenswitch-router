//! Per-observation evidence for accounts with credit packs.
use crate::models::{
    BuddyCreditBoundaryKind, ShareAppProvider, ShareAppProviders, ShareAppRuntimes,
    ShareProviderHealth, ShareUpstreamProvider, ShareUpstreamQuota,
};
use chrono::DateTime;

pub(crate) const REASON: &str = "credits_used_up";

fn exhausted(
    quota: &ShareUpstreamQuota,
    health: Option<&ShareProviderHealth>,
    blocked: Option<bool>,
    now: i64,
) -> bool {
    let Some(health) = health else { return false };
    let recent = now.saturating_sub(2 * 3_600_000)..=now.saturating_add(5 * 60_000);
    blocked != Some(true)
        && quota.status == "ok"
        && quota.queried_at.is_some_and(|at| recent.contains(&at))
        && !health.healthy
        && matches!(health.last_status_code, Some(402 | 429))
        && health
            .last_request_at_ms
            .and_then(|at| i64::try_from(at).ok())
            .is_some_and(|at| recent.contains(&at))
        && quota.unobserved_tiers.is_empty()
        && !quota.tiers.is_empty()
        && quota.tiers.iter().all(|tier| {
            tier.scope.as_deref() == Some("account")
                && tier.unit.as_deref() == Some("credits")
                && tier.model_family.is_none()
                && matches!((tier.used, tier.limit), (Some(used), Some(limit))
                    if used.is_finite() && limit > 0.0 && used >= limit)
        })
}

fn reset(quota: &ShareUpstreamQuota, now: i64) -> Option<&str> {
    quota
        .tiers
        .iter()
        .filter_map(|t| t.buddy_credit_boundary.as_ref())
        .filter(|b| b.kind == BuddyCreditBoundaryKind::Reset)
        .filter_map(|b| Some((DateTime::parse_from_rfc3339(&b.at).ok()?, b.at.as_str())))
        .filter(|(at, _)| at.timestamp_millis() > now)
        .min_by_key(|(at, _)| *at)
        .map(|(_, raw)| raw)
}

fn runtimes(r: &mut ShareAppRuntimes) -> impl Iterator<Item = &mut ShareUpstreamProvider> {
    [
        &mut r.claude,
        &mut r.codex,
        &mut r.gemini,
        &mut r.kiro,
        &mut r.cursor,
        &mut r.antigravity,
        &mut r.copilot,
    ]
    .into_iter()
    .flatten()
}

fn providers(p: &mut ShareAppProviders) -> impl Iterator<Item = &mut ShareAppProvider> {
    p.claude.iter_mut().chain(&mut p.codex).chain(&mut p.gemini)
}

pub(crate) fn apply(apps: &mut ShareAppRuntimes, bound: &mut ShareAppProviders, now: i64) {
    let mark = |q: &mut Option<ShareUpstreamQuota>,
                health: &Option<ShareProviderHealth>,
                blocked: &mut Option<bool>| {
        let Some(q) = q else { return };
        if exhausted(q, health.as_ref(), *blocked, now) {
            *blocked = Some(true);
            q.availability = Some("quota_exhausted".into());
            q.blocked_scope = Some("account".into());
            q.blocked_reason = Some(REASON.into());
            q.blocked_until = reset(q, now).map(str::to_owned);
        }
    };
    for r in runtimes(apps) {
        mark(&mut r.quota, &r.health, &mut r.quota_blocked);
    }
    for p in providers(bound) {
        mark(&mut p.quota, &p.health, &mut p.quota_blocked);
    }
}

pub(crate) fn inferred(blocked: Option<bool>, reason: Option<&str>) -> bool {
    blocked == Some(true) && reason == Some(REASON)
}

pub(crate) fn clear_inferred(blocked: &mut Option<bool>, quota: &mut Option<ShareUpstreamQuota>) {
    if let Some(q) = quota
        && inferred(*blocked, q.blocked_reason.as_deref())
    {
        *blocked = None;
        q.availability = None;
        q.blocked_reason = None;
        q.blocked_scope = None;
        q.blocked_until = None;
    }
}

// A sparse refresh may reuse the binding and its measurements for display.
pub(crate) fn forget_cached(providers_snapshot: &mut ShareAppProviders) {
    for p in providers(providers_snapshot) {
        clear_inferred(&mut p.quota_blocked, &mut p.quota);
    }
}

// Gateway and catalog filters still use the Client's own availability signal.
pub(crate) fn for_requests(apps: &mut ShareAppRuntimes) {
    for r in runtimes(apps) {
        clear_inferred(&mut r.quota_blocked, &mut r.quota);
    }
}

#[cfg(test)]
pub(crate) fn sample(now: i64) -> crate::models::ShareUpstreamProvider {
    use serde_json::json;
    let tier = |label, amount, kind, at| {
        json!({
            "label":label, "scope":"account", "unit":"credits", "source":"codebuddy_billing_resource_v2",
            "used":amount, "limit":amount, "utilization":100, "resetsAt":at,
            "buddyCreditBoundary":{"kind":kind,"at":at}
        })
    };
    serde_json::from_value(json!({
        "app":"codex","kind":"official_oauth","providerType":"codebuddy_oauth",
        "quotaBlocked":false,"available":false,"quotaPercent":100,
        "quota":{"status":"ok","queriedAt":now,"availability":"available","tiers":[
            tier("Free",100,"reset","2027-01-01T00:00:00+08:00"),
            tier("Gift",375,"cycle_end","2026-12-31T15:00:00Z")
        ]},
        "health":{"healthy":false,"lastStatusCode":429,"lastRequestAtMs":now,
            "requests":10045,"successes":9915,"failures":130}
    }))
    .unwrap()
}

#[cfg(test)]
pub(crate) fn spent(now: i64) -> crate::models::ShareAppRuntimes {
    use crate::models::{ShareAppProviders, ShareAppRuntimes};
    let mut apps = ShareAppRuntimes {
        codex: Some(sample(now)),
        ..Default::default()
    };
    apply(&mut apps, &mut ShareAppProviders::default(), now);
    apps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ShareUpstreamProvider, ShareUpstreamQuotaTierHint};

    fn now() -> i64 {
        DateTime::parse_from_rfc3339("2026-12-31T12:13:00Z")
            .unwrap()
            .timestamp_millis()
    }

    fn check(r: &ShareUpstreamProvider) -> bool {
        exhausted(
            r.quota.as_ref().unwrap(),
            r.health.as_ref(),
            r.quota_blocked,
            now(),
        )
    }

    #[test]
    fn project_only_the_observed_app_and_leave_client_blocks_intact() {
        let mut apps = spent(now());
        let r = apps.codex.as_ref().unwrap();
        assert_eq!((r.quota_blocked, r.available), (Some(true), Some(false)));
        let q = r.quota.as_ref().unwrap();
        assert_eq!(q.availability.as_deref(), Some("quota_exhausted"));
        assert_eq!(q.blocked_reason.as_deref(), Some("credits_used_up"));
        assert_eq!(q.blocked_scope.as_deref(), Some("account"));
        assert_eq!(
            q.blocked_until.as_deref(),
            Some("2027-01-01T00:00:00+08:00")
        );

        let mut gift = sample(now());
        gift.quota.as_mut().unwrap().tiers.remove(0);
        apps.codex = Some(gift);
        let mut other = sample(now());
        other.app = "claude".into();
        other.health = None;
        apps.claude = Some(other);
        let mut client = sample(now());
        client.quota_blocked = Some(true);
        client.quota.as_mut().unwrap().blocked_reason = Some("original".into());
        apps.gemini = Some(client);
        let original = serde_json::to_value(&apps.gemini).unwrap();
        apply(&mut apps, &mut Default::default(), now());
        assert_eq!(serde_json::to_value(&apps.gemini).unwrap(), original);
        assert_eq!(apps.claude.unwrap().quota_blocked, Some(false));
        let gift = apps.codex.unwrap();
        assert_eq!(gift.quota_blocked, Some(true));
        assert!(gift.quota.unwrap().blocked_until.is_none());
    }

    #[test]
    fn both_packs_spent_and_the_last_request_refused() {
        let mut r = sample(now());
        assert!(check(&r));
        let q = r.quota.as_ref().unwrap();
        assert_eq!(reset(q, now()), Some("2027-01-01T00:00:00+08:00"));
        r.health.as_mut().unwrap().last_status_code = Some(402);
        r.quota.as_mut().unwrap().tiers[0].utilization = 0.0;
        r.quota.as_mut().unwrap().tiers[0].used = Some(101.0);
        assert!(check(&r));
        r.quota_blocked = Some(true);
        assert!(!check(&r));
    }

    #[test]
    fn only_the_first_future_reset_counts() {
        let mut q = sample(now()).quota.unwrap();
        q.tiers[1].buddy_credit_boundary.as_mut().unwrap().kind = BuddyCreditBoundaryKind::Reset;
        assert_eq!(reset(&q, now()), Some("2026-12-31T15:00:00Z"));
        q.tiers.reverse();
        assert_eq!(reset(&q, now()), Some("2026-12-31T15:00:00Z"));
        q.tiers.remove(1);
        assert_eq!(reset(&q, now() + 3 * 3_600_000), None);
        for kind in [
            BuddyCreditBoundaryKind::CycleEnd,
            BuddyCreditBoundaryKind::EstimatedReset,
        ] {
            q.tiers[0].buddy_credit_boundary.as_mut().unwrap().kind = kind;
            assert_eq!(reset(&q, now()), None);
        }
    }

    #[test]
    fn partial_or_ambiguous_credits_never_block() {
        let mut r = sample(now());
        let full = r.quota.as_ref().unwrap().tiers[0].clone();
        let mut left = full.clone();
        left.used = Some(26.0);
        r.quota.as_mut().unwrap().tiers = [vec![full; 26], vec![left; 7]].concat();
        assert!(!check(&r));
        r.health.as_mut().unwrap().last_status_code = Some(200);
        r.health.as_mut().unwrap().healthy = true;
        let mut apps = ShareAppRuntimes {
            codex: Some(r),
            ..Default::default()
        };
        let before = serde_json::to_value(&apps).unwrap();
        apply(&mut apps, &mut Default::default(), now());
        assert_eq!(serde_json::to_value(&apps).unwrap(), before);
        let cases: &[fn(&mut ShareUpstreamQuota)] = &[
            |q| q.tiers[1].used = Some(100.0),
            |q| q.tiers[0].used = None,
            |q| q.tiers[0].limit = None,
            |q| q.tiers[0].limit = Some(0.0),
            |q| q.tiers[0].used = Some(f64::INFINITY),
            |q| q.tiers[0].unit = Some("percent".into()),
            |q| q.tiers[0].scope = None,
            |q| q.tiers[0].model_family = Some("one".into()),
            |q| q.tiers.clear(),
            |q| {
                q.unobserved_tiers
                    .push(ShareUpstreamQuotaTierHint::default())
            },
            |q| q.status = "error".into(),
            |q| q.queried_at = None,
            |q| q.queried_at = Some(now() - 7_200_001),
            |q| q.queried_at = Some(now() + 300_001),
        ];
        for (i, change) in cases.iter().enumerate() {
            let mut r = sample(now());
            change(r.quota.as_mut().unwrap());
            assert!(!check(&r), "case {i}");
        }
        assert!(check(&sample(now() - 7_200_000)));
        let mut r = sample(now());
        r.quota.as_mut().unwrap().queried_at = Some(now() + 300_000);
        assert!(check(&r));
    }

    #[test]
    fn a_recent_failed_request_is_required() {
        let mut r = sample(now());
        r.health = None;
        assert!(!check(&r));
        for status in [Some(200), Some(502), None] {
            let mut r = sample(now());
            r.health.as_mut().unwrap().last_status_code = status;
            assert!(!check(&r));
        }
        for time in [None, Some((now() - 7_200_001) as u128), Some(u128::MAX)] {
            let mut r = sample(now());
            r.health.as_mut().unwrap().last_request_at_ms = time;
            assert!(!check(&r));
        }
        let mut r = sample(now());
        r.health.as_mut().unwrap().healthy = true;
        assert!(!check(&r));
    }
}
