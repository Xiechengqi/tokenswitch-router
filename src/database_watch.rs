//! Measure only the wait for the shared application connection. The alert
//! lives in the metrics database and does not depend on the sample collector.
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use serde::Serialize;
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use tracing::{error, warn};

use crate::alerting::{
    AlertingService,
    models::{AlertCondition, AlertConditions},
};
use crate::database_lock::Blocker;
use crate::store::AppStore;

pub(crate) const SCOPE: &str = "database";
pub(crate) const KIND: &str = "router_database_stuck";
const FINGERPRINT: &str = "router_database_stuck:router:router";
const PERIOD: Duration = Duration::from_secs(5);
const LIMIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Check {
    #[default]
    Unknown,
    Stuck(i64, Option<Blocker>),
    Fast {
        first: i64,
        count: u8,
    },
}

impl Check {
    // Only completed acquisitions advance the streak. Wall time labels events,
    // but never determines whether a wait crossed either threshold.
    fn observe(self, since: i64, elapsed: Duration, acquired: Option<i64>) -> Self {
        match acquired {
            None if elapsed >= LIMIT => match self {
                Self::Stuck(..) => self,
                _ => Self::Stuck(since, None),
            },
            Some(at) if elapsed <= PERIOD => match self {
                Self::Fast { first, count } => Self::Fast {
                    first,
                    count: (count + 1).min(3),
                },
                _ => Self::Fast {
                    first: at,
                    count: 1,
                },
            },
            _ => Self::Unknown,
        }
    }

