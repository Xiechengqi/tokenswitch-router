//! Private Client evidence. A 429 can identify the exhausted subscription
//! windows. Only an authenticated, committed descriptor batch can advance
//! that particular cooldown to a single half-open probe.
use super::{BreakerPhase, RouteBreakerRegistry};
use crate::models::ShareDescriptor;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Instant;

pub(crate) const HEADER: &str = "x-tokenswitch-internal-claude-limit";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    Model,
    Request,
    Shared(Rejection),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub(super) window: &'static str,
    observed: i64,
    binding: [u8; 64],
}

fn valid_tag(tag: &str) -> bool {
    tag.len() == 64
        && tag
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Limit {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        let window = match value.split(':').next()? {
            "model" if value == "model" => return Some(Self::Model),
            "request" if value == "request" => return Some(Self::Request),
            "5h" => "5h",
            "7d" => "7d",
            "both" => "both",
            _ => return None,
        };
        let (_, rest) = value.split_once(':')?;
        let (observed, binding) = rest.split_once(':')?;
        let observed = observed.parse::<i64>().ok()?;
        if observed <= 0 || !valid_tag(binding) {
            return None;
        }
        Some(Self::Shared(Rejection {
            window,
            observed,
            binding: binding.as_bytes().try_into().ok()?,
        }))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Recovery {
    pub(crate) provider_id: String,
    pub(crate) binding: String,
    pub(crate) reset_at_ms: i64,
    pub(crate) queried_at_ms: i64,
    pub(crate) five_hour: bool,
    pub(crate) seven_day: bool,
}

impl Recovery {
    pub(crate) fn valid_for(&self, share: &ShareDescriptor, signed_at: i64) -> bool {
        if !(self.five_hour || self.seven_day)
            || !valid_tag(&self.binding)
            || self.reset_at_ms <= 0
            || self.reset_at_ms >= self.queried_at_ms
            || self.queried_at_ms > signed_at
            || signed_at.saturating_sub(self.reset_at_ms) > 1_800_000
            || !share.support.claude
            || share.bindings.get("claude") != Some(&self.provider_id)
        {
            return false;
        }
        let Some(quota) = share
            .app_providers
            .claude
            .iter()
            .find(|p| {
                p.id == self.provider_id
                    && p.enabled
                    && p.provider_type.as_deref() == Some("claude_oauth")
                    && p.quota_blocked == Some(false)
            })
            .and_then(|p| p.quota.as_ref())
        else {
            return false;
        };
        let healthy = |label: &str| {
            quota.tiers.iter().any(|tier| {
                tier.label == label
                    && tier.scope.as_deref() == Some("account")
                    && (0.0..100.0).contains(&tier.utilization)
            })
        };
        quota.status == "ok"
            && quota.availability.as_deref() == Some("available")
            && quota
                .queried_at
                .is_some_and(|at| at >= self.queried_at_ms && at <= signed_at)
            && (!self.five_hour || healthy("5h"))
            && (!self.seven_day || healthy("1w"))
            && !quota
                .tiers
                .iter()
                .any(|t| matches!(t.label.as_str(), "5h" | "1w") && t.utilization >= 100.0)
    }

    fn covers(&self, rejection: Rejection) -> bool {
        // Both times come from the same Client, even when Router clocks differ.
        self.binding.as_bytes() == rejection.binding
            && rejection.observed < self.reset_at_ms
            && match rejection.window {
                "5h" => self.five_hour,
                "7d" => self.seven_day,
                "both" => self.five_hour && self.seven_day,
                _ => false,
            }
    }
}

impl RouteBreakerRegistry {
    pub(crate) fn recover_claude_limits(&self, recoveries: &HashMap<String, Recovery>) {
        if recoveries.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        for (key, state) in &mut inner.states {
            let Some(rejection) = state.shared_limit else {
                continue;
            };
            let Some(proof) = recoveries.get(&key.target_share_id) else {
                continue;
            };
            if state.phase == BreakerPhase::Open
                && state.probe.is_none()
                && key.route_id.starts_with("target\0")
                && key.route_id.ends_with("\0claude")
                && proof.reset_at_ms > state.last_reset_ms
                && proof.covers(rejection)
            {
                state.last_reset_ms = proof.reset_at_ms;
                state.open_until = Some(now);
                state.phase = BreakerPhase::HalfOpen;
                state.last_touched_at = now;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route_breaker::{BreakerOutcome, ScopedPermit, target_scope};
    use std::time::Duration;

    fn rejection(window: &str, observed: i64) -> BreakerOutcome {
        let Some(Limit::Shared(shared)) =
            Limit::parse(&format!("{window}:{observed}:{}", "a".repeat(64)))
        else {
            panic!()
        };
        BreakerOutcome::RateLimited {
            retry_after: Some(Duration::from_secs(1800)),
            shared: Some(shared),
        }
    }
    fn proof() -> Recovery {
        Recovery {
            provider_id: "p".into(),
            binding: "a".repeat(64),
            reset_at_ms: 200,
            queried_at_ms: 201,
            five_hour: true,
            seven_day: false,
        }
    }

    #[test]
    fn claude_limit_recovery_is_scoped_fenced_and_single_use() {
        let r = RouteBreakerRegistry::new();
        let scope = target_scope("u", "claude");
        let other = target_scope("u", "codex");
        for (key, target, outcome) in [
            (&scope, "s", rejection("5h", 100)),
            (&scope, "t", rejection("5h", 100)),
            (&other, "s", rejection("5h", 100)),
            (&scope, "w", rejection("both", 100)),
            (&scope, "newer", rejection("5h", 201)),
            (
                &scope,
                "auth",
                BreakerOutcome::DefinitiveFailure { retry_after: None },
            ),
        ] {
            r.record(key, target, None, outcome);
        }
        let mut wrong = proof();
        wrong.binding = "b".repeat(64);
        r.recover_claude_limits(&HashMap::from([("s".into(), wrong)]));
        assert!(r.rejects(&scope, "s"));
        let receipts = ["s", "w", "newer", "auth"]
            .map(|s| (s.to_owned(), proof()))
            .into();
        r.recover_claude_limits(&receipts);
        for t in ["w", "t", "newer", "auth"] {
            assert!(r.rejects(&scope, t));
        }
        assert!(r.rejects(&other, "s"));
        let c = r.scoped_cooldown("route", &scope, "s").unwrap();
        assert_eq!(
            (c.reason, c.window, c.remaining_secs, c.rejecting),
            ("rate_limited", Some("5h"), 0, false)
        );
        let ScopedPermit::Allowed {
            guard: Some((_, guard)),
        } = r.acquire_scoped("route", &scope, "s", true)
        else {
            panic!()
        };
        assert!(guard.reset_probe);
        r.recover_claude_limits(&receipts);
        assert!(matches!(
            r.acquire_scoped("other", &scope, "s", true),
            ScopedPermit::Rejected
        ));
        r.record(&scope, "s", Some(guard), rejection("5h", 100));
        r.recover_claude_limits(&receipts);
        assert!(
            r.rejects(&scope, "s"),
            "identical receipt must not undo a failed probe"
        );
        let newer = Recovery {
            reset_at_ms: 300,
            queried_at_ms: 301,
            ..proof()
        };
        r.recover_claude_limits(&HashMap::from([("s".into(), newer)]));
        let ScopedPermit::Allowed {
            guard: Some((_, guard)),
        } = r.acquire_scoped("route", &scope, "s", true)
        else {
            panic!()
        };
        r.record(&scope, "s", Some(guard), BreakerOutcome::Success);
        assert!(r.scoped_cooldown("route", &scope, "s").is_none());
    }

    #[test]
    fn claude_limit_recovery_never_bypasses_an_independent_route_failure() {
        let r = RouteBreakerRegistry::new();
        let scope = target_scope("u", "claude");
        r.record(&scope, "s", None, rejection("7d", 100));
        for _ in 0..3 {
            r.record_failure("route", "s", None);
        }
        let receipt = Recovery {
            seven_day: true,
            ..proof()
        };
        r.recover_claude_limits(&HashMap::from([("s".into(), receipt)]));
        assert!(matches!(
            r.acquire_scoped("route", &scope, "s", true),
            ScopedPermit::Rejected
        ));
        assert_eq!(
            r.scoped_cooldown("route", &scope, "s").unwrap().scope,
            "route"
        );
        assert!(!r.rejects(&scope, "s"));
    }
}
