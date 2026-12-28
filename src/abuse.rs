use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use hashlink::LinkedHashMap;
use serde::Serialize;
use tokio::sync::Mutex;

use crate::error::AppError;
use crate::key_errors::{KeyError, KeyLookup};

const GOOD_TTL: Duration = Duration::from_secs(3600);
const BAD_TTL: Duration = Duration::from_secs(60);
const REFILL: Duration = Duration::from_secs(3);
const CAPACITY: u32 = 20;
const MAX_GOOD: usize = 32_768;
const MAX_BAD_PER_IP: usize = 32;
const MAX_TRACKED_IPS: usize = 8_192;
const MAX_IDLE_DURATION: Duration = Duration::from_secs(70 * 60);
const SHARE_ABUSE_WINDOW: Duration = Duration::from_secs(10 * 60);
const SHARE_ABUSE_LIMIT: usize = 10;
const SHARE_BAN_DURATION: chrono::Duration = chrono::Duration::hours(1);
const MAX_TRACKED_SHARE_IPS: usize = 32_768;

#[derive(Debug)]
struct Bucket {
    // Time at which all spent tokens will have refilled.
    full_at: Instant,
    warned_at: Option<Instant>,
    bad: VecDeque<(String, KeyError, Instant)>,
}

impl Bucket {
    fn new(now: Instant) -> Self {
        Self {
            full_at: now,
            warned_at: None,
            bad: VecDeque::new(),
        }
    }

    fn empty(&self, now: Instant) -> bool {
        self.full_at.saturating_duration_since(now) > REFILL * (CAPACITY - 1)
    }

    fn cached(&mut self, hash: &str, now: Instant) -> Option<KeyError> {
        while self.bad.front().is_some_and(|(_, _, until)| *until <= now) {
            self.bad.pop_front();
        }
        self.bad
            .iter()
            .find(|(h, _, _)| h == hash)
            .map(|(_, reason, _)| *reason)
    }

    fn admit(&mut self, hash: &str, now: Instant) -> KeyLookup<()> {
        if let Some(reason) = self.cached(hash, now) {
            return Err(reason);
        }
        if self.empty(now) {
            return Err(KeyError::Limited(REFILL));
        }
        Ok(())
    }

