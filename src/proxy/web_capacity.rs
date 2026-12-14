//! HTTP admission before opening an SSH channel. A physical installation can
//! have overlapping active, candidate and draining routes. They share usage,
//! but each route learns its own ceiling from authenticated health responses.
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, Method};
use tokio::sync::{Notify, Semaphore};

pub(crate) const HEADER: &str = "x-tokenswitch-client-web-capacity";
const WAIT: Duration = Duration::from_millis(1500);
const MAX_AGE: Duration = Duration::from_secs(60);
const MINIMUM: [usize; 4] = [2, 2, 1, 1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Short,
    Events,
    Dedicated,
    Probe,
}

impl Kind {
    pub(super) fn classify(method: &Method, path: &str, verified_probe: bool) -> Self {
        if *method == Method::GET {
            match path {
                "/_share-router/health" if verified_probe => return Self::Probe,
                "/web-api/events" => return Self::Events,
                "/web-api/terminal/stream"
                | "/web-api/admin/upgrade/stream"
                | "/web-api/debug/upgrade/stream" => return Self::Dedicated,
                _ => {}
            }
        }
        Self::Short
    }
}

#[derive(Debug, Clone, Copy)]
struct Hint {
    ceiling: usize,
    limits: [usize; 4],
    received: Instant,
}

impl Hint {
    fn parse(headers: &HeaderMap) -> Option<Self> {
        let mut values = headers.get_all(HEADER).iter();
        let value = values.next()?;
        if value.len() > 32 || values.next().is_some() {
            return None;
        }
        let mut fields = value.to_str().ok()?.split_ascii_whitespace();
        if fields.next()? != "v1" {
            return None;
        }
        let mut number = || fields.next()?.parse::<u8>().ok().map(usize::from);
        let ceiling = number()?;
        let limits = [number()?, number()?, number()?, 1];
        if fields.next().is_some()
            || !(6..=32).contains(&ceiling)
            || limits.iter().sum::<usize>() > ceiling
            || limits.into_iter().zip(MINIMUM).any(|(n, min)| n < min)
        {
            return None;
        }
        Some(Self {
            ceiling,
            limits,
            received: Instant::now(),
        })
    }

