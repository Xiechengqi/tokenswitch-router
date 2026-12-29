//! A refusal belongs to the buyer and Share across all rules and protocols.
use crate::{share_daily::usage, store::AppStore};
use hashlink::LinkedHashMap;
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Instant;

const CAPACITY: usize = 16_384;
const MINUTE: i64 = 60_000;
const DAY: i64 = 1440 * MINUTE;
type Key = (String, String);

#[derive(Debug)]
struct Refusal {
    since: Instant,
    daily: Option<(String, i64)>,
    expires_ms: i64,
}

fn expiry(now: i64, daily: bool, reset: Option<i64>) -> i64 {
    let elapsed = now.rem_euclid(DAY);
    let end = if daily {
        now - elapsed + DAY
    } else {
        (now + 5 * MINUTE).min(reset.unwrap_or(i64::MAX))
    };
    // A slow Client clock can still report yesterday's refusal.
    if elapsed < 10 * MINUTE {
        end.min(now + 2 * MINUTE)
    } else {
        end
    }
}

#[derive(Debug, Default)]
pub(crate) struct RouteQuotas(Mutex<LinkedHashMap<Key, Refusal>>);

impl RouteQuotas {
    fn lock(&self) -> std::sync::MutexGuard<'_, LinkedHashMap<Key, Refusal>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) async fn refused(
        &self,
        store: &AppStore,
        user: &str,
        share: &str,
        reset: impl Future<Output = Option<i64>>,
    ) {
        let key = (user.to_owned(), share.to_owned());
        let now = chrono::Utc::now().timestamp_millis();
        let since = Instant::now();
        // Publish before waiting for the database or the reset in the body.
        // A later successful send can clear this entry even during those reads.
        {
            let mut entries = self.lock();
            entries.insert(
                key.clone(),
                Refusal {
                    since,
                    daily: None,
                    expires_ms: expiry(now, false, None),
                },
            );
            if entries.len() > CAPACITY {
                entries.pop_front();
            }
        }
        let daily = {
            let c = store.conn.lock().await;
            usage::routing_limits(&c, user, now, Some(share))
                .ok()
                .and_then(|mut m| m.remove(share))
        };
        let reset = if daily.is_none() { reset.await } else { None };
        if let Some(entry) = self.lock().get_mut(&key).filter(|r| r.since == since) {
            entry.expires_ms = expiry(now, daily.is_some(), reset);
            entry.daily = daily;
        }
    }

    pub(crate) fn success(&self, user: &str, share: &str, sent: Instant) {
        let mut entries = self.lock();
        if entries.is_empty() {
            return;
        }
        let key = (user.to_owned(), share.to_owned());
        if entries.get(&key).is_some_and(|r| sent > r.since) {
            entries.remove(&key);
        }
    }

    /// Check against the same snapshot as the queue or the rules page.
    pub(crate) fn valid(
        &self,
        user: &str,
        share: &str,
        now: i64,
        daily: Option<(&str, i64)>,
    ) -> bool {
        let mut entries = self.lock();
        let key = (user.to_owned(), share.to_owned());
        let Some(r) = entries.get(&key) else {
            return false;
        };
        if now < r.expires_ms && r.daily.as_ref().map(|(id, limit)| (id.as_str(), *limit)) == daily
        {
            return true;
        }
        entries.remove(&key);
        false
    }

    pub(crate) async fn deferred<'a>(
        &self,
        store: &AppStore,
        user: &str,
        shares: impl ExactSizeIterator<Item = &'a str>,
    ) -> HashSet<&'a str> {
        let mut marked = HashSet::new();
        {
            let entries = self.lock();
            if shares.len() < 2 || entries.is_empty() {
                return marked;
            }
            let now = chrono::Utc::now().timestamp_millis();
            marked.extend(shares.filter(|share| {
                entries
                    .get(&(user.into(), (*share).into()))
                    .is_some_and(|r| now < r.expires_ms)
            }));
        }
        if !marked.is_empty() {
            let c = store.conn.lock().await;
            let now = chrono::Utc::now().timestamp_millis();
            let Ok(limits) = usage::routing_limits(&c, user, now, None) else {
                return HashSet::new();
            };
            marked.retain(|&share| {
                self.valid(
                    user,
                    share,
                    now,
                    limits.get(share).map(|(id, limit)| (id.as_str(), *limit)),
                )
            });
        }
        marked
    }

    pub(super) fn sweep(&self, now: i64) {
        self.lock().retain_with_order(|_, r| now < r.expires_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_reset_short_grants_and_slow_client_clocks() {
        let now = DAY + 10 * MINUTE;
        assert_eq!(expiry(now, true, None), 2 * DAY);
        assert_eq!(expiry(now, false, None), now + 5 * MINUTE);
        assert_eq!(expiry(now, false, Some(2 * DAY)), now + 5 * MINUTE);
        assert_eq!(expiry(now, false, Some(now + 1)), now + 1);
        for daily in [true, false] {
            assert_eq!(expiry(now - 1, daily, None), now - 1 + 2 * MINUTE);
            assert_eq!(expiry(DAY, daily, None), DAY + 2 * MINUTE);
        }
    }

    #[test]
    fn only_a_success_sent_after_the_refusal_clears_it() {
        let q = RouteQuotas::default();
        let key = ("buyer".to_owned(), "a".to_owned());
        let since = Instant::now();
        let tick = std::time::Duration::from_millis(1);
        let add = || {
            q.lock().insert(
                key.clone(),
                Refusal {
                    since,
                    daily: Some(("sub".into(), 20)),
                    expires_ms: expiry(DAY / 2, true, None),
                },
            )
        };
        let valid = |now| q.valid("buyer", "a", now, Some(("sub", 20)));
        add();
        q.success("buyer", "a", since - tick);
        q.success("someone", "a", since + tick);
        assert!(valid(DAY - 1));
        q.success("buyer", "a", since + tick);
        assert!(!valid(DAY - 1));
        add();
        assert!(!valid(DAY));
        add();
        q.sweep(DAY);
        assert!(q.lock().is_empty());
    }
}
