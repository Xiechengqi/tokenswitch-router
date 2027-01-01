//! Process-local evidence from actual email submissions across all senders.
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reason {
    Credentials,
    Domain,
    Quota,
    Unreachable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Accepted,
    Failed(Reason),
    Ignored,
}

impl Outcome {
    pub(crate) fn rejected(status: u16, name: &str) -> Self {
        use Reason::*;
        match (status, name) {
            (401, _)
            | (
                403,
                "restricted_api_key" | "suspended_api_key" | "invalid_api_key"
                | "invalid_permission",
            ) => Self::Failed(Credentials),
            (403, "validation_error") | (422, "invalid_from_address") => Self::Failed(Domain),
            (429, "daily_quota_exceeded" | "monthly_quota_exceeded") => Self::Failed(Quota),
            (500..=599, _) => Self::Failed(Unreachable),
            _ => Self::Ignored,
        }
    }

    pub(crate) fn login_error(error: &resend_rs::Error) -> Self {
        match error {
            resend_rs::Error::Resend(e) => Self::rejected(e.status_code, &e.name),
            // resend-rs 0.15 discards the error name on HTTP 429.
            resend_rs::Error::RateLimit { .. } => Self::Ignored,
            resend_rs::Error::Http(e) if e.is_builder() => Self::Ignored,
            resend_rs::Error::Http(_) | resend_rs::Error::Parse(_) => {
                Self::Failed(Reason::Unreachable)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EmailHealth {
    pub failing_since: Option<DateTime<Utc>>,
    pub consecutive_failures: u64,
    pub last_accepted_at: Option<DateTime<Utc>>,
    pub reason: Option<Reason>,
    #[serde(skip)]
    last_failed_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub firing: bool,
    #[serde(skip)]
    resumed: bool,
}

impl EmailHealth {
    pub(crate) fn observe(&mut self, outcome: Outcome, now: DateTime<Utc>) {
        match outcome {
            Outcome::Ignored => {}
            Outcome::Accepted => {
                *self = Self {
                    last_accepted_at: Some(now),
                    ..Self::default()
                }
            }
            Outcome::Failed(reason) => {
                let since = *self.failing_since.get_or_insert(now);
                self.last_failed_at = Some(now);
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                self.reason = Some(reason);
                // Once open, even a change in failure category cannot close the alert.
                self.firing |= (self.consecutive_failures >= 2
                    && matches!(reason, Reason::Credentials | Reason::Domain))
                    || (self.consecutive_failures >= 3 && now - since >= Duration::minutes(5));
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct PlatformEmail {
    health: Mutex<EmailHealth>,
    // Only login codes and explicit email tests count toward site setup.
    setup: Mutex<Option<Outcome>>,
    unconfigured: bool,
    #[cfg(test)]
    mock_endpoint: Option<String>,
}

impl PlatformEmail {
    pub(crate) fn new(configured: bool) -> Self {
        Self {
            unconfigured: !configured,
            ..Self::default()
        }
    }

    pub(crate) fn record(&self, outcome: Outcome) {
        if let Ok(mut health) = self.health.lock() {
            health.observe(outcome, Utc::now());
        }
    }

    pub(crate) fn record_login<T>(&self, result: &Result<T, resend_rs::Error>) -> Outcome {
        let outcome = match result {
            Ok(_) => Outcome::Accepted,
            Err(error) => Outcome::login_error(error),
        };
        self.record_setup(outcome);
        outcome
    }

    pub(crate) fn record_setup(&self, outcome: Outcome) {
        if let Ok(mut latest) = self.setup.lock() {
            *latest = Some(outcome);
        }
        self.record(outcome);
    }

    pub(crate) fn setup_result(&self) -> Option<Outcome> {
        self.setup.lock().ok().and_then(|latest| *latest)
    }

    /// Continue the streak of an alert that a restart left open. `firing` stays
    /// false: a restart is no evidence, so the next result decides.
    pub(crate) fn resume(&self, details: &serde_json::Value) {
        let since = details["since"]
            .as_i64()
            .and_then(|at| DateTime::from_timestamp(at, 0));
        let (Some(since), Some(count), Ok(reason)) = (
            since,
            details["count"].as_u64(),
            Reason::deserialize(&details["reason"]),
        ) else {
            return;
        };
        if let Ok(mut health) = self.health.lock()
            && health.failing_since.is_none()
            && health.last_accepted_at.is_none()
        {
            health.failing_since = Some(since);
            health.consecutive_failures = count;
            health.reason = Some(reason);
            health.resumed = true;
        }
    }

    /// After a restart the notice stays until an email is accepted: one new
    /// failure may not be enough for `firing`, but it is no recovery either.
    /// An old incident can outlive the sender configuration.
    pub(crate) fn down(&self) -> bool {
        let health = self.snapshot();
        !self.unconfigured && (health.firing || health.resumed)
    }

    pub(crate) fn snapshot(&self) -> EmailHealth {
        self.health.lock().map(|health| *health).unwrap_or_default()
    }

    pub(crate) fn endpoint(&self) -> &str {
        #[cfg(test)]
        if let Some(endpoint) = &self.mock_endpoint {
            return endpoint;
        }
        "https://api.resend.com/emails"
    }

    #[cfg(test)]
    pub(crate) fn mock(endpoint: &str) -> Self {
        assert!(endpoint.starts_with("http://127.0.0.1:"));
        Self {
            mock_endpoint: Some(endpoint.into()),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Outcome::{Accepted, Failed, Ignored};
    use Reason::*;

    #[test]
    fn down_tracks_confirmed_failures_until_acceptance() {
        let email = PlatformEmail::default();
        let at = DateTime::from_timestamp(1_780_000_000, 0).unwrap();
        let observe = |outcome| email.health.lock().unwrap().observe(outcome, at);
        assert!(!email.down());
        observe(Failed(Credentials));
        assert!(!email.down());
        observe(Failed(Credentials));
        assert!(email.down());
        observe(Ignored);
        assert!(email.down());
        observe(Accepted);
        assert!(!email.down());
    }

    #[test]
    fn resumed_notice_waits_for_evidence_without_firing_or_changing_health_json() {
        let at = DateTime::from_timestamp(1_780_000_000, 0).unwrap();
        let details =
            serde_json::json!({"since":at.timestamp(), "count":2, "reason":"credentials"});
        let email = PlatformEmail::default();
        email.resume(&details);
        assert!(email.down());
        assert!(!email.snapshot().firing);
        assert_eq!(
            serde_json::json!(email.snapshot()),
            serde_json::json!({"failingSince":at, "consecutiveFailures":2,
                "lastAcceptedAt":null, "reason":"credentials"})
        );
        email.health.lock().unwrap().observe(Ignored, at);
        assert!(email.down());
        email
            .health
            .lock()
            .unwrap()
            .observe(Failed(Unreachable), at);
        assert!(email.down() && !email.snapshot().firing);
        email.health.lock().unwrap().observe(Accepted, at);
        assert!(!email.down());
        email.resume(&details);
        assert!(!email.down());

        let disabled = PlatformEmail::new(false);
        disabled.resume(&details);
        assert!(!disabled.down());
        assert_eq!(disabled.snapshot().consecutive_failures, 2);
    }

    #[test]
    fn only_platform_errors_count_and_ignored_results_never_recover() {
        for (status, name, reason) in [
            (401, "validation_error", Credentials),
            (403, "suspended_api_key", Credentials),
            (403, "restricted_api_key", Credentials),
            (403, "invalid_permission", Credentials),
            (403, "invalid_api_key", Credentials),
            (403, "validation_error", Domain),
            (422, "invalid_from_address", Domain),
            (429, "monthly_quota_exceeded", Quota),
            (429, "daily_quota_exceeded", Quota),
            (503, "", Unreachable),
        ] {
            assert_eq!(Outcome::rejected(status, name), Failed(reason));
        }
        let mut health = EmailHealth::default();
        let first = Utc::now();
        health.observe(Failed(Quota), first);
        for (status, name) in [
            (422, "invalid_to_address"),
            (400, "validation_error"),
            (403, "other"),
            (409, "concurrent_idempotent_requests"),
            (429, "rate_limit_exceeded"),
            (429, ""),
        ] {
            let outcome = Outcome::rejected(status, name);
            assert_eq!(outcome, Ignored);
            health.observe(outcome, first + Duration::minutes(8));
        }
        assert_eq!(health.consecutive_failures, 1);
        assert_eq!(health.last_failed_at, Some(first));
        assert_eq!(health.reason, Some(Quota));
        assert!(health.last_accepted_at.is_none());
    }

    #[test]
    fn login_results_use_status_and_name_only_and_share_the_streak() {
        let platform = PlatformEmail::default();
        let rejected = |status_code, name: &str| {
            platform.record_login::<()>(&Err(resend_rs::Error::Resend(
                resend_rs::types::ErrorResponse {
                    status_code,
                    name: name.into(),
                    message: "private@example.test re_secret monthly_quota_exceeded".into(),
                },
            )));
        };
        rejected(400, "validation_error");
        assert_eq!(platform.snapshot().consecutive_failures, 0);
        platform.record(Outcome::rejected(401, "validation_error"));
        rejected(403, "suspended_api_key");
        assert!(platform.snapshot().firing);
        assert_eq!(platform.snapshot().reason, Some(Credentials));
        platform.record_login::<()>(&Err(resend_rs::Error::RateLimit {
            ratelimit_limit: None,
            ratelimit_remaining: None,
            ratelimit_reset: None,
        }));
        assert_eq!(platform.snapshot().consecutive_failures, 2);
        platform.record_login(&Ok(()));
        assert!(!platform.snapshot().firing);
        assert!(platform.snapshot().last_accepted_at.is_some());
        rejected(429, "monthly_quota_exceeded");
        assert_eq!(platform.snapshot().reason, Some(Quota));
        assert_eq!(platform.snapshot().consecutive_failures, 1);
    }

    #[test]
    fn the_window_uses_first_and_last_failures_not_idle_time() {
        let start = Utc::now();
        for reason in [Quota, Unreachable] {
            let mut health = EmailHealth::default();
            for secs in [0, 30, 60, 299] {
                health.observe(Failed(reason), start + Duration::seconds(secs));
                assert!(!health.firing);
            }
            health.observe(Failed(reason), start + Duration::minutes(5));
            assert!(health.firing);
            assert_eq!(health.failing_since, Some(start));
            health.observe(Accepted, start + Duration::minutes(6));
            assert_eq!(health.consecutive_failures, 0);
            assert!(
                health.failing_since.is_none()
                    && health.last_failed_at.is_none()
                    && health.reason.is_none()
            );
            assert!(!health.firing);
        }
        for reason in [Credentials, Domain] {
            let mut health = EmailHealth::default();
            health.observe(Failed(reason), start);
            assert!(!health.firing);
            health.observe(Failed(reason), start);
            assert!(health.firing);
            health.observe(Failed(Unreachable), start);
            assert!(health.firing);
        }
    }
}
