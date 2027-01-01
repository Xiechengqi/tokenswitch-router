use super::*;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::{Semaphore, watch};

const DAY: i64 = 86400;

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct Key {
    seconds: i64,
    end: Option<i64>,
    step: i64,
    filter: Filter,
}

impl Key {
    fn ttl(&self) -> Duration {
        Duration::from_secs(if self.seconds >= 7 * DAY {
            60
        } else if self.seconds >= DAY {
            30
        } else {
            5
        })
    }
}

type Shared = Result<Arc<Window>, String>;

#[derive(Debug, Default)]
struct Entries {
    ready: VecDeque<(Key, Instant, Arc<Window>)>,
    running: HashMap<Key, watch::Sender<Option<Shared>>>,
}

#[derive(Debug)]
pub(in crate::metrics::store) struct Cache {
    entries: Mutex<Entries>,
    large: Semaphore,
    #[cfg(test)]
    scans: std::sync::atomic::AtomicUsize,
}

impl Cache {
    pub(in crate::metrics::store) fn new() -> Self {
        Self {
            entries: Mutex::default(),
            large: Semaphore::new(2),
            #[cfg(test)]
            scans: Default::default(),
        }
    }

    pub(in crate::metrics::store) fn clear(&self) {
        let old = std::mem::take(&mut *self.entries.lock().unwrap());
        drop(old);
    }

    async fn get(
        self: &Arc<Self>,
        key: Key,
        load: impl Future<Output = Result<Window, AppError>> + Send + 'static,
    ) -> Result<Arc<Window>, AppError> {
        let mut rx = {
            let mut entries = self.entries.lock().unwrap();
            entries.ready.retain(|(k, at, _)| at.elapsed() < k.ttl());
            if let Some((_, _, window)) = entries.ready.iter().find(|(k, _, _)| *k == key) {
                return Ok(window.clone());
            }
            if let Some(tx) = entries.running.get(&key) {
                tx.subscribe()
            } else {
                let (tx, rx) = watch::channel(None);
                entries.running.insert(key.clone(), tx.clone());
                let cache = self.clone();
                // A disconnected first caller must not restart the scan for the others.
                tokio::spawn(async move {
                    let _permit = if key.seconds >= DAY {
                        Some(cache.large.acquire().await.unwrap())
                    } else {
                        None
                    };
                    let result = load.await.map(Arc::new).map_err(|e| e.to_string());
                    let mut entries = cache.entries.lock().unwrap();
                    // Clear detaches old senders, including any still in the queue.
                    if !entries
                        .running
                        .get(&key)
                        .is_some_and(|current| current.same_channel(&tx))
                    {
                        return;
                    }
                    entries.running.remove(&key);
                    if let Ok(window) = &result {
                        if entries.ready.len() == 8 {
                            entries.ready.pop_front();
                        }
                        entries
                            .ready
                            .push_back((key, Instant::now(), window.clone()));
                    }
                    tx.send_replace(Some(result));
                });
                rx
            }
        };
        rx.wait_for(Option::is_some)
            .await
            .map_err(|_| AppError::Internal("LLM metrics cleared".into()))?
            .as_ref()
            .unwrap()
            .clone()
            .map_err(AppError::Internal)
    }
}

impl MetricsStore {
    pub(in crate::metrics) async fn llm_window(
        &self,
        seconds: i64,
        end: Option<i64>,
        step: Option<i64>,
    ) -> Result<Arc<Window>, AppError> {
        self.filtered_window(seconds, end, step, Filter::default())
            .await
    }

    pub(in crate::metrics::store) async fn filtered_window(
        &self,
        seconds: i64,
        end: Option<i64>,
        step: Option<i64>,
        filter: Filter,
    ) -> Result<Arc<Window>, AppError> {
        let until = window_end(end)?;
        let step = step.unwrap_or_else(|| {
            let step = parse_duration_to_secs(&default_step_label(seconds)).unwrap();
            // Rankings accept a year. Keep their unused series as small as a chart.
            step.max(seconds / 2048)
        });
        let key = Key {
            seconds,
            end: end.map(|_| until),
            step,
            filter: filter.clone(),
        };
        let store = self.clone();
        self.llm_cache
            .get(key, async move {
                store
                    .read_filtered(seconds, until, step, PAGE_TIMEOUT, filter)
                    .await
            })
            .await
    }

    pub(in crate::metrics) async fn read_llm(
        &self,
        seconds: i64,
        end: i64,
        step: i64,
        timeout: Duration,
    ) -> Result<Window, AppError> {
        self.read_filtered(seconds, end, step, timeout, Filter::default())
            .await
    }

