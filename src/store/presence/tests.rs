use super::*;
use crate::notifications::{
    ClientNotificationClaim, ClientNotificationPolicy, NotificationTemplateContext,
};
use crate::store::{
    get_installation, materialize_offline_events_before_cleanup_tx,
    record_installation_heartbeat_presence, tests::test_config,
};
use chrono::Duration;

fn entry(failing: bool, at: i64) -> Evidence {
    Evidence {
        entry_since: failing.then_some(at),
        main_site_since: failing.then_some(at),
        entry_end: if failing { 0 } else { at },
        ..Default::default()
    }
}

#[test]
fn only_interruptions_advance_the_floor_and_it_never_moves_back() {
    let healthy = State::default().advance(80, Evidence::default(), 3, 0);
    assert_eq!(healthy.presence_floor, 0);
    let down = healthy.advance(110, entry(true, 100), 3, 0);
    assert_eq!(down.presence_floor, 110);
    let up = down.advance(150, entry(false, 135), 3, 0);
    assert_eq!(up.presence_floor, 135);
    // The same recovery never grants a second grace period.
    assert_eq!(up.advance(900, entry(false, 135), 3, 0).presence_floor, 135);
    let mut db = Evidence {
        database_stuck: true,
        ..entry(true, 160)
    };
    let stuck = up.advance(210, db, 3, 3);
    assert_eq!(stuck.presence_floor, 210);
    db.database_stuck = false;
    db.database_end = 222;
    let resumed = stuck.advance(240, db, 3, 3);
    assert_eq!(resumed.presence_floor, 222);
    assert_eq!(resumed.advance(900, db, 3, 3).presence_floor, 222);
    assert_eq!(
        resumed.advance(190, entry(true, 180), 3, 0).presence_floor,
        222
    );
}

#[test]
fn clients_that_get_through_disprove_an_ongoing_entry_failure() {
    let failure = entry(true, 100);
    let first = State::default().advance(140, failure, 3, 1);
    assert_eq!(first.presence_floor, 140);
    assert_eq!(first.advance(160, failure, 2, 1).presence_floor, 160);
    assert_eq!(first.advance(160, failure, 3, 2).presence_floor, 140);
    assert_eq!(first.advance(160, failure, 1, 1).presence_floor, 140);
    // One of three is enough after an hour, but none never is.
    let floor = |now, heard| first.advance(now, failure, 3, heard).presence_floor;
    assert_eq!(floor(3699, 1), 3699);
    assert_eq!(floor(3700, 1), 140);
    assert_eq!(floor(3700, 0), 3700);
}

fn at(minute: u32, second: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 29, 17, minute, second)
        .unwrap()
}

struct Fixture {
    store: AppStore,
    policy: ClientNotificationPolicy,
    evidence: Arc<Mutex<Evidence>>,
}

impl Fixture {
    async fn new() -> Self {
        let mut store = AppStore::new_in_memory_for_tests().unwrap();
        let evidence = Arc::new(Mutex::new(Evidence::default()));
        let sample = evidence.clone();
        store.presence = Arc::new(Presence {
            read: Box::new(move || *sample.lock().unwrap()),
            ..Default::default()
        });
        let config = test_config("presence");
        let policy = ClientNotificationPolicy::for_runtime(&config.client_notifications, &config).0;
        store
            .sync_client_notification_runtime(
                &policy,
                &NotificationTemplateContext::from_config(&config),
                at(8, 0),
            )
            .await
            .unwrap();
        Self {
            store,
            policy,
            evidence,
        }
    }

    async fn heartbeat(&self, id: &str, now: DateTime<Utc>) {
        let conn = self.store.conn.lock().await;
        conn.execute(
            "INSERT OR IGNORE INTO installations (
                 id, public_key, platform, app_version, owner_email, owner_verified_at,
                 created_at, last_seen_at, client_activated_at, control_secret_b64
             ) VALUES (?1, ?1, 'linux', '1', 'owner@example.com', ?2, ?2, ?2, ?2, ?1)",
            params![id, now.to_rfc3339()],
        )
        .unwrap();
        let installation = get_installation(&conn, id).unwrap().unwrap();
        record_installation_heartbeat_presence(&conn, &installation, now, None).unwrap();
    }

    async fn scan(&self, now: DateTime<Utc>) -> u64 {
        let stats = self
            .store
            .reconcile_client_notification_events(&self.policy, now)
            .await
            .unwrap();
        assert_eq!(stats.recovered, 0);
        stats.offline_events
    }

    async fn assert_quiet(&self, clients: i64) {
        let conn = self.store.conn.lock().await;
        let online: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM installation_notification_state
             WHERE presence_state = 'online' AND offline_episode = 0 AND last_recovered_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(online, clients);
        for table in [
            "user_notification_events",
            "client_notification_events",
            "operator_alert_signal_outbox",
            "client_chat_system_outbox",
            "chat_messages",
        ] {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "{table}");
        }
    }

    async fn caddy_outage() -> Self {
        let fixture = Self::new().await;
        for (id, second) in [("one", 15), ("two", 31), ("three", 57)] {
            fixture.heartbeat(id, at(9, second)).await;
        }
        *fixture.evidence.lock().unwrap() = entry(true, at(10, 6).timestamp());
        for now in [at(12, 16), at(12, 36), at(13, 16)] {
            assert_eq!(fixture.scan(now).await, 0);
        }
        fixture.assert_quiet(3).await;
        *fixture.evidence.lock().unwrap() = entry(false, at(13, 26).timestamp());
        fixture
    }
}

