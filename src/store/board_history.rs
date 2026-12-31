use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::Mutex;
use tokio::task::yield_now;
use tokio::time::Instant;

use super::{
    AppError, AppStore, HealthTimelineBucket, ShareDescriptor, installation_health_minutes_24h,
    list_installation_health_timeline_24h, list_share_health_timeline_24h, share_availability,
};

#[derive(Default)]
pub struct BoardHistoryCache {
    latest: Mutex<Option<(Instant, Arc<BoardHistory>)>>,
    refresh: Mutex<()>,
}

#[derive(Default)]
pub(super) struct BoardHistory {
    pub(super) availability: HashMap<String, share_availability::Summary>,
    pub(super) share_timeline: HashMap<String, Vec<HealthTimelineBucket>>,
    pub(super) installation_timeline: HashMap<String, Vec<HealthTimelineBucket>>,
    pub(super) installation_minutes: HashMap<String, (usize, usize)>,
}

impl BoardHistoryCache {
    pub(super) async fn get_or_refresh(
        &self,
        load: impl Future<Output = Result<BoardHistory, AppError>>,
    ) -> Result<Arc<BoardHistory>, AppError> {
        let _refresh = match self.refresh.try_lock() {
            Ok(guard) => guard,
            Err(_) => {
                // On-demand history may be hours old after an idle period.
                if let Some((at, history)) = self.latest.lock().await.as_ref()
                    && at.elapsed() <= Duration::from_secs(120)
                {
                    return Ok(history.clone());
                }
                self.refresh.lock().await
            }
        };
        // The previous refresh may have completed while we waited.
        let cached = self.latest.lock().await.clone();
        if let Some((at, history)) = &cached
            && at.elapsed() < Duration::from_secs(30)
        {
            return Ok(history.clone());
        }
        match load.await {
            Ok(history) => {
                let history = Arc::new(history);
                *self.latest.lock().await = Some((Instant::now(), history.clone()));
                Ok(history)
            }
            Err(error) => {
                let Some((_, history)) = cached else {
                    return Err(error);
                };
                tracing::warn!(%error, "dashboard history refresh failed, using previous values");
                Ok(history)
            }
        }
    }
}

