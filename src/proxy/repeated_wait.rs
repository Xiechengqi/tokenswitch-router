//! Only the HTTP edge observes the final outcome, across all Share attempts.
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

const WINDOW: Duration = Duration::from_secs(60);
pub(super) const FULL_WAIT: Duration = Duration::from_secs(240);
const PER_KEY: usize = 8;
const MAX: usize = 4096;
type Hash = [u8; 32];

pub(super) fn fingerprint(host: &str, path: &str, bytes: &[u8]) -> Option<Hash> {
    let mut body: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let object = body.as_object_mut()?;
    object.remove("stream");
    object.remove("stream_options");
    body.sort_all_objects();
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &(host.to_ascii_lowercase(), path, body)).ok()?;
    Some(digest.finalize().into())
}

#[derive(Debug)]
struct Record {
    hash: Hash,
    count: u8,
    ended: Instant,
    total: Duration,
}

impl Record {
    fn live(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.ended) < WINDOW
    }
}

#[derive(Debug, Default)]
pub(super) struct Registry {
    entries: Mutex<HashMap<String, Vec<Arc<Record>>>>,
}

#[derive(Debug, Default)]
pub(super) struct Check {
    hash: Option<Hash>,
    // The second wait outlives the window. Keep its predecessor identifiable
    // until completion, unless another result clears it or capacity evicts it.
    previous: Option<Arc<Record>>,
}

impl Check {
    pub(super) fn stop(&self) -> Option<Duration> {
        self.previous
            .as_ref()
            .filter(|r| r.count == 2)
            .map(|r| r.total)
    }
}

impl Registry {
    pub(super) fn inspect(
        &self,
        key: &str,
        started: Instant,
        hash: impl FnOnce() -> Option<Hash>,
    ) -> Option<Check> {
        let now = Instant::now();
        {
            let mut entries = self.entries.lock().ok()?;
            let Some(records) = entries.get_mut(key) else {
                return Some(Check::default());
            };
            records.retain(|r| r.live(now) || Arc::strong_count(r) > 1);
            if records.is_empty() {
                entries.remove(key);
                return Some(Check::default());
            }
            if !records.iter().any(|r| r.live(now)) {
                return Some(Check::default());
            }
        }
        // Never hold the registry lock while parsing a request.
        let hash = hash()?;
        let entries = self.entries.lock().ok()?;
        let previous = entries
            .get(key)
            .and_then(|v| {
                v.iter()
                    .find(|r| r.hash == hash && started >= r.ended && r.live(now))
            })
            .cloned();
        Some(Check {
            hash: Some(hash),
            previous,
        })
    }