#[tokio::test]
async fn caddy_drill_produces_neither_offline_nor_recovery_notices() {
    let fixture = Fixture::caddy_outage().await;
    for minute in 13..=16 {
        for id in ["one", "two", "three"] {
            fixture.heartbeat(id, at(minute, 40)).await;
        }
        assert_eq!(fixture.scan(at(minute, 56)).await, 0);
    }
    fixture.assert_quiet(3).await;
}

#[tokio::test]
async fn stopped_client_gets_one_episode_180_seconds_after_entry_recovery() {
    let fixture = Fixture::caddy_outage().await;
    for minute in 13..=15 {
        for id in ["one", "two"] {
            fixture.heartbeat(id, at(minute, 40)).await;
        }
        assert_eq!(fixture.scan(at(minute, 56)).await, 0);
    }
    assert_eq!(fixture.scan(at(16, 25)).await, 0);
    fixture.assert_quiet(3).await;
    assert_eq!(fixture.scan(at(16, 26)).await, 1);
    assert_eq!(fixture.scan(at(16, 46)).await, 0);
    let conn = fixture.store.conn.lock().await;
    let (count, id, episode, snapshot): (i64, String, i64, String) = conn.query_row(
        "SELECT COUNT(*), installation_id, episode, snapshot_json FROM client_notification_events",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).unwrap();
    assert_eq!((count, id.as_str(), episode), (1, "three", 1));
    let snapshot: serde_json::Value = serde_json::from_str(&snapshot).unwrap();
    assert_eq!(snapshot["lastHeartbeatAt"], serde_json::json!(at(9, 57)));
}

#[tokio::test]
async fn healthy_platform_still_reports_at_the_180_second_boundary() {
    let fixture = Fixture::new().await;
    fixture.heartbeat("one", at(9, 15)).await;
    assert_eq!(fixture.scan(at(12, 14)).await, 0);
    assert_eq!(fixture.scan(at(12, 15)).await, 1);
}

#[tokio::test]
async fn api_only_outage_pauses_offline_detection_but_does_not_filter_billing() {
    let fixture = Fixture::new().await;
    let since = at(10, 0);
    for id in ["one", "two", "three"] {
        fixture.heartbeat(id, since).await;
    }
    *fixture.evidence.lock().unwrap() = Evidence {
        entry_since: Some(since.timestamp()),
        ..Default::default()
    };
    fixture.heartbeat("one", at(10, 10)).await;
    {
        let conn = fixture.store.conn.lock().await;
        assert_eq!(
            fixture.store.presence.floor(&conn, at(10, 20)).unwrap(),
            at(10, 20)
        );
    }
    fixture.heartbeat("two", at(10, 30)).await;
    let conn = fixture.store.conn.lock().await;
    assert_eq!(fixture.store.entry_heartbeats_tx(&conn).unwrap(), None);
    assert_eq!(
        fixture.store.presence.floor(&conn, at(10, 40)).unwrap(),
        at(10, 20)
    );
}

#[tokio::test]
async fn billing_gets_the_actual_heartbeat_counts_even_after_an_hour() {
    let fixture = Fixture::new().await;
    let since = at(10, 0);
    for id in ["one", "two", "three"] {
        fixture.heartbeat(id, since).await;
    }
    let counts = || async {
        let conn = fixture.store.conn.lock().await;
        fixture.store.entry_heartbeats_tx(&conn).unwrap()
    };
    assert_eq!(counts().await, None);
    *fixture.evidence.lock().unwrap() = entry(true, since.timestamp());
    fixture.heartbeat("one", since + Duration::hours(2)).await;
    assert_eq!(counts().await, Some((3, 1)));
    fixture.heartbeat("two", since + Duration::hours(2)).await;
    assert_eq!(counts().await, Some((3, 2)));
}