    async fn read_filtered(
        &self,
        seconds: i64,
        end: i64,
        step: i64,
        timeout: Duration,
        filter: Filter,
    ) -> Result<Window, AppError> {
        #[cfg(test)]
        self.llm_cache
            .scans
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let deadline = Instant::now() + timeout;
        self.timed_read(timeout, move |c| {
            c.pragma_update(None, "query_only", true)?;
            scan_filtered(c, end - seconds, end, step, deadline, &filter)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDirectory;
    use std::sync::atomic::Ordering;
    use tokio::sync::oneshot;

    fn fixture() -> (TestDirectory, MetricsStore, i64) {
        let dir = TestDirectory::new().unwrap();
        let store = MetricsStore::new(dir.path().join("metrics.db"), 7);
        let end = chrono::Utc::now().timestamp();
        store.open().unwrap().execute(
            "INSERT INTO llm_request_metrics(timestamp,route_type,status,http_status,share_id,actual_model)
             VALUES(?1-1,'direct','error',504,'s','m')",[end]).unwrap();
        (dir, store, end)
    }

    #[tokio::test]
    async fn concurrent_endpoints_share_one_scan_until_expiry_or_clear() {
        let (_dir, store, end) = fixture();
        let scans = || store.llm_cache.scans.load(Ordering::Relaxed);
        let (snapshot, series, models, shares, unserved, reliability) = tokio::join!(
            store.llm_snapshot_at(DAY, Some(end)),
            store.series("24h".into(), "5m".into(), Some("llm".into()), Some(end)),
            store.llm_top("1d".into(), "tokens".into(), 10, Some(end)),
            store.llm_top("24h".into(), "share-performance".into(), 50, Some(end)),
            store.llm_unserved("24h".into(), 20, Some(end)),
            store.llm_reliability("24h".into(), 10, Some(end)),
        );
        assert_eq!(snapshot.unwrap().service.failed, 1);
        assert_eq!(
            series
                .unwrap()
                .llm
                .iter()
                .map(|p| p.service.failed)
                .sum::<u64>(),
            1
        );
        assert_eq!(models.unwrap().items[0].key, "m");
        assert_eq!(shares.unwrap().items[0].key, "s");
        assert_eq!(unserved.unwrap().total_requests, 1);
        assert_eq!(reliability.unwrap().total_requests, 1);
        assert_eq!(scans(), 1);
        store.llm_snapshot_at(DAY, Some(end)).await.unwrap();
        assert_eq!(scans(), 1);
        store.llm_cache.entries.lock().unwrap().ready[0].1 -= Duration::from_secs(30);
        store.llm_snapshot_at(DAY, Some(end)).await.unwrap();
        assert_eq!(scans(), 2);
        store.clear().await.unwrap();
        assert_eq!(
            store
                .llm_snapshot_at(DAY, Some(end))
                .await
                .unwrap()
                .service
                .failed,
            0
        );
        assert_eq!(scans(), 3);
    }

    #[tokio::test]
    async fn clear_during_load_cannot_repopulate_or_replace_the_new_window() {
        let (_dir, store, end) = fixture();
        let key = Key {
            seconds: DAY,
            end: Some(end),
            step: 300,
            filter: Filter::default(),
        };
        let (started, wait) = oneshot::channel();
        let (release, blocked) = oneshot::channel();
        let reader = store.clone();
        let cache = store.llm_cache.clone();
        let old = tokio::spawn(async move {
            cache
                .get(key, async move {
                    let old = reader.read_llm(DAY, end, 300, PAGE_TIMEOUT).await?;
                    assert_eq!(old.snapshot.service.failed, 1);
                    started.send(()).unwrap();
                    blocked.await.unwrap();
                    Ok(old)
                })
                .await
        });
        wait.await.unwrap();
        store.clear().await.unwrap();
        let new = store.llm_window(DAY, Some(end), None).await.unwrap();
        release.send(()).unwrap();
        assert!(old.await.unwrap().is_err());
        assert_eq!(new.snapshot.service.failed, 0);
        assert!(Arc::ptr_eq(
            &new,
            &store.llm_window(DAY, Some(end), None).await.unwrap()
        ));
    }

    #[tokio::test]
    async fn errors_are_retried_and_sampler_bypasses_the_page_cache() {
        let (_dir, store, _) = fixture();
        let c = store.open().unwrap();
        c.execute_batch("DROP VIEW llm_analytics").unwrap();
        assert!(store.llm_snapshot_at(DAY, None).await.is_err());
        init_metrics_db(&c).unwrap();
        assert_eq!(
            store
                .llm_snapshot_at(DAY, None)
                .await
                .unwrap()
                .service
                .failed,
            1
        );
        c.execute("DELETE FROM llm_request_metrics", []).unwrap();
        assert_eq!(store.llm_snapshot(DAY).await.unwrap().service.failed, 0);
        assert_eq!(
            store
                .llm_snapshot_at(DAY, None)
                .await
                .unwrap()
                .service
                .failed,
            1
        );
        assert_eq!(store.llm_cache.scans.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn distinct_ends_keep_only_the_latest_eight_finished_windows() {
        let (_dir, store, end) = fixture();
        for (seconds, ttl) in [(7 * DAY, 60), (DAY, 30), (6 * 3600, 5)] {
            assert_eq!(
                Key {
                    seconds,
                    end: None,
                    step: 60,
                    filter: Filter::default(),
                }
                .ttl(),
                Duration::from_secs(ttl)
            );
        }
        for i in 0..9 {
            let w = store.llm_snapshot_at(7 * DAY, Some(end - i)).await.unwrap();
            assert_eq!(w.window_end, end - i);
            assert_eq!(w.service.failed, u64::from(i == 0));
        }
        let entries = store.llm_cache.entries.lock().unwrap();
        assert_eq!(entries.ready.len(), 8);
        assert_eq!(entries.ready.front().unwrap().0.end, Some(end - 1));
    }

    #[tokio::test]
    async fn only_two_large_windows_run_and_short_reads_do_not_queue_behind_them() {
        let (_dir, store, end) = fixture();
        let permits = store.llm_cache.large.acquire_many(2).await.unwrap();
        let mut jobs = Vec::new();
        for i in 0..3 {
            let s = store.clone();
            jobs.push(tokio::spawn(async move {
                s.llm_snapshot_at(DAY, Some(end - i)).await.unwrap()
            }));
        }
        while store.llm_cache.entries.lock().unwrap().running.len() < 3 {
            tokio::task::yield_now().await;
        }
        store.llm_snapshot_at(300, None).await.unwrap();
        assert_eq!(store.llm_cache.scans.load(Ordering::Relaxed), 1);
        drop(permits);
        for job in jobs {
            job.await.unwrap();
        }
        assert_eq!(store.llm_cache.scans.load(Ordering::Relaxed), 4);
    }
}