    fn limits(self) -> [usize; 4] {
        if self.received.elapsed() >= MAX_AGE {
            MINIMUM
        } else {
            self.limits
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Registry {
    pools: Mutex<HashMap<String, Weak<Pool>>>,
    stats: Arc<[Counters; 4]>,
}

#[derive(Debug, Default)]
struct Counters {
    active: AtomicU64,
    queued: AtomicU64,
    waited_us: AtomicU64,
    cancelled: AtomicU64,
    timed_out: AtomicU64,
    rejected: AtomicU64,
    admitted: AtomicU64,
    failures: AtomicU64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaneMetrics {
    kind: &'static str,
    active: u64,
    queued: u64,
    wait_micros_total: u64,
    cancelled_total: u64,
    timeout_total: u64,
    rejected_total: u64,
    admitted_total: u64,
    transport_failures_total: u64,
}

impl Registry {
    pub(super) fn snapshot(&self) -> [LaneMetrics; 4] {
        std::array::from_fn(|i| {
            let c = &self.stats[i];
            LaneMetrics {
                kind: ["short", "events", "dedicated", "probe"][i],
                active: c.active.load(Relaxed),
                queued: c.queued.load(Relaxed),
                wait_micros_total: c.waited_us.load(Relaxed),
                cancelled_total: c.cancelled.load(Relaxed),
                timeout_total: c.timed_out.load(Relaxed),
                rejected_total: c.rejected.load(Relaxed),
                admitted_total: c.admitted.load(Relaxed),
                transport_failures_total: c.failures.load(Relaxed),
            }
        })
    }

    pub(super) fn target(&self, installation: &str) -> Arc<Target> {
        let mut pools = self.pools.lock().unwrap();
        let pool = pools
            .get(installation)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                // Reap dead installations in batches, not on every activation.
                if pools.len() >= pools.capacity() {
                    pools.retain(|_, p| p.strong_count() > 0);
                }
                let pool = Arc::new(Pool {
                    stats: self.stats.clone(),
                    ..Pool::default()
                });
                pools.insert(installation.to_owned(), Arc::downgrade(&pool));
                pool
            });
        Arc::new(Target {
            pool,
            hint: Mutex::new(None),
        })
    }
}

#[derive(Default, Debug)]
struct Lane {
    active: usize,
    next: u64,
    waiting: VecDeque<(u64, bool)>,
}

#[derive(Debug, Default)]
struct Pool {
    stats: Arc<[Counters; 4]>,
    lanes: [Mutex<Lane>; 4],
    rechecking: tokio::sync::Mutex<()>,
    ready: [Notify; 4],
}

#[derive(Debug)]
pub(super) struct Target {
    pool: Arc<Pool>,
    hint: Mutex<Option<Hint>>,
}

// Wait only on metadata, before reading a request body. Bound the sum of
// waiters even if every registered installation receives a simultaneous burst.
static WAITERS: Semaphore = Semaphore::const_new(1024);
// Bound the aggregate wire size of queued URIs and headers independently
// of the body budget. The latter is only reserved after admission.
static METADATA: Semaphore = Semaphore::const_new(8 * 1024 * 1024);

pub(super) fn metadata_size(headers: &HeaderMap, path: &str) -> u32 {
    let bytes = headers.iter().fold(path.len(), |n, (name, value)| {
        n.saturating_add(name.as_str().len() + value.len() + 4)
    });
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

#[derive(Debug)]
pub(crate) struct Permit {
    pool: Arc<Pool>,
    index: usize,
    ticket: Option<u64>,
    expired: bool,
    queued: bool,
}

impl Permit {
    pub(super) fn waited(&self) -> bool {
        self.queued
    }

    pub(super) fn failed(&self) {
        self.pool.stats[self.index].failures.fetch_add(1, Relaxed);
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut lane = self.pool.lanes[self.index].lock().unwrap();
        let stats = &self.pool.stats[self.index];
        if let Some(ticket) = self.ticket {
            lane.waiting.retain(|&(other, _)| other != ticket);
            stats.queued.fetch_sub(1, Relaxed);
            if self.expired {
                stats.timed_out.fetch_add(1, Relaxed);
            } else {
                stats.cancelled.fetch_add(1, Relaxed);
            }
        } else {
            stats.active.fetch_sub(1, Relaxed);
            lane.active -= 1;
        }
        let wake = !lane.waiting.is_empty();
        drop(lane);
        if wake {
            self.pool.ready[self.index].notify_waiters();
        }
    }
}

impl Target {
    pub(super) fn recheck(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        self.pool.rechecking.try_lock().ok()
    }

    pub(super) fn observe(&self, headers: &HeaderMap) {
        let Some(next) = Hint::parse(headers) else {
            return;
        };
        let mut hint = self.hint.lock().unwrap();
        if hint.is_some_and(|old| old.ceiling != next.ceiling) {
            return;
        }
        *hint = Some(next);
        drop(hint);
        for ready in &self.pool.ready {
            ready.notify_waiters();
        }
    }

    pub(super) fn close_idle(&self) -> bool {
        self.hint
            .lock()
            .unwrap()
            .is_some_and(|h| h.limits()[0] <= 4)
    }

    fn limit(&self, kind: Kind) -> Option<usize> {
        if kind == Kind::Probe {
            return Some(1);
        }
        self.hint.lock().unwrap().map(|h| h.limits()[kind as usize])
    }

    /// Unknown legacy clients retain their existing limits. Neither a new
    /// generation nor a tenant alias can reset the physical in-flight counts.
    pub(super) async fn acquire(
        &self,
        kind: Kind,
        priority: bool,
        metadata: u32,
    ) -> Result<Option<Permit>, ()> {
        let Some(limit) = self.limit(kind) else {
            return Ok(None);
        };
        let pool = &self.pool;
        let index = kind as usize;
        let stats = &pool.stats[index];
        let (ticket, _waiting, _metadata) = {
            let mut lane = pool.lanes[index].lock().unwrap();
            if lane.waiting.is_empty() && lane.active < limit {
                lane.active += 1;
                stats.active.fetch_add(1, Relaxed);
                stats.admitted.fetch_add(1, Relaxed);
                return Ok(Some(Permit {
                    pool: pool.clone(),
                    index,
                    ticket: None,
                    expired: false,
                    queued: false,
                }));
            }
            let bound = match kind {
                Kind::Short => (limit * 4 + 4).min(64),
                Kind::Probe => 2,
                _ => 0,
            };
            let Some(waiting) = (lane.waiting.len() < bound)
                .then(|| WAITERS.try_acquire().ok())
                .flatten()
            else {
                stats.rejected.fetch_add(1, Relaxed);
                return Err(());
            };
            let Ok(bytes) = METADATA.try_acquire_many(metadata) else {
                stats.rejected.fetch_add(1, Relaxed);
                return Err(());
            };
            stats.queued.fetch_add(1, Relaxed);
            let ticket = lane.next;
            lane.next = lane.next.wrapping_add(1);
            // Bound overtaking. Preserve FIFO within each class and
            // admit at least one normal read for every control call.
            let pos = if priority && kind == Kind::Probe {
                lane.waiting
                    .iter()
                    .take_while(|(_, urgent)| *urgent)
                    .count()
            } else if priority {
                let last = lane.waiting.iter().rposition(|(_, urgent)| *urgent);
                last.map_or(1, |i| i + 2).min(lane.waiting.len())
            } else {
                lane.waiting.len()
            };
            lane.waiting.insert(pos, (ticket, priority));
            (ticket, waiting, bytes)
        };
        let mut guard = Permit {
            pool: pool.clone(),
            index,
            ticket: Some(ticket),
            queued: true,
            expired: false,
        };
        let started = Instant::now();
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let notified = pool.ready[index].notified();
            {
                let mut lane = pool.lanes[index].lock().unwrap();
                if tokio::time::Instant::now() < deadline
                    && lane.waiting.front().is_some_and(|(id, _)| *id == ticket)
                    && lane.active < self.limit(kind).unwrap_or(1)
                {
                    lane.waiting.pop_front();
                    lane.active += 1;
                    guard.ticket = None;
                    stats.active.fetch_add(1, Relaxed);
                    stats.admitted.fetch_add(1, Relaxed);
                    stats.queued.fetch_sub(1, Relaxed);
                    stats
                        .waited_us
                        .fetch_add(started.elapsed().as_micros() as u64, Relaxed);
                    drop(lane);
                    pool.ready[index].notify_waiters();
                    tracing::debug!(
                        ?kind,
                        wait_ms = started.elapsed().as_millis(),
                        "Client Web admission granted"
                    );
                    return Ok(Some(guard));
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                guard.expired = true;
                tracing::debug!(?kind, "Client Web admission wait expired");
                return Err(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hint(s: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(HEADER, s.parse().unwrap());
        headers
    }
    #[tokio::test]
    async fn saturated_windows_leave_short_and_probe_capacity_across_rotation() {
        let registry = Registry::default();
        let a = registry.target("same");
        let b = registry.target("same");
        let other = registry.target("other");
        for t in [&a, &b, &other] {
            t.observe(&hint("v1 6 2 2 1"));
        }
        let _first = a.acquire(Kind::Events, false, 0).await.unwrap();
        let _second = b.acquire(Kind::Events, false, 0).await.unwrap();
        assert!(a.acquire(Kind::Events, false, 0).await.is_err());
        let _terminal = a.acquire(Kind::Dedicated, false, 0).await.unwrap();
        let _read = a.acquire(Kind::Short, false, 0).await.unwrap();
        let _write = b.acquire(Kind::Short, false, 0).await.unwrap();
        let _probe = b.acquire(Kind::Probe, false, 0).await.unwrap();
        assert!(
            other
                .acquire(Kind::Events, false, 0)
                .await
                .unwrap()
                .is_some()
        );
        assert!(a.acquire(Kind::Dedicated, false, 0).await.is_err());
    }
    #[tokio::test]
    async fn queued_short_reads_are_cancel_safe_and_recheck_live_limits() {
        let target = Registry::default().target("node");
        target.observe(&hint("v1 9 2 2 1"));
        let first = target.acquire(Kind::Short, false, 0).await.unwrap();
        let _second = target.acquire(Kind::Short, false, 0).await.unwrap();
        let queued = |target: Arc<Target>| {
            tokio::spawn(async move { target.acquire(Kind::Short, false, 0).await })
        };
        let abandoned = queued(target.clone());
        tokio::task::yield_now().await;
        let next = queued(target.clone());
        tokio::task::yield_now().await;
        abandoned.abort();
        let _ = abandoned.await;
        drop(first);
        let _third = next.await.unwrap().unwrap();
        let fourth = queued(target.clone());
        tokio::task::yield_now().await;
        target.observe(&hint("v1 9 4 3 1"));
        assert!(fourth.await.unwrap().unwrap().is_some());
    }
    #[tokio::test]
    async fn timeout_and_metadata_refusal_release_every_waiter() {
        let registry = Registry::default();
        let target = registry.target("same");
        target.observe(&hint("v1 6 2 2 1"));
        let first = target
            .acquire(Kind::Short, false, 0)
            .await
            .unwrap()
            .unwrap();
        assert!(!first.waited());
        let second = target.acquire(Kind::Short, false, 0).await.unwrap();
        assert!(
            target
                .acquire(Kind::Short, false, 9 * 1024 * 1024)
                .await
                .is_err()
        );
        assert!(target.acquire(Kind::Short, false, 100).await.is_err());
        drop((first, second));
        let metrics = &registry.snapshot()[0];
        assert_eq!((metrics.active, metrics.queued), (0, 0));
        assert_eq!((metrics.timeout_total, metrics.rejected_total), (1, 1));
        assert!(target.acquire(Kind::Short, false, 0).await.is_ok());
    }

    #[test]
    fn duplicate_and_stale_hints_cannot_raise_limits_or_leak_to_browser() {
        let target = Registry::default().target("node");
        let mut headers = hint("v1 9 4 3 1");
        headers.append(HEADER, "v1 9 4 3 1".parse().unwrap());
        target.observe(&headers);
        assert_eq!(target.limit(Kind::Short), None);
        let mut output = HeaderMap::new();
        crate::proxy::copy_upstream_response_headers(&headers, &mut output);
        assert!(!output.contains_key(HEADER));
        let mut expired = Hint::parse(&hint("v1 9 4 3 1")).unwrap();
        expired.received -= MAX_AGE;
        *target.hint.lock().unwrap() = Some(expired);
        assert_eq!(target.limit(Kind::Short), Some(2));
        target.observe(&hint("v1 9 4 3 1"));
        assert_eq!(target.limit(Kind::Short), Some(4));
    }

    #[tokio::test]
    async fn legacy_and_invalid_hints_cannot_enlarge_a_verified_ceiling() {
        let target = Registry::default().target("node");
        for raw in [
            "v1 99 50 30 5",
            "v2 6 2 2 1",
            "v1 6 2 2 2",
            "v1 6 0 2 1",
            "v1 6 2 2 1 1",
        ] {
            target.observe(&hint(raw));
            assert!(
                target
                    .acquire(Kind::Short, false, 0)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        target.observe(&hint("v1 6 2 2 1"));
        target.observe(&hint("v1 9 4 3 1"));
        assert_eq!(target.limit(Kind::Short), Some(2));
        assert_eq!(
            Kind::classify(&Method::POST, "/_share-router/health", true),
            Kind::Short
        );
        assert_eq!(
            Kind::classify(&Method::GET, "/_share-router/health", false),
            Kind::Short
        );
    }
}