#[tokio::test]
async fn failed_loopback_does_not_hide_a_real_offline_client() {
    let fixture = Fixture::new().await;
    for (id, last) in [("one", at(10, 7)), ("two", at(10, 6)), ("three", at(9, 15))] {
        fixture.heartbeat(id, last).await;
    }
    *fixture.evidence.lock().unwrap() = entry(true, at(10, 6).timestamp());
    assert_eq!(fixture.scan(at(12, 16)).await, 0);
    for minute in 12..=14 {
        for id in ["one", "two"] {
            fixture.heartbeat(id, at(minute, 30)).await;
        }
        assert_eq!(fixture.scan(at(minute, 36)).await, 0);
    }
    assert_eq!(fixture.scan(at(15, 15)).await, 0);
    assert_eq!(fixture.scan(at(15, 16)).await, 1);
}

#[tokio::test]
async fn queued_scan_reads_both_clock_and_pause_after_acquiring_the_connection() {
    let fixture = Fixture::new().await;
    fixture.heartbeat("one", at(9, 15)).await;
    let busy = fixture.store.conn.lock().await;
    let clock = std::cell::Cell::new(None);
    let scan = fixture
        .store
        .reconcile_client_presence(&fixture.policy, || clock.get().unwrap());
    tokio::pin!(scan);
    assert!(futures_util::poll!(&mut scan).is_pending());
    let resumed = at(13, 16);
    fixture.evidence.lock().unwrap().database_end = resumed.timestamp();
    clock.set(Some(resumed));
    drop(busy);
    assert_eq!(scan.await.unwrap().offline_events, 0);
    assert_eq!(fixture.scan(at(13, 36)).await, 0);
    fixture.assert_quiet(1).await;
    assert_eq!(fixture.scan(at(16, 16)).await, 1);
}

#[tokio::test]
async fn cleanup_checks_even_before_the_first_scan_and_shares_the_floor() {
    for interrupted in [true, false] {
        let fixture = Fixture::new().await;
        let last = at(9, 15);
        fixture.heartbeat("one", last).await;
        if interrupted {
            *fixture.evidence.lock().unwrap() = entry(true, at(10, 6).timestamp());
        }
        let now = last + Duration::minutes(62);
        let cleanup = fixture.store.clone();
        let conn = cleanup.conn.lock().await;
        let tx = conn.unchecked_transaction().unwrap();
        materialize_offline_events_before_cleanup_tx(
            &tx,
            &cleanup.presence,
            3600,
            fixture.policy.cooldown_secs,
            now,
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);
        if interrupted {
            *fixture.evidence.lock().unwrap() = Evidence::default();
            assert_eq!(fixture.scan(now + Duration::seconds(20)).await, 0);
            fixture.assert_quiet(1).await;
        } else {
            let conn = fixture.store.conn.lock().await;
            let events: i64 = conn.query_row(
                "SELECT COUNT(*) FROM client_notification_events WHERE kind = 'client_offline' AND episode = 1",
                [], |row| row.get(0),
            ).unwrap();
            assert_eq!(events, 1);
        }
    }
}

#[tokio::test]
async fn both_offline_paths_use_the_floor_and_preserve_a_later_queue_deadline() {
    for cleanup in [false, true] {
        for cooldown in [false, true] {
            let f = Fixture::new().await;
            let now = at(30, 0);
            f.heartbeat("one", at(9, 20)).await;
            *f.evidence.lock().unwrap() = Evidence {
                entry_end: at(26, 0).timestamp(),
                ..Default::default()
            };
            if cooldown {
                f.store
                    .conn
                    .lock()
                    .await
                    .execute(
                        "UPDATE installation_notification_state SET last_offline_event_at=?1",
                        params![at(20, 0).to_rfc3339()],
                    )
                    .unwrap();
            }
            if cleanup {
                let conn = f.store.conn.lock().await;
                materialize_offline_events_before_cleanup_tx(
                    &conn,
                    &f.store.presence,
                    180,
                    1800,
                    now,
                )
                .unwrap();
            } else {
                assert_eq!(f.scan(now).await, 1);
            }
            let c = f.store.conn.lock().await;
            let (status,due): (String,String) = c.query_row("SELECT status,not_before FROM client_notification_events WHERE kind='client_offline'",[],|r| Ok((r.get(0)?,r.get(1)?))).unwrap();
            assert_eq!(status, "pending");
            assert_eq!(
                due,
                if cooldown { at(50, 0) } else { at(36, 0) }.to_rfc3339()
            );
        }
    }
}