    fn rejected(&mut self, ip: &str, hash: &str, reason: KeyError, now: Instant) {
        if self.cached(hash, now).is_some() {
            return;
        }
        if self.bad.len() == MAX_BAD_PER_IP {
            self.bad.pop_front();
        }
        self.bad.push_back((hash.to_owned(), reason, now + BAD_TTL));
        if !self.empty(now) {
            self.full_at = self.full_at.max(now) + REFILL;
            if self.empty(now)
                && self
                    .warned_at
                    .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(60))
            {
                self.warned_at = Some(now);
                tracing::warn!(client_ip = ip, "API key lookup limit reached");
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct AbuseTracker {
    good: StdMutex<LinkedHashMap<String, Instant>>,
    by_ip: StdMutex<LinkedHashMap<String, Arc<Mutex<Bucket>>>>,
}

impl AbuseTracker {
    pub fn new() -> Self {
        Self::default()
    }

    fn bucket(&self, ip: &str) -> Arc<Mutex<Bucket>> {
        let mut map = self.by_ip.lock().unwrap();
        if let Some(bucket) = map.to_back(ip) {
            return bucket.clone();
        }
        if map.len() == MAX_TRACKED_IPS {
            map.pop_front();
        }
        let bucket = Arc::new(Mutex::new(Bucket::new(now())));
        map.insert(ip.to_owned(), bucket.clone());
        bucket
    }

    fn known_good(&self, hash: &str, now: Instant) -> bool {
        self.good
            .lock()
            .unwrap()
            .get(hash)
            .is_some_and(|until| *until > now)
    }

    fn accepted(&self, hash: &str, now: Instant) {
        let mut good = self.good.lock().unwrap();
        good.insert(hash.to_owned(), now + GOOD_TTL);
        if good.len() > MAX_GOOD {
            good.pop_front();
        }
    }

    /// Serialize unfamiliar keys from one address so concurrent retries cannot
    /// all reach the database before the first failure is recorded. A recently
    /// successful key skips that queue, but always runs the real lookup.
    pub(crate) async fn lookup<T>(
        &self,
        ip: &str,
        hash: &str,
        lookup: impl Future<Output = Result<KeyLookup<T>, AppError>>,
    ) -> Result<KeyLookup<T>, AppError> {
        let mut bucket = None;
        if !self.known_good(hash, now()) {
            let mut guard = self.bucket(ip).lock_owned().await;
            if !self.known_good(hash, now())
                && let Err(reason) = guard.admit(hash, now())
            {
                return Ok(Err(reason));
            }
            bucket = Some(guard);
        }
        let verdict = lookup.await?;
        match &verdict {
            Ok(_) => self.accepted(hash, now()),
            Err(reason) => {
                self.good.lock().unwrap().remove(hash);
                if !matches!(
                    reason,
                    KeyError::Inactive | KeyError::DailyLimit(_) | KeyError::ShareRestricted
                ) {
                    let mut guard = match bucket {
                        Some(guard) => guard,
                        None => self.bucket(ip).lock_owned().await,
                    };
                    guard.rejected(ip, hash, *reason, now());
                }
            }
        }
        Ok(verdict)
    }
}

fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareClientBan {
    pub id: String,
    pub share_id: String,
    pub client_ip: String,
    pub reason_code: String,
    pub failure_count: usize,
    pub first_failure_at: DateTime<Utc>,
    pub last_failure_at: DateTime<Utc>,
    pub banned_at: DateTime<Utc>,
    pub banned_until: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareClientBanPage {
    pub items: Vec<ShareClientBan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareClientUnbanResponse {
    pub ok: bool,
    pub ban_id: String,
    pub already_unbanned: bool,
}

#[derive(Debug, Clone)]
pub struct ShareBanDecision {
    pub share_id: String,
    pub client_ip: String,
    pub reason_code: String,
    pub failure_count: usize,
    pub first_failure_at: DateTime<Utc>,
    pub last_failure_at: DateTime<Utc>,
    pub banned_at: DateTime<Utc>,
    pub banned_until: DateTime<Utc>,
}

#[derive(Debug)]
struct ShareFailureState {
    failures: VecDeque<(Instant, DateTime<Utc>)>,
    last_seen_at: Instant,
}

impl Default for ShareFailureState {
    fn default() -> Self {
        Self {
            failures: VecDeque::new(),
            last_seen_at: Instant::now(),
        }
    }
}

/// Share-scoped abuse state. Failure windows stay in memory, while active bans
/// are persisted by `AppStore` and loaded back into this cache at startup.
#[derive(Debug, Default)]
pub struct ShareAbuseTracker {
    failures: Mutex<HashMap<(String, String), ShareFailureState>>,
    active_bans: Mutex<HashMap<(String, String), ShareClientBan>>,
}

impl ShareAbuseTracker {
    pub fn new(active_bans: impl IntoIterator<Item = ShareClientBan>) -> Self {
        Self {
            failures: Mutex::new(HashMap::new()),
            active_bans: Mutex::new(
                active_bans
                    .into_iter()
                    .map(|ban| ((ban.share_id.clone(), ban.client_ip.clone()), ban))
                    .collect(),
            ),
        }
    }

    pub async fn ban_remaining(&self, share_id: &str, client_ip: &str) -> Option<Duration> {
        let now = Utc::now();
        let key = (share_id.to_string(), client_ip.to_string());
        let mut active_bans = self.active_bans.lock().await;
        let ban = active_bans.get(&key)?;
        if ban.banned_until <= now {
            active_bans.remove(&key);
            return None;
        }
        (ban.banned_until - now).to_std().ok()
    }

    pub async fn record_violation(
        &self,
        share_id: &str,
        client_ip: &str,
        reason_code: &str,
    ) -> Option<ShareBanDecision> {
        if self.ban_remaining(share_id, client_ip).await.is_some() {
            return None;
        }
        let now_instant = Instant::now();
        let now = Utc::now();
        let key = (share_id.to_string(), client_ip.to_string());
        let mut failures = self.failures.lock().await;
        if !failures.contains_key(&key) && failures.len() >= MAX_TRACKED_SHARE_IPS {
            prune_share_failure_states(&mut failures, now_instant);
            if failures.len() >= MAX_TRACKED_SHARE_IPS {
                if let Some(oldest) = failures
                    .iter()
                    .min_by_key(|(_, state)| state.last_seen_at)
                    .map(|(key, _)| key.clone())
                {
                    failures.remove(&oldest);
                }
            }
        }
        let state = failures.entry(key).or_default();
        state.last_seen_at = now_instant;
        while state
            .failures
            .front()
            .is_some_and(|(seen_at, _)| now_instant.duration_since(*seen_at) > SHARE_ABUSE_WINDOW)
        {
            state.failures.pop_front();
        }
        state.failures.push_back((now_instant, now));
        if state.failures.len() < SHARE_ABUSE_LIMIT {
            return None;
        }
        let first_failure_at = state
            .failures
            .front()
            .map(|(_, seen_at)| *seen_at)
            .unwrap_or(now);
        let failure_count = state.failures.len();
        state.failures.clear();
        Some(ShareBanDecision {
            share_id: share_id.to_string(),
            client_ip: client_ip.to_string(),
            reason_code: reason_code.to_string(),
            failure_count,
            first_failure_at,
            last_failure_at: now,
            banned_at: now,
            banned_until: now + SHARE_BAN_DURATION,
        })
    }

    pub async fn activate(&self, ban: ShareClientBan) {
        self.active_bans
            .lock()
            .await
            .insert((ban.share_id.clone(), ban.client_ip.clone()), ban);
    }

    pub async fn unban(&self, share_id: &str, client_ip: &str) {
        let key = (share_id.to_string(), client_ip.to_string());
        self.active_bans.lock().await.remove(&key);
        self.failures.lock().await.remove(&key);
    }
}

fn prune_share_failure_states(
    failures: &mut HashMap<(String, String), ShareFailureState>,
    now: Instant,
) {
    failures.retain(|_, state| now.duration_since(state.last_seen_at) <= MAX_IDLE_DURATION);
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: &str = "203.0.113.10";

    #[tokio::test(start_paused = true)]
    async fn repeats_use_one_lookup_and_expire_from_the_first_rejection() {
        let tracker = AbuseTracker::new();
        let raw = "ccrt_do_not_store_this_key";
        let hash = crate::store::hash_token(raw);
        let mut calls = 0;
        for _ in 0..=200 {
            let result = tracker
                .lookup::<()>(IP, &hash, async {
                    calls += 1;
                    Ok(Err(KeyError::Revoked))
                })
                .await
                .unwrap();
            assert_eq!(result, Err(KeyError::Revoked));
        }
        assert_eq!(calls, 1);
        assert_eq!(tracker.bucket(IP).lock().await.full_at, now() + REFILL);
        assert!(!format!("{tracker:?}").contains(raw));
        tokio::time::advance(BAD_TTL - Duration::from_secs(1)).await;
        assert_eq!(
            tracker
                .lookup(IP, &hash, async { Ok(Ok(())) })
                .await
                .unwrap(),
            Err(KeyError::Revoked)
        );
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(
            tracker
                .lookup(IP, &hash, async { Ok(Ok(())) })
                .await
                .unwrap()
                .is_ok()
        );
        assert!(!format!("{tracker:?}").contains(raw));
    }

    #[tokio::test(start_paused = true)]
    async fn only_fresh_failures_cost_tokens_and_known_good_still_rechecks() {
        let tracker = AbuseTracker::new();
        let good = crate::store::hash_token("ccrt_known");
        let other = "203.0.113.11";
        tracker
            .lookup(other, &good, async { Ok(Ok(())) })
            .await
            .unwrap()
            .unwrap();
        for i in 0..20 {
            let hash = crate::store::hash_token(&i.to_string());
            let rejected = tracker
                .lookup::<()>(IP, &hash, async { Ok(Err(KeyError::Invalid)) })
                .await
                .unwrap();
            assert_eq!(rejected, Err(KeyError::Invalid));
        }
        let fresh = crate::store::hash_token("ccrt_fresh");
        let attempt = || tracker.lookup(IP, &fresh, async { Ok(Ok(())) });
        assert_eq!(attempt().await.unwrap(), Err(KeyError::Limited(REFILL)));
        assert_eq!(
            tracker
                .lookup(IP, &crate::store::hash_token("0"), async { Ok(Ok(())) })
                .await
                .unwrap(),
            Err(KeyError::Invalid)
        );
        assert_eq!(
            tracker
                .lookup(IP, &good, async { Ok(Ok(42)) })
                .await
                .unwrap(),
            Ok(42)
        );
        let revoked = tracker
            .lookup::<()>(IP, &good, async { Ok(Err(KeyError::Revoked)) })
            .await
            .unwrap();
        assert_eq!(revoked, Err(KeyError::Revoked));
        assert!(!tracker.known_good(&good, now()));
        assert_eq!(
            tracker
                .lookup(IP, &good, async { Ok(Ok(())) })
                .await
                .unwrap(),
            Err(KeyError::Revoked)
        );
        tokio::time::advance(REFILL).await;
        assert_eq!(attempt().await.unwrap(), Ok(()));
        let at = now();
        tracker.accepted(&fresh, at + REFILL);
        assert!(tracker.known_good(&fresh, at + GOOD_TTL));
        assert!(!tracker.known_good(&fresh, at + REFILL + GOOD_TTL));
    }

    #[tokio::test(start_paused = true)]
    async fn database_errors_and_inactive_users_do_not_spend_or_cache_failures() {
        let tracker = AbuseTracker::new();
        for i in 0..40 {
            let hash = crate::store::hash_token(&i.to_string());
            assert!(
                tracker
                    .lookup::<()>(IP, &hash, async { Err(AppError::Internal("db".into())) })
                    .await
                    .is_err()
            );
            assert_eq!(
                tracker
                    .lookup::<()>(IP, &hash, async { Ok(Err(KeyError::Inactive)) })
                    .await
                    .unwrap(),
                Err(KeyError::Inactive)
            );
            assert_eq!(
                tracker
                    .lookup(IP, &hash, async { Ok(Ok(())) })
                    .await
                    .unwrap(),
                Ok(())
            );
        }
        assert_eq!(tracker.bucket(IP).lock().await.full_at, now());
    }

    #[tokio::test(start_paused = true)]
    async fn key_and_address_caches_stay_bounded() {
        let tracker = AbuseTracker::new();
        let mut bucket = Bucket::new(now());
        for i in 0..100_000 {
            let ip = format!("2001:db8::{:x}:{:x}", i >> 16, i & 0xffff);
            let hash = crate::store::hash_token(&ip);
            tracker
                .bucket(&ip)
                .lock()
                .await
                .rejected(&ip, &hash, KeyError::Invalid, now());
            tracker.accepted(&hash, now());
            bucket.rejected(IP, &hash, KeyError::Invalid, now());
        }
        assert_eq!(tracker.by_ip.lock().unwrap().len(), MAX_TRACKED_IPS);
        assert_eq!(tracker.good.lock().unwrap().len(), MAX_GOOD);
        assert_eq!(bucket.bad.len(), MAX_BAD_PER_IP);
    }

    #[tokio::test]
    async fn share_bans_are_scoped_by_share_and_ip() {
        let tracker = ShareAbuseTracker::new([]);
        for _ in 0..(SHARE_ABUSE_LIMIT - 1) {
            assert!(
                tracker
                    .record_violation("share-a", "203.0.113.10", "share_client_abuse")
                    .await
                    .is_none()
            );
        }
        let decision = tracker
            .record_violation("share-a", "203.0.113.10", "share_client_abuse")
            .await
            .expect("tenth Share violation should produce a ban decision");
        let ban = ShareClientBan {
            id: "ban-a".into(),
            share_id: decision.share_id,
            client_ip: decision.client_ip,
            reason_code: decision.reason_code,
            failure_count: decision.failure_count,
            first_failure_at: decision.first_failure_at,
            last_failure_at: decision.last_failure_at,
            banned_at: decision.banned_at,
            banned_until: decision.banned_until,
        };
        tracker.activate(ban).await;

        assert!(
            tracker
                .ban_remaining("share-a", "203.0.113.10")
                .await
                .is_some()
        );
        assert!(
            tracker
                .ban_remaining("share-b", "203.0.113.10")
                .await
                .is_none()
        );
        assert!(
            tracker
                .ban_remaining("share-a", "203.0.113.11")
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn unban_clears_active_ban_and_failure_window() {
        let now = Utc::now();
        let tracker = ShareAbuseTracker::new([ShareClientBan {
            id: "ban-a".into(),
            share_id: "share-a".into(),
            client_ip: "2001:db8::1".into(),
            reason_code: "share_client_abuse".into(),
            failure_count: SHARE_ABUSE_LIMIT,
            first_failure_at: now,
            last_failure_at: now,
            banned_at: now,
            banned_until: now + SHARE_BAN_DURATION,
        }]);

        tracker.unban("share-a", "2001:db8::1").await;

        assert!(
            tracker
                .ban_remaining("share-a", "2001:db8::1")
                .await
                .is_none()
        );
        assert!(
            tracker
                .record_violation("share-a", "2001:db8::1", "share_client_abuse")
                .await
                .is_none()
        );
    }
}