pub(super) async fn load(
    store: &AppStore,
    shares: &[(String, ShareDescriptor)],
    now: DateTime<Utc>,
) -> Result<BoardHistory, AppError> {
    let mut availability = HashMap::new();
    // Give API requests a turn between bounded reads of the single connection.
    for batch in shares.chunks(5) {
        let ids = batch
            .iter()
            .map(|(_, s)| s.share_id.clone())
            .collect::<Vec<_>>();
        let summaries = share_availability::load(&*store.conn.lock().await, &ids, now.timestamp())?;
        availability.extend(summaries);
        yield_now().await;
    }
    let share_timeline = list_share_health_timeline_24h(&*store.conn.lock().await, now)?;
    yield_now().await;
    let installation_timeline =
        list_installation_health_timeline_24h(&*store.conn.lock().await, now)?;
    yield_now().await;
    let installation_minutes = installation_health_minutes_24h(&*store.conn.lock().await)?;
    Ok(BoardHistory {
        availability,
        share_timeline,
        installation_timeline,
        installation_minutes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{FutureExt, poll};
    use std::future::pending;
    use tokio::time::{advance, timeout};

    #[tokio::test(start_paused = true)]
    async fn history_reuses_all_batches_for_thirty_seconds_then_reloads() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let cache = BoardHistoryCache::default();
        let now = Utc::now();
        let shares = (0..6)
            .map(|i| {
                (
                    "inst".into(),
                    super::super::tests::test_share_descriptor(&format!("s{i}"), "host"),
                )
            })
            .collect::<Vec<_>>();
        {
            let conn = store.conn.lock().await;
            for (_, share) in &shares {
                conn.execute(
                    "INSERT INTO share_health_checks (share_id, checked_at, is_healthy, status)
                     VALUES (?1, ?2, 1, 'healthy')",
                    crate::db::params![share.share_id, now.timestamp()],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO installation_health_checks (installation_id, checked_at, is_healthy, status)
                 VALUES ('inst', ?1, 1, 'healthy')",
                crate::db::params![now.timestamp()],
            ).unwrap();
        }
        let first = cache
            .get_or_refresh(load(&store, &shares, now))
            .await
            .unwrap();
        assert_eq!(first.availability.len(), 6);
        assert_eq!(first.share_timeline.len(), 6);
        assert!(first.installation_timeline.contains_key("inst"));
        assert_eq!(first.installation_minutes["inst"], (1, 1));
        advance(Duration::from_secs(29)).await;
        let hit = cache
            .get_or_refresh(async { panic!("unexpected database read") })
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&first, &hit));
        advance(Duration::from_secs(1)).await;
        let next = cache.get_or_refresh(load(&store, &[], now)).await.unwrap();
        assert!(next.availability.is_empty());
        assert!(!Arc::ptr_eq(&first, &next));
    }

    #[tokio::test(start_paused = true)]
    async fn history_serves_stale_during_refresh_and_after_error() {
        let cache = BoardHistoryCache::default();
        let fail = || async { Err(AppError::Internal("history unavailable".into())) };
        assert!(cache.get_or_refresh(fail()).await.is_err());
        let old = cache
            .get_or_refresh(async { Ok(BoardHistory::default()) })
            .await
            .unwrap();
        advance(Duration::from_secs(30)).await;
        let mut refreshing = Box::pin(cache.get_or_refresh(pending()));
        assert!(poll!(&mut refreshing).is_pending());
        let assert_stale = || {
            let stale = cache
                .get_or_refresh(async { panic!("second refresh") })
                .now_or_never()
                .unwrap()
                .unwrap();
            assert!(Arc::ptr_eq(&stale, &old));
        };
        assert_stale();
        advance(Duration::from_secs(30)).await;
        assert_stale();
        advance(Duration::from_secs(60)).await;
        assert_stale();
        drop(refreshing);
        advance(Duration::from_secs(24 * 60 * 60)).await;
        let fallback = cache.get_or_refresh(fail()).await.unwrap();
        assert!(Arc::ptr_eq(&fallback, &old));
        let next = cache
            .get_or_refresh(async { Ok(BoardHistory::default()) })
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&next, &old));
    }

    #[tokio::test(start_paused = true)]
    async fn history_older_than_two_minutes_waits_for_one_refresh() {
        let cache = BoardHistoryCache::default();
        let old = cache
            .get_or_refresh(async { Ok(BoardHistory::default()) })
            .await
            .unwrap();
        advance(Duration::from_millis(120_001)).await;
        let mut first = Box::pin(cache.get_or_refresh(async {
            yield_now().await;
            Ok(BoardHistory::default())
        }));
        assert!(poll!(&mut first).is_pending());
        let mut second = Box::pin(cache.get_or_refresh(async { panic!("duplicate refresh") }));
        assert!(poll!(&mut second).is_pending());
        let fresh = first.await.unwrap();
        let waited = timeout(Duration::from_secs(1), second)
            .await
            .unwrap()
            .unwrap();
        assert!(!Arc::ptr_eq(&old, &fresh));
        assert!(Arc::ptr_eq(&fresh, &waited));
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_refresh_of_history_older_than_two_minutes_hands_off_to_waiter() {
        let cache = BoardHistoryCache::default();
        let old = cache
            .get_or_refresh(async { Ok(BoardHistory::default()) })
            .await
            .unwrap();
        advance(Duration::from_secs(121)).await;
        let mut first = Box::pin(cache.get_or_refresh(pending()));
        assert!(poll!(&mut first).is_pending());
        let mut second = Box::pin(cache.get_or_refresh(async { Ok(BoardHistory::default()) }));
        assert!(poll!(&mut second).is_pending());
        drop(first);
        let fresh = timeout(Duration::from_secs(1), second)
            .await
            .unwrap()
            .unwrap();
        assert!(!Arc::ptr_eq(&old, &fresh));
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_cold_history_refresh_hands_off_to_one_waiter() {
        let cache = BoardHistoryCache::default();
        let mut first = Box::pin(cache.get_or_refresh(pending()));
        assert!(poll!(&mut first).is_pending());
        let mut second = Box::pin(cache.get_or_refresh(async { Ok(BoardHistory::default()) }));
        let mut third = Box::pin(cache.get_or_refresh(async { panic!("duplicate cold load") }));
        assert!(poll!(&mut second).is_pending());
        assert!(poll!(&mut third).is_pending());
        drop(first);
        let (a, b) = timeout(Duration::from_secs(1), async {
            tokio::join!(second, third)
        })
        .await
        .unwrap();
        assert!(Arc::ptr_eq(&a.unwrap(), &b.unwrap()));
    }
}