#[tokio::test]
async fn a_platform_pause_after_confirmation_blocks_batching_and_the_last_pre_send_check() {
    for database in [false, true] {
        let f = Fixture::new().await;
        let mut config = test_config("presence-delivery");
        config.resend_from = Some("router@example.com".into());
        config.resend_api_key = Some("re_test".into());
        let template = NotificationTemplateContext::from_config(&config);
        f.store
            .sync_client_notification_runtime(&f.policy, &template, at(8, 0))
            .await
            .unwrap();
        let batch = async |now| {
            f.store
                .aggregate_client_notification_batches(&f.policy, &template, now)
                .await
                .unwrap()
                .batches_created
        };
        let claim = async |now| {
            let ClientNotificationClaim::Batch(b) = f
                .store
                .claim_client_notification_batch("worker", now, 90)
                .await
                .unwrap()
            else {
                panic!("expected due offline delivery")
            };
            b
        };
        f.heartbeat("one", at(9, 0)).await;
        f.heartbeat("two", at(11, 0)).await;
        assert_eq!(f.scan(at(14, 0)).await, 2);
        assert_eq!(batch(at(20, 0)).await, 1);
        let b = claim(at(20, 0)).await;
        assert!(
            f.store
                .validate_client_notification_batch(&b.id, "worker", &f.policy, at(20, 0))
                .await
                .unwrap()
        );
        *f.evidence.lock().unwrap() = if database {
            Evidence {
                database_stuck: true,
                ..Default::default()
            }
        } else {
            entry(true, at(20, 1).timestamp())
        };
        assert!(
            !f.store
                .start_client_notification_attempt(
                    &b.id,
                    &b.attempt_id,
                    "worker",
                    &f.policy,
                    at(20, 1)
                )
                .await
                .unwrap()
        );
        let retry = claim(at(20, 31)).await;
        assert!(
            !f.store
                .validate_client_notification_batch(&retry.id, "worker", &f.policy, at(20, 31))
                .await
                .unwrap()
        );
        assert_eq!(batch(at(22, 0)).await, 0);
        *f.evidence.lock().unwrap() = if database {
            Evidence {
                database_end: at(22, 10).timestamp(),
                ..Default::default()
            }
        } else {
            entry(false, at(22, 10).timestamp())
        };
        let retry = claim(at(22, 10)).await;
        assert!(
            !f.store
                .validate_client_notification_batch(&retry.id, "worker", &f.policy, at(22, 10))
                .await
                .unwrap()
        );
        assert_eq!(batch(at(25, 9)).await, 0);
        {
            let c = f.store.conn.lock().await;
            let (attempts, next): (i64, String) = c
                .query_row(
                    "SELECT attempts,next_attempt_at FROM notification_deliveries WHERE id=?1",
                    params![b.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(attempts, 0);
            assert_eq!(next, at(22, 40).to_rfc3339());
            let cancelled: i64 = c.query_row("SELECT COUNT(*) FROM notification_delivery_attempts WHERE status='cancelled' AND started_at IS NULL", [], |r| r.get(0)).unwrap();
            assert_eq!(cancelled, 3);
        }
        let retry = claim(at(25, 10)).await;
        assert_eq!(retry.id, b.id);
        assert!(
            f.store
                .validate_client_notification_batch(&retry.id, "worker", &f.policy, at(25, 10))
                .await
                .unwrap()
        );
        assert!(
            f.store
                .start_client_notification_attempt(
                    &retry.id,
                    &retry.attempt_id,
                    "worker",
                    &f.policy,
                    at(25, 10)
                )
                .await
                .unwrap()
        );
        assert_eq!(batch(at(25, 10)).await, 1);
        assert_eq!(batch(at(25, 15)).await, 0);
    }
}

#[tokio::test]
async fn removing_a_reconnected_client_ends_observation_without_a_personal_notice() {
    let fixture = Fixture::new().await;
    let store = &fixture.store;
    fixture.heartbeat("one", at(0, 0)).await;
    for minute in [3, 10] {
        fixture.scan(at(minute, 0)).await;
        fixture.heartbeat("one", at(minute + 2, 0)).await;
        fixture.heartbeat("one", at(minute + 4, 0)).await;
        store
            .reconcile_client_notification_events(&fixture.policy, at(minute + 4, 0))
            .await
            .unwrap();
    }
    let c = store.conn.lock().await;
    crate::store::enqueue_removed_client_operator_signal_tx(&c, "one", at(16, 0)).unwrap();
    let result: (i64, i64) = c
        .query_row(
            "SELECT
        (SELECT count(*) FROM user_notification_events WHERE category='client'),
        (SELECT count(*) FROM operator_alert_signal_outbox WHERE transition='resolved' AND
          json_extract(details_json,'$.presenceEvent')='ended')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(result, (3, 1));
}
