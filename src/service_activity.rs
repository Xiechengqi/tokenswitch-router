//! Process-wide AI request activity, used to delay a Router upgrade restart
//! until users have been quiet for a while.
//!
//! Counts only proxied AI requests (the ones carrying a `RecentTrafficGuard`).
//! Dashboard polling and the Router's own health probes never reach it, so a
//! watched dashboard cannot keep the Router "busy" forever.
//!
//! Times are kept on the Tokio clock so tests can drive them with a paused
//! runtime. The process start counts as activity: a freshly restarted Router
//! has no memory of the traffic it served before.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::time::Instant;

#[derive(Debug)]
pub struct ServiceActivity {
    base: Instant,
    in_flight: AtomicUsize,
    /// Milliseconds after `base` at which a request last started or ended.
    last_activity_ms: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActivitySnapshot {
    pub in_flight: usize,
    /// Time since a request last started or ended.
    pub quiet_for: Duration,
    /// Opaque stamp of the last activity; equal stamps mean nothing happened.
    pub last_activity_mark: u64,
}

impl ActivitySnapshot {
    /// Remaining quiet time before `window` has passed with nothing in flight.
    /// `None` while a request is still running.
    pub fn remaining(&self, window: Duration) -> Option<Duration> {
        (self.in_flight == 0).then(|| window.saturating_sub(self.quiet_for))
    }

    pub fn last_activity_at(&self) -> DateTime<Utc> {
        Utc::now() - chrono::Duration::from_std(self.quiet_for).unwrap_or_default()
    }
}

impl Default for ServiceActivity {
    fn default() -> Self {
        Self {
            base: Instant::now(),
            in_flight: AtomicUsize::new(0),
            last_activity_ms: AtomicU64::new(0),
        }
    }
}

impl ServiceActivity {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.base.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn touch(&self) {
        self.last_activity_ms
            .fetch_max(self.now_ms(), Ordering::SeqCst);
    }

    pub fn begin(&self) {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        self.touch();
    }

    pub fn end(&self) {
        let _ = self
            .in_flight
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        self.touch();
    }

    pub fn snapshot(&self) -> ActivitySnapshot {
        let in_flight = self.in_flight.load(Ordering::SeqCst);
        let last = self.last_activity_ms.load(Ordering::SeqCst);
        ActivitySnapshot {
            in_flight,
            quiet_for: Duration::from_millis(self.now_ms().saturating_sub(last)),
            last_activity_mark: last,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn quiet_time_restarts_when_a_request_ends() {
        let activity = ServiceActivity::default();
        let window = Duration::from_secs(60);
        assert_eq!(activity.snapshot().remaining(window), Some(window));

        tokio::time::advance(Duration::from_secs(40)).await;
        activity.begin();
        tokio::time::advance(Duration::from_secs(600)).await;
        assert_eq!(activity.snapshot().in_flight, 1);
        assert_eq!(activity.snapshot().remaining(window), None);

        activity.end();
        tokio::time::advance(Duration::from_secs(45)).await;
        assert_eq!(
            activity.snapshot().remaining(window),
            Some(Duration::from_secs(15))
        );
        tokio::time::advance(Duration::from_secs(20)).await;
        assert_eq!(activity.snapshot().remaining(window), Some(Duration::ZERO));
    }

    #[tokio::test(start_paused = true)]
    async fn unmatched_end_never_underflows() {
        let activity = ServiceActivity::default();
        activity.end();
        assert_eq!(activity.snapshot().in_flight, 0);
    }
}