    fn conditions(self) -> AlertConditions {
        let mut result = AlertConditions::default();
        match self {
            Self::Stuck(since, blocker) => {
                let mut details = serde_json::json!({ "since": since });
                if let Some(Blocker {
                    site: (file, line),
                    state,
                    secs,
                }) = blocker
                {
                    details["blocker"] = serde_json::json!({
                        "location": format!("{file}:{line}"), "state": state, "secs": secs,
                    });
                }
                result.firing.push(AlertCondition {
                    fingerprint: FINGERPRINT.into(),
                    scope: SCOPE.into(),
                    kind: KIND.into(),
                    entity_kind: "router".into(),
                    entity_id: Some("router".into()),
                    severity: "critical".into(),
                    title: "Main database not responding".into(),
                    message: "Router has waited at least 30 seconds for the main database".into(),
                    details,
                });
            }
            Self::Fast { first, count: 3 } => {
                result.recovered_at.insert(FINGERPRINT.into(), first);
            }
            _ => {
                result.unavailable.insert(FINGERPRINT.into());
            }
        }
        result
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum Status {
    Responding { last_wait_ms: u64, hour_max_ms: u64 },
    Stuck { since: i64 },
}

#[derive(Debug, Default)]
pub(crate) struct DatabaseWatch {
    status: Mutex<Option<Status>>,
    last_pause_end: AtomicI64,
}

impl DatabaseWatch {
    pub(crate) fn snapshot(&self) -> Option<Status> {
        *self.status.lock().unwrap()
    }

    pub(crate) fn last_pause_end(&self) -> i64 {
        self.last_pause_end.load(Ordering::Relaxed)
    }

    fn record_pause(&self, elapsed: Duration, now: i64) {
        if elapsed >= LIMIT {
            self.last_pause_end.fetch_max(now, Ordering::Relaxed);
        }
    }

    async fn probe(&self, store: &AppStore, tx: watch::Sender<(Check, i64)>) {
        let mut scheduled = Instant::now();
        let mut check = Check::Unknown;
        loop {
            let start = Instant::now();
            let since = Utc::now().timestamp();
            // A late wake can hide a Router pause even when the lock is free.
            self.record_pause(start.duration_since(scheduled), since);
            let mut tick = interval_at(start + PERIOD, PERIOD);
            tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
            // Exclude this exact call site from the queue diagnosis.
            let probe = (file!(), line!() + 1);
            let lock = store.conn.lock();
            tokio::pin!(lock);
            loop {
                // Keep polling the same queue entry. No other await in this
                // loop, even if reconciliation is waiting on settings or disk.
                let acquired = tokio::select! {
                    biased;
                    guard = &mut lock => { drop(guard); true }
                    _ = tick.tick() => false,
                };
                let elapsed = start.elapsed();
                let now = Utc::now().timestamp();
                let reported = matches!(check, Check::Stuck(..));
                check = check.observe(since, elapsed, acquired.then_some(now));
                // The release can win the same poll as an overdue tick.
                // Record that long wait without firing after it has ended.
                if !reported && elapsed >= LIMIT {
                    if let Check::Stuck(_, ref mut blocker) = check
                        && let Some(found) = store.conn.blocker(probe)
                    {
                        *blocker = Some(found);
                        let (file, line) = found.site;
                        error!(
                            wait_secs = elapsed.as_secs(),
                            location = %format_args!("{file}:{line}"),
                            state = found.state,
                            secs = found.secs,
                            "long wait for the main database"
                        );
                    } else {
                        error!(
                            wait_secs = elapsed.as_secs(),
                            "long wait for the main database"
                        );
                    }
                }
                if acquired {
                    // One probe every 5 seconds misses the peaks in between.
                    // The lock itself sees every wait.
                    let status = Status::Responding {
                        last_wait_ms: elapsed.as_millis() as u64,
                        hour_max_ms: store.conn.longest_wait().as_millis() as u64,
                    };
                    self.record_pause(elapsed, now);
                    *self.status.lock().unwrap() = Some(status);
                    if elapsed >= LIMIT {
                        warn!(
                            wait_secs = elapsed.as_secs(),
                            "main database responded again"
                        );
                    }
                } else if let Check::Stuck(since, _) = check
                    && !reported
                {
                    *self.status.lock().unwrap() = Some(Status::Stuck { since });
                }
                tx.send_replace((check, now));
                if acquired {
                    break;
                }
            }
            scheduled = tick.tick().await;
        }
    }

    pub(crate) async fn run(
        self: Arc<Self>,
        store: AppStore,
        alerting: Arc<AlertingService>,
    ) -> anyhow::Result<()> {
        let (tx, mut rx) = watch::channel((Check::Unknown, 0));
        // join! polls both branches on every wake and drops both on shutdown.
        // The producer never waits for the consumer.
        tokio::join!(biased; self.probe(&store, tx), async {
            while rx.changed().await.is_ok() {
                let (check, now) = *rx.borrow_and_update();
                if let Err(error) = alerting.reconcile_scope(SCOPE, check.conditions(), now).await {
                    warn!(%error, "database alert reconciliation failed");
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerting::store::AlertStore;
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use crate::test_support::TestDirectory;
    use tokio::time::{advance, timeout};

    #[test]
    fn only_long_waits_or_late_wakes_move_the_pause_end() {
        let watch = DatabaseWatch::default();
        watch.record_pause(Duration::from_secs(29), 100);
        assert_eq!(watch.last_pause_end(), 0);
        watch.record_pause(Duration::from_secs(30), 130);
        watch.record_pause(Duration::ZERO, 135);
        assert_eq!(watch.last_pause_end(), 130);
        watch.record_pause(Duration::from_secs(45), 180);
        assert_eq!(watch.last_pause_end(), 180);
        assert!(watch.snapshot().is_none());
    }

    #[test]
    fn only_current_waits_fire_and_only_three_fast_acquisitions_recover() {
        let mut check = Check::Unknown;
        assert!(check.conditions().unavailable.contains(FINGERPRINT));
        check = check.observe(100, Duration::from_secs(29), None);
        assert!(check.conditions().unavailable.contains(FINGERPRINT));
        check = check.observe(100, LIMIT, None);
        assert_eq!(check.conditions().firing[0].details["since"], 100);
        check = check.observe(100, LIMIT, Some(130));
        assert!(check.conditions().unavailable.contains(FINGERPRINT));
        for at in [135, 140] {
            check = check.observe(at - 5, PERIOD, Some(at));
            assert!(check.conditions().unavailable.contains(FINGERPRINT));
        }
        check = check.observe(140, PERIOD + Duration::from_millis(1), Some(145));
        for at in [150, 155] {
            check = check.observe(at - 5, PERIOD, Some(at));
            assert!(check.conditions().unavailable.contains(FINGERPRINT));
        }
        check = check.observe(155, PERIOD, Some(160));
        assert_eq!(check.conditions().recovered_at[FINGERPRINT], 150);
        assert!(
            check
                .observe(160, LIMIT, Some(190))
                .conditions()
                .firing
                .is_empty()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn restart_keeps_the_original_wait_until_confirmed_recovery() {
        let dir = TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("watch.db"));
        let tick = |now, check: Check| {
            store.reconcile_conditions(
                SCOPE.into(),
                check.conditions(),
                now,
                3600,
                Default::default(),
            )
        };
        let first = Blocker {
            site: ("src/store.rs", 123),
            state: "holding",
            secs: 31,
        };
        let open = tick(130, Check::Stuck(100, Some(first))).await.unwrap();
        assert_eq!(open.len(), 1);
        let mut check = Check::Unknown;
        assert!(tick(200, check).await.unwrap().is_empty());
        let id = &open[0].incident_id;
        let incident = store.incident(id.clone()).await.unwrap().unwrap();
        assert_eq!(incident.status, "firing");
        assert_eq!(incident.details["evaluation"], "unavailable");
        assert_eq!(incident.link.unwrap().href, "/metrics/?tab=router");
        assert!(tick(230, Check::Stuck(200, None)).await.unwrap().is_empty());
        assert_eq!(
            store.incident(id.clone()).await.unwrap().unwrap().details["since"],
            100
        );
        assert_eq!(
            store.incident(id.clone()).await.unwrap().unwrap().details["blocker"],
            open[0].details["blocker"]
        );
        for at in [240, 245] {
            check = check.observe(at, Duration::ZERO, Some(at));
            assert!(tick(at, check).await.unwrap().is_empty());
        }
        let closed = tick(250, check.observe(250, Duration::ZERO, Some(250)))
            .await
            .unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(&closed[0].incident_id, id);
        assert_eq!(closed[0].transition, "resolved");
        assert_eq!(closed[0].details["outageSecs"], 140);
        assert_eq!(closed[0].details["trigger"]["since"], 100);
    }

    fn start(dir: &TestDirectory) -> crate::ServerState {
        let mut cfg = proxy_test_config("database-watch");
        cfg.database.path = dir.path().join("main.db");
        cfg.metrics.db_path = dir.path().join("alerts.db");
        let settings = &mut cfg.metrics.alerting;
        settings.telegram_enabled = true;
        settings.telegram_bot_token = Some("fixture".into());
        settings.telegram_chat_id = Some("fixture".into());
        settings.bark_enabled = true;
        settings.bark_device_key = Some("fixture-key".into());
        proxy_test_state(&cfg, Arc::default())
    }

    fn watch(state: &crate::ServerState) -> tokio::task::JoinHandle<anyhow::Result<()>> {
        crate::spawn_background_task(
            "database watch",
            state.metrics.run_health.clone(),
            state
                .metrics
                .database
                .clone()
                .run(state.store.clone(), state.alerting.clone()),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_connection_cannot_block_either_channel_or_shutdown() {
        let dir = TestDirectory::new().unwrap();
        let state = start(&dir);
        let location = format!("{}:{}", file!(), line!() + 1);
        let busy = state.store.conn.lock().await;
        let task = watch(&state);
        tokio::task::yield_now().await;
        advance(Duration::from_secs(29)).await;
        tokio::task::yield_now().await;
        assert!(state.metrics.database.snapshot().is_none());
        advance(Duration::from_secs(1)).await;
        let store = state.alerting.store();
        let incident = timeout(PERIOD, async {
            loop {
                if let Some(incident) = state
                    .alerting
                    .active_incidents()
                    .await
                    .unwrap()
                    .incidents
                    .pop()
                {
                    break incident;
                }
                advance(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(matches!(
            state.metrics.database.snapshot(),
            Some(Status::Stuck { .. })
        ));
        assert_eq!(incident.kind, KIND);
        assert_eq!(incident.severity, "critical");
        assert_eq!(
            incident.details["blocker"],
            serde_json::json!({
                "location": location, "state": "holding", "secs": 30,
            })
        );
        assert!(incident.copy.action_zh.unwrap().contains(&location));
        let mut channels = Vec::new();
        for _ in 0..2 {
            let claim = store
                .claim_delivery("worker".into(), incident.started_at, 60)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(claim.incident_id, incident.id);
            assert_eq!(claim.path, "/metrics/?tab=router");
            channels.push(claim.channel);
        }
        channels.sort();
        assert_eq!(channels, ["bark", "telegram"]);
        assert!(
            store
                .claim_delivery("worker".into(), incident.started_at, 60)
                .await
                .unwrap()
                .is_none()
        );
        state.metrics.run_health.shutdown.send(true).unwrap();
        timeout(PERIOD, task).await.unwrap().unwrap().unwrap();
        drop(busy);
        assert!(state.store.conn.try_lock().is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_handoff_to_an_unpolled_waiter_names_the_queue_head_once() {
        let dir = TestDirectory::new().unwrap();
        let state = start(&dir);
        let busy = state.store.conn.lock().await;
        let location = format!("{}:{}", file!(), line!() + 1);
        let mut stalled = Box::pin(state.store.conn.lock());
        assert!(futures_util::poll!(&mut stalled).is_pending());
        drop(busy);

        let (tx, rx) = watch::channel((Check::Unknown, 0));
        let mut probe = std::pin::pin!(state.metrics.database.probe(&state.store, tx));
        assert!(futures_util::poll!(&mut probe).is_pending());
        advance(LIMIT).await;
        assert!(futures_util::poll!(&mut probe).is_pending());
        let facts = rx.borrow().0.conditions().firing.remove(0).details;
        assert_eq!(
            facts["blocker"],
            serde_json::json!({
                "location": location, "state": "waiting", "secs": 30,
            })
        );
        let copy = crate::notification_compose::alert_copy(KIND, "", "firing", &facts);
        assert!(
            copy.summary_zh
                .contains(&format!("排在最前面的是 {location}，已等 30 秒。"))
        );
        assert!(
            copy.summary_en
                .contains(&format!("{location} is first in line"))
        );
        advance(PERIOD).await;
        assert!(futures_util::poll!(&mut probe).is_pending());
        assert_eq!(rx.borrow().0.conditions().firing[0].details, facts);
        drop(stalled);
        assert!(futures_util::poll!(&mut probe).is_pending());
        assert!(state.store.conn.try_lock().is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn the_next_waiter_progresses_even_when_reconciliation_is_blocked() {
        let dir = TestDirectory::new().unwrap();
        let state = start(&dir);
        let _settings = state.dynamic.write().await;
        let busy = state.store.conn.lock().await;
        let task = watch(&state);
        tokio::task::yield_now().await;
        advance(LIMIT).await;
        tokio::task::yield_now().await;
        assert!(matches!(
            state.metrics.database.snapshot(),
            Some(Status::Stuck { .. })
        ));
        let next = state.store.conn.lock();
        tokio::pin!(next);
        assert!(futures_util::poll!(&mut next).is_pending());
        drop(busy);
        drop(timeout(PERIOD, next).await.unwrap());
        assert!(matches!(
            state.metrics.database.snapshot(),
            Some(Status::Responding {
                last_wait_ms: 30_000,
                hour_max_ms: 30_000,
            })
        ));
        state.metrics.run_health.shutdown.send(true).unwrap();
        timeout(PERIOD, task).await.unwrap().unwrap().unwrap();
    }
}