    pub(super) fn finish(
        &self,
        key: &str,
        check: &Check,
        started: Instant,
        timeout: Option<Duration>,
        hash: impl FnOnce() -> Option<Hash>,
    ) {
        let full = timeout.filter(|t| *t >= FULL_WAIT);
        // A concurrent wait may have finished since this request started.
        if full.is_none() && check.hash.is_none() {
            let Ok(entries) = self.entries.lock() else {
                return;
            };
            let Some(latest) = entries.get(key).and_then(|v| v.last()) else {
                return;
            };
            if !latest.live(Instant::now()) {
                return;
            }
        }
        let Some(hash) = check.hash.or_else(hash) else {
            return;
        };
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let mut count = 1;
        let mut total = full.unwrap_or_default();
        if let Some(records) = entries.get_mut(key) {
            if let Some(i) = records.iter().position(|r| r.hash == hash) {
                if full.is_some() && started < records[i].ended {
                    return;
                }
                let old = records.remove(i);
                if check
                    .previous
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &old))
                {
                    count += old.count;
                    total += old.total;
                }
            }
            if records.len() == PER_KEY && full.is_some() {
                records.remove(0);
            }
            if records.is_empty() {
                entries.remove(key);
            }
        }
        if full.is_none() {
            return;
        }
        // Buckets are in completion order. Only insertions need the global bound.
        if entries.values().map(Vec::len).sum::<usize>() >= MAX
            && let Some((key, records)) = entries.iter_mut().min_by_key(|(_, v)| v[0].ended)
        {
            records.remove(0);
            if records.is_empty() {
                let key = key.clone();
                entries.remove(&key);
            }
        }
        entries
            .entry(key.to_owned())
            .or_default()
            .push(Arc::new(Record {
                hash,
                count,
                ended: Instant::now(),
                total,
            }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

    const FULL: Duration = Duration::from_secs(300);
    const HASH: Hash = [1; 32];

    #[test]
    fn only_top_level_stream_controls_and_object_order_are_ignored() {
        let a = br#"{"model":"m","input":[{"a":1,"b":2},"x"],"stream":true,"stream_options":{"usage":true}}"#;
        let b = br#" { "input": [ { "b":2, "a":1 }, "x" ], "model":"m", "stream":false } "#;
        let digest = |bytes: &[u8]| fingerprint("api.example", "/responses", bytes);
        assert!(digest(a).is_some());
        assert_eq!(digest(a), digest(b));
        assert_ne!(digest(a), fingerprint("share.example", "/responses", a));
        assert_ne!(digest(a), fingerprint("api.example", "/v1/responses", a));
        for other in [
            r#"{"model":"m","input":[{"a":1,"b":2},"y"]}"#,
            r#"{"model":"n","input":[{"a":1,"b":2},"x"]}"#,
            r#"{"model":"m","input":["x",{"a":1,"b":2}]}"#,
            r#"{"model":"m","input":[{"a":1,"b":2,"stream":true},"x"]}"#,
            r#"{"model":"m","input":[{"a":1,"b":2,"stream_options":{}},"x"]}"#,
        ] {
            assert_ne!(digest(a), digest(other.as_bytes()));
        }
        for bad in ["", "null", "[]", "{", r#"{}{}"#] {
            assert_eq!(digest(bad.as_bytes()), None);
        }
    }

    fn cold() -> Option<Hash> {
        panic!("no live wait for this key, must not hash")
    }

    fn start(log: &Registry, key: &str) -> Check {
        log.inspect(key, Instant::now(), || Some(HASH)).unwrap()
    }

    async fn full(log: &Registry, key: &str, hash: Hash, time: Duration) {
        let at = Instant::now();
        let check = log.inspect(key, at, || Some(hash)).unwrap();
        assert_eq!(check.stop(), None);
        advance(time).await;
        log.finish(key, &check, at, Some(time), || Some(hash));
    }

    #[tokio::test(start_paused = true)]
    async fn hash_only_on_demand_and_expire_from_completion_not_last_hit() {
        let log = Registry::default();
        let at = Instant::now();
        let first = log.inspect("a", at, cold).unwrap();
        log.finish("a", &first, at, None, cold);
        advance(FULL).await;
        log.finish("a", &first, at, Some(FULL), || Some(HASH));
        assert!(log.inspect("b", Instant::now(), cold).is_some());
        assert!(log.inspect("a", Instant::now(), || None).is_none());
        let at = Instant::now();
        let second = start(&log, "a");
        advance(Duration::from_secs(240)).await;
        // Another request touches the key while the second one is waiting.
        let other = log.inspect("a", Instant::now(), cold).unwrap();
        log.finish("a", &other, Instant::now(), None, cold);
        log.finish("a", &second, at, Some(Duration::from_secs(240)), cold);
        for seconds in [1, 30, 28] {
            advance(Duration::from_secs(seconds)).await;
            assert_eq!(start(&log, "a").stop(), Some(Duration::from_secs(540)));
        }
        advance(Duration::from_secs(1)).await;
        assert_eq!(log.inspect("a", Instant::now(), cold).unwrap().stop(), None);
        advance(Duration::from_secs(1)).await;
        full(&log, "a", HASH, FULL).await;
        assert_eq!(start(&log, "a").stop(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_completions_count_once_and_clearing_invalidates_inflight_history() {
        let log = Registry::default();
        let at = Instant::now();
        let batch = [(); 3].map(|_| start(&log, "a"));
        advance(FULL).await;
        for check in batch {
            log.finish("a", &check, at, Some(FULL), || Some(HASH));
            advance(Duration::from_secs(1)).await;
        }
        let at = Instant::now();
        let second = start(&log, "a");
        assert_eq!(second.stop(), None);
        let success = start(&log, "a");
        log.finish("a", &success, at, None, cold);
        advance(FULL).await;
        log.finish("a", &second, at, Some(FULL), cold);
        assert_eq!(start(&log, "a").stop(), None);
        full(&log, "a", HASH, FULL).await;
        assert_eq!(start(&log, "a").stop(), Some(FULL * 2));
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_a_check_does_nothing_and_a_short_timeout_clears() {
        let log = Registry::default();
        full(&log, "a", HASH, FULL).await;
        drop(start(&log, "a"));
        let check = start(&log, "a");
        assert!(check.previous.is_some());
        log.finish(
            "a",
            &check,
            Instant::now(),
            Some(Duration::from_secs(180)),
            cold,
        );
        assert!(log.inspect("a", Instant::now(), cold).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn oldest_record_is_evicted_at_both_limits() {
        let log = Registry::default();
        let at = Instant::now();
        advance(FULL).await;
        for i in 0..9 {
            log.finish("a", &Check::default(), at, Some(FULL), || Some([i; 32]));
            advance(Duration::from_millis(1)).await;
        }
        let entries = log.entries.lock().unwrap();
        assert_eq!(entries["a"].len(), 8);
        assert_eq!(entries["a"][0].hash, [1; 32]);
        drop(entries);
        for i in 0..4096 {
            log.finish(&i.to_string(), &Check::default(), at, Some(FULL), || {
                Some(HASH)
            });
            advance(Duration::from_millis(1)).await;
        }
        let entries = log.entries.lock().unwrap();
        assert_eq!(entries.values().map(Vec::len).sum::<usize>(), 4096);
        assert!(!entries.contains_key("a"));
        assert!(entries.contains_key("0") && entries.contains_key("4095"));
    }
}
