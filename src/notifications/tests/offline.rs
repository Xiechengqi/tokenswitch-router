use super::*;
use crate::db::params;
use crate::store::tests::{heartbeat_at, insert_installation, test_config};
use chrono::Duration as Delta;

struct Outage {
    store: AppStore,
    policy: ClientNotificationPolicy,
    template: NotificationTemplateContext,
    start: DateTime<Utc>,
}

impl Outage {
    async fn new() -> Self {
        let mut config = test_config("offline");
        config.resend_api_key = Some("re_test".into());
        config.resend_from = Some("router@example.com".into());
        let fixture = Self {
            store: AppStore::new_in_memory_for_tests().unwrap(),
            policy: ClientNotificationPolicy::from(&config.client_notifications),
            template: NotificationTemplateContext::from_config(&config),
            start: Utc.with_ymd_and_hms(2026, 12, 30, 10, 50, 0).unwrap(),
        };
        fixture.sync().await;
        fixture.add("one", 0).await;
        fixture
    }

    fn at(&self, secs: i64) -> DateTime<Utc> {
        self.start + Delta::seconds(secs)
    }

    async fn sync(&self) {
        self.store
            .sync_client_notification_runtime(&self.policy, &self.template, self.start)
            .await
            .unwrap();
    }

    async fn add(&self, id: &str, secs: i64) {
        insert_installation(&self.store, id).await;
        self.beat(id, secs).await;
    }

    async fn beat(&self, id: &str, secs: i64) {
        heartbeat_at(&self.store, id, self.at(secs)).await;
    }

    async fn scan(&self, secs: i64) {
        self.store
            .reconcile_client_presence(&self.policy, || self.at(secs))
            .await
            .unwrap();
    }

    async fn back(&self, first: i64) {
        self.beat("one", first).await;
        self.beat("one", first + 120).await;
        self.scan(first + 120).await;
    }

    async fn batch(&self, secs: i64) -> u64 {
        self.store
            .aggregate_client_notification_batches(&self.policy, &self.template, self.at(secs))
            .await
            .unwrap()
            .batches_created
    }

    async fn count(&self, sql: &str) -> i64 {
        self.store
            .conn
            .lock()
            .await
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }

    async fn due(&self, episode: i64) -> DateTime<Utc> {
        let raw: String = self.store.conn.lock().await.query_row(
            "SELECT not_before FROM client_notification_events WHERE installation_id='one' AND episode=?1 AND kind='client_offline'",
            params![episode], |r| r.get(0)).unwrap();
        raw.parse().unwrap()
    }
}

#[tokio::test]
async fn five_minutes_only_rings_the_bell_and_leaves_the_next_outage_due_at_ten() {
    let f = Outage::new().await;
    f.scan(180).await;
    assert_eq!(f.batch(299).await, 0);
    f.back(300).await;
    assert_eq!(f.count("SELECT COUNT(*) FROM user_notification_events WHERE event_kind IN ('client_offline','client_recovered')").await, 2);
    assert_eq!(
        f.count(
            "SELECT COUNT(*) FROM client_notification_events WHERE status='cancelled_recovered'"
        )
        .await,
        1
    );
    assert_eq!(
        f.count("SELECT COUNT(*) FROM notification_deliveries")
            .await,
        0
    );
    assert_eq!(f.count("SELECT COUNT(*) FROM installation_notification_state WHERE last_offline_event_at IS NULL").await, 1);
    f.scan(600).await;
    assert_eq!(f.due(2).await, f.at(1020));
    assert_eq!(f.batch(1019).await, 0);
    assert_eq!(f.batch(1020).await, 0);
    assert_eq!(f.batch(1080).await, 1);
    assert_eq!(f.batch(1081).await, 0);
    f.back(1620).await;
    assert_eq!(
        f.count("SELECT COUNT(*) FROM client_notification_events WHERE kind='client_recovered'")
            .await,
        0
    );
}

#[tokio::test]
async fn ten_minutes_is_the_event_deadline_and_never_an_email_backlog_marker() {
    let f = Outage::new().await;
    f.scan(180).await;
    f.scan(200).await;
    assert_eq!(f.due(1).await, f.at(600));
    assert_eq!(f.batch(599).await, 0);
    assert_eq!(f.batch(600).await, 0);
    assert_eq!(f.batch(659).await, 0);
    assert_eq!(f.batch(660).await, 1);
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE not_before = created_at AND attempts = 0").await, 1);
    let c = f.store.conn.lock().await;
    let (confirmed, queued): (String,String) = c.query_row("SELECT occurred_at,last_offline_event_at FROM client_notification_events JOIN installation_notification_state USING(installation_id)", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(confirmed, f.at(180).to_rfc3339());
    assert_eq!(queued, f.at(660).to_rfc3339());
}

#[tokio::test]
async fn late_confirmation_waits_only_for_the_normal_batch_window() {
    let mut f = Outage::new().await;
    f.policy.offline_alert_secs = 900;
    f.sync().await;
    f.scan(900).await;
    assert_eq!(f.due(1).await, f.at(900));
    assert_eq!(f.batch(959).await, 0);
    assert_eq!(f.batch(960).await, 1);
}

#[tokio::test]
async fn staggered_heartbeats_share_one_offline_and_one_recovery_window() {
    let f = Outage::new().await;
    f.add("two", 7).await;
    f.add("three", 25).await;
    f.scan(205).await;
    for tick in (600..660).step_by(5) {
        assert_eq!(f.batch(tick).await, 0);
    }
    f.sent(660).await;
    for (id, offset) in [("one", 0), ("two", 7), ("three", 25)] {
        f.beat(id, 900 + offset).await;
    }
    for (id, offset) in [("one", 0), ("two", 7), ("three", 25)] {
        f.beat(id, 1020 + offset).await;
        f.scan(1020 + offset).await;
    }
    assert_eq!(f.batch(1079).await, 0);
    f.sent(1080).await;
    assert_eq!(f.batch(1105).await, 0);
    assert_eq!(
        f.count("SELECT COUNT(*) FROM notification_deliveries")
            .await,
        2
    );
    for kind in ["client_offline", "client_recovered"] {
        let c = f.store.conn.lock().await;
        let (count, body): (i64, String) = c.query_row(
            "SELECT COUNT(DISTINCT e.installation_id), d.text_body FROM notification_deliveries d
             JOIN notification_delivery_items i ON i.batch_id=d.id
             JOIN client_notification_events e ON e.id=i.event_id
             WHERE d.status='sent' AND e.kind=?1 GROUP BY d.id",
            params![kind], |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        assert_eq!(count, 3);
        for id in ["one", "two", "three"] {
            assert!(body.contains(&format!("drawerId={id}")));
        }
    }
}

#[tokio::test]
async fn the_first_delivery_for_six_staggered_outages_is_the_incident() {
    let mut f = Outage::new().await;
    f.policy.storm_min_clients = 5;
    f.sync().await;
    for n in 1..6 {
        f.add(&format!("client-{n}"), n * 10).await;
    }
    f.scan(230).await;
    for tick in (600..660).step_by(5) {
        assert_eq!(f.batch(tick).await, 0);
    }
    f.sent(660).await;
    assert_eq!(f.batch(710).await, 0);
    assert_eq!(
        f.count("SELECT COUNT(*) FROM notification_deliveries")
            .await,
        1
    );
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE delivery_kind='incident' AND status='sent'").await, 1);
    assert_eq!(
        f.count("SELECT COUNT(*) FROM notification_delivery_items")
            .await,
        6
    );
}

#[tokio::test]
async fn outages_five_minutes_apart_never_pull_a_future_client_into_the_first_batch() {
    let f = Outage::new().await;
    f.add("two", 300).await;
    f.scan(480).await;
    f.sent(660).await;
    assert_eq!(f.count("SELECT COUNT(*) FROM client_notification_events WHERE installation_id='two' AND status='pending'").await, 1);
    assert_eq!(f.batch(959).await, 0);
    f.sent(960).await;
    assert_eq!(
        f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent'")
            .await,
        2
    );
}

#[tokio::test]
async fn each_owner_waits_the_configured_window_from_the_later_of_due_and_confirmation() {
    let mut f = Outage::new().await;
    f.policy.batch_window_secs = 30;
    f.sync().await;
    f.add("other", 20).await;
    f.store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE installations SET owner_email='other@example.com' WHERE id='other'",
            [],
        )
        .unwrap();
    f.scan(180).await;
    f.scan(620).await;
    f.store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE client_notification_events SET not_before=?1 WHERE installation_id='other'",
            params![f.at(580).to_rfc3339()],
        )
        .unwrap();
    assert_eq!(f.batch(629).await, 0);
    f.sent(630).await;
    assert_eq!(f.batch(649).await, 0);
    f.sent(650).await;
    assert_eq!(
        f.count(
            "SELECT COUNT(DISTINCT recipient) FROM notification_deliveries WHERE status='sent'"
        )
        .await,
        2
    );
}

#[tokio::test]
async fn a_heartbeat_at_the_deadline_pauses_the_event_until_the_episode_is_decided() {
    for stable in [true, false] {
        let f = Outage::new().await;
        f.scan(180).await;
        f.beat("one", 599).await;
        assert_eq!(f.batch(600).await, 0);
        assert_eq!(f.batch(660).await, 0);
        if stable {
            f.beat("one", 719).await;
            f.scan(719).await;
            assert_eq!(f.batch(780).await, 0);
            assert_eq!(f.count("SELECT COUNT(*) FROM client_notification_events WHERE status='cancelled_recovered'").await, 1);
        } else {
            f.scan(779).await;
            assert_eq!(f.due(1).await, f.at(600));
            assert_eq!(f.batch(779).await, 1);
        }
    }
}

impl Outage {
    async fn claim(&self, secs: i64) -> ClientNotificationBatch {
        match self
            .store
            .claim_client_notification_batch_with_template(
                "worker",
                self.at(secs),
                90,
                Some(&self.template),
            )
            .await
            .unwrap()
        {
            ClientNotificationClaim::Batch(batch) => batch,
            _ => panic!("expected one due delivery"),
        }
    }

    async fn validate(&self, batch: &ClientNotificationBatch, secs: i64) -> bool {
        self.store
            .validate_client_notification_batch(&batch.id, "worker", &self.policy, self.at(secs))
            .await
            .unwrap()
    }

    async fn start_attempt(&self, secs: i64) -> ClientNotificationBatch {
        let b = self.claim(secs).await;
        assert!(self.validate(&b, secs).await);
        assert!(
            self.store
                .start_client_notification_attempt(
                    &b.id,
                    &b.attempt_id,
                    "worker",
                    &self.policy,
                    self.at(secs)
                )
                .await
                .unwrap()
        );
        b
    }

    async fn send(&self, secs: i64, transport: &dyn NotificationTransport) {
        assert_eq!(self.batch(secs).await, 1);
        let b = self.start_attempt(secs).await;
        assert_eq!(b.channel.as_str(), transport.channel());
        assert!(transport.validate(&b).is_ok());
        let Ok(provider_id) = transport.send(&b).await else {
            panic!("mock delivery failed")
        };
        self.store
            .mark_client_notification_batch_sent(&b.id, "worker", &provider_id, self.at(secs))
            .await
            .unwrap();
        assert_eq!(self.batch(secs).await, 0);
    }

    async fn bind(&self, channel: &str, target: &str, provider: &str) {
        let c = self.store.conn.lock().await;
        let now = self.start.to_rfc3339();
        c.execute(
            "INSERT INTO users(id,email_normalized,status,created_at,last_login_at)
            VALUES ('owner','owner@example.com','active',?1,?1)",
            params![now],
        )
        .unwrap();
        c.execute("INSERT INTO user_notification_channels(user_id,channel,enabled,state,target,provider_identity,revision,credential_revision,verified_at,created_at,updated_at)
            VALUES ('owner',?1,1,'ready',?2,?3,1,1,?4,?4,?4)",params![channel,target,provider,now]).unwrap();
    }
}

fn mock_http() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

#[tokio::test]
async fn resend_reports_both_outages_and_both_recoveries_even_inside_the_interval() {
    let f = Outage::new().await;
    let (url, requests, server) = start_mock_resend(StatusCode::OK, r#"{"id":"sent"}"#, None).await;
    let mail = EmailNotificationTransport {
        http: &mock_http(),
        platform_email: &PlatformEmail::mock(&url),
        api_key: Some("re_test"),
    };
    f.scan(180).await;
    f.send(660, &mail).await;
    f.back(900).await;
    f.scan(1030).await;
    f.send(1080, &mail).await;
    f.beat("one", 1620).await;
    f.scan(1800).await;
    assert_eq!(f.due(2).await, f.at(2460));
    f.sync().await;
    assert_eq!(f.batch(2459).await, 0);
    assert_eq!(f.batch(2460).await, 0);
    assert_eq!(f.batch(2519).await, 0);
    f.send(2520, &mail).await;
    f.back(5040).await;
    f.send(5220, &mail).await;
    f.sync().await;
    f.scan(5230).await;
    assert_eq!(f.batch(5240).await, 0);
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent' AND attempts=1 AND not_before=created_at").await,4);
    assert_eq!(f.count("SELECT COUNT(*) FROM client_notification_events WHERE dedupe_key IN ('recovered:one:1','recovered:one:2')").await,2);
    let captured = requests.lock().await;
    assert_eq!(captured.len(), 4);
    for (index, request) in captured.iter().enumerate() {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        if index == 1 {
            assert!(body["text"].as_str().unwrap().contains("约 15 分钟"));
        }
        if index == 3 {
            assert!(body["text"].as_str().unwrap().contains("约 57 分钟"));
        }
        assert!(
            body["subject"]
                .as_str()
                .unwrap()
                .contains(if index % 2 == 0 {
                    "Client offline"
                } else {
                    "Client back online"
                })
        );
    }
    server.abort();
}

#[tokio::test]
async fn telegram_receives_an_offline_then_a_successful_recovery() {
    let mut f = Outage::new().await;
    f.template.telegram.enabled = true;
    f.sync().await;
    f.bind("telegram", "42", "123").await;
    let (url, requests, server) = start_mock_resend(
        StatusCode::OK,
        r#"{"ok":true,"result":{"message_id":1}}"#,
        None,
    )
    .await;
    let telegram = TelegramNotificationTransport {
        http: &mock_http(),
        token: Some(&url),
    };
    f.scan(180).await;
    f.send(660, &telegram).await;
    f.back(900).await;
    f.send(1080, &telegram).await;
    let captured = requests.lock().await;
    assert_eq!(captured.len(), 2);
    let body: serde_json::Value = serde_json::from_slice(&captured[1].body).unwrap();
    assert!(
        body["text"]
            .as_str()
            .unwrap()
            .starts_with(NotificationSeverity::Success.badge())
    );
    server.abort();
}

#[tokio::test]
async fn bark_receives_both_notifications_with_the_same_client_destination() {
    let mut f = Outage::new().await;
    let (url, requests, server) = start_mock_bark().await;
    let settings = BarkSettings {
        enabled: true,
        server_url: url.clone(),
        credential_master_key: Some("41".repeat(32)),
        ..Default::default()
    };
    let cipher = crate::bark::CredentialCipher::from_settings(&settings)
        .unwrap()
        .unwrap();
    let provider = crate::bark::provider_identity(&url).unwrap();
    let target = cipher
        .seal(
            "device_key_123",
            &crate::bark::credential_aad("owner", 1, &provider),
        )
        .unwrap();
    f.template.bark = BarkNotificationContext::from_settings(&settings);
    f.sync().await;
    f.bind("bark", &target, &provider).await;
    let bark = BarkNotificationTransport {
        http: Some(&mock_http()),
        enabled: true,
        server_url: &url,
        provider_identity: Some(&provider),
        cipher: Some(&cipher),
    };
    f.scan(180).await;
    f.send(660, &bark).await;
    f.back(900).await;
    f.send(1080, &bark).await;
    let captured = requests.lock().await;
    assert_eq!(captured.len(), 2);
    assert_eq!(captured[0]["url"], captured[1]["url"]);
    assert!(
        captured[0]["url"]
            .as_str()
            .unwrap()
            .ends_with("/?focusKind=client&focusId=one&drawerKind=client&drawerId=one")
    );
    assert!(
        captured[1]["title"]
            .as_str()
            .unwrap()
            .contains("Client back online")
    );
    server.abort();
}

#[tokio::test]
async fn only_a_sent_or_unresolved_provider_call_qualifies_for_recovery() {
    for state in [
        "reserved",
        "failed",
        "started",
        "disabled",
        "offline_disabled",
        "removed",
    ] {
        let mut f = Outage::new().await;
        f.scan(180).await;
        assert_eq!(f.batch(660).await, 1);
        if state == "reserved" {
            f.claim(660).await;
        } else {
            let b = f.start_attempt(660).await;
            match state {
                "failed" => f
                    .store
                    .mark_client_notification_batch_dead_letter(
                        &b.id,
                        "worker",
                        "permanent",
                        "failed",
                        f.at(661),
                    )
                    .await
                    .unwrap(),
                "started" => (),
                _ => {
                    f.store
                        .mark_client_notification_batch_sent(&b.id, "worker", "sent", f.at(661))
                        .await
                        .unwrap();
                    if state == "removed" {
                        let c = f.store.conn.lock().await;
                        crate::store::purge_installation_data_tx(&c, "one").unwrap();
                    } else {
                        f.policy.enabled = state != "disabled";
                        f.policy.offline_enabled = state != "offline_disabled";
                        f.sync().await;
                    }
                }
            }
        }
        if state != "removed" {
            f.back(900).await;
        }
        f.scan(1040).await;
        assert_eq!(
            f.count(
                "SELECT COUNT(*) FROM client_notification_events WHERE kind='client_recovered'"
            )
            .await,
            i64::from(state == "started"),
            "{state}"
        );
    }
}

#[tokio::test]
async fn ownerless_and_intentional_stops_do_not_generate_recovery_messages() {
    for sql in [
        "UPDATE installations SET owner_verified_at=NULL",
        "INSERT INTO installation_process_operations(id,installation_id,kind,actor_role,actor_email,status,created_at,updated_at)
         VALUES ('stop','one','shutdown','client_owner','owner@example.com','accepted','2026-12-30T10:50:00Z','2026-12-30T10:50:00Z')",
    ] {
        let f=Outage::new().await;
        f.store.conn.lock().await.execute(sql,[]).unwrap();
        f.scan(180).await;
        assert_eq!(f.batch(660).await,0);
        f.back(900).await;
        assert_eq!(f.batch(1080).await,0);
        assert_eq!(f.count("SELECT COUNT(*) FROM client_notification_events WHERE kind='client_recovered'").await,0);
    }
}

impl Outage {
    async fn sent(&self, secs: i64) {
        assert_eq!(self.batch(secs).await, 1);
        let b = self.start_attempt(secs).await;
        self.store
            .mark_client_notification_batch_sent(&b.id, "worker", "accepted", self.at(secs))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn retry_and_a_heartbeat_between_validation_and_start_cost_no_attempt_or_quota() {
    let f = Outage::new().await;
    f.scan(180).await;
    assert_eq!(f.batch(660).await, 1);
    let b = f.start_attempt(660).await;
    f.store
        .mark_client_notification_batch_retry(&b.id, "worker", "unavailable", f.at(690), f.at(661))
        .await
        .unwrap();
    let retry = f.claim(690).await;
    assert!(f.validate(&retry, 690).await);
    f.beat("one", 691).await;
    assert!(
        !f.store
            .start_client_notification_attempt(
                &b.id,
                &retry.attempt_id,
                "worker",
                &f.policy,
                f.at(691)
            )
            .await
            .unwrap()
    );
    let retry = f.claim(721).await;
    assert!(!f.validate(&retry, 721).await);
    assert_eq!(
        f.count("SELECT COUNT(*) FROM notification_delivery_attempts WHERE status='cancelled'")
            .await,
        2
    );
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE attempts=1 AND status='retry' AND not_before=created_at").await,1);
    let due: String = f
        .store
        .conn
        .lock()
        .await
        .query_row(
            "SELECT next_attempt_at FROM notification_deliveries",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(due, f.at(751).to_rfc3339());
    f.beat("one", 811).await;
    f.scan(811).await;
    let retry = f.claim(811).await;
    assert!(!f.validate(&retry, 811).await);
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='cancelled_recovered' AND attempts=1").await,1);
    assert_eq!(f.batch(871).await, 0);
}

#[tokio::test]
async fn a_new_outage_cancels_a_queued_recovery_without_losing_the_next_offline() {
    let f = Outage::new().await;
    f.scan(180).await;
    f.sent(660).await;
    f.back(900).await;
    assert_eq!(f.batch(1080).await, 1);
    f.scan(1200).await;
    let stale = f.claim(1200).await;
    assert!(!f.validate(&stale, 1200).await);
    assert_eq!(f.count("SELECT COUNT(*) FROM client_notification_events WHERE kind='client_recovered' AND status='cancelled_recovered'").await,1);
    f.sent(2520).await;
    assert_eq!(
        f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent'")
            .await,
        2
    );
    f.back(2700).await;
    f.sent(2880).await;
    assert_eq!(f.batch(2890).await, 0);
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent' AND subject LIKE '%Client back online%'").await, 1);
}

#[tokio::test]
async fn a_cancelled_recovery_is_replaced_once_with_the_short_outages_own_duration() {
    for prior in ["pending", "retry", "late_retry"] {
        let f = Outage::new().await;
        f.scan(180).await;
        f.sent(660).await;
        f.back(900).await;
        if prior != "pending" {
            assert_eq!(f.batch(1080).await, 1);
            let b = f.start_attempt(1080).await;
            let retry_at = if prior == "retry" { 1200 } else { 1600 };
            f.store
                .mark_client_notification_batch_retry(
                    &b.id,
                    "worker",
                    "unavailable",
                    f.at(retry_at),
                    f.at(1081),
                )
                .await
                .unwrap();
        }
        f.scan(1200).await;
        if prior == "retry" {
            let stale = f.claim(1200).await;
            assert!(!f.validate(&stale, 1200).await);
        }
        f.back(1320).await;
        f.scan(1450).await;
        assert_eq!(f.batch(1499).await, 0);
        f.sent(1500).await;
        if prior == "late_retry" {
            let stale = f.claim(1600).await;
            assert!(!f.validate(&stale, 1600).await);
        }
        assert_eq!(f.count("SELECT COUNT(*) FROM client_notification_events WHERE dedupe_key='recovered:one:1' AND status='cancelled_recovered'").await, 1);
        assert_eq!(
            f.count(
                "SELECT COUNT(*) FROM notification_deliveries d
            JOIN notification_delivery_items i ON i.batch_id=d.id
            JOIN client_notification_events e ON e.id=i.event_id
            WHERE d.status='sent' AND e.dedupe_key='recovered:one:2'
              AND d.text_body LIKE '%约 5 分钟%' AND d.text_body LIKE '%about 5 minutes%'"
            )
            .await,
            1
        );
        // Paying the first outage's debt in episode two must also close it for episode three.
        f.scan(1620).await;
        f.back(1740).await;
        assert_eq!(f.batch(1920).await, 0);
        assert_eq!(
            f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent'")
                .await,
            2
        );
    }
}

#[tokio::test]
async fn an_exhausted_hourly_cap_cannot_leave_the_last_notice_offline() {
    let mut f = Outage::new().await;
    f.policy.recipient_hourly_limit = 1;
    f.sync().await;
    f.scan(180).await;
    f.sent(660).await;
    f.back(900).await;
    assert_eq!(f.batch(1080).await, 1);
    let capped = f
        .store
        .claim_client_notification_batch("worker", f.at(1080), 90)
        .await
        .unwrap();
    assert!(matches!(
        capped,
        ClientNotificationClaim::SuppressedByRateLimit
    ));
    f.scan(1200).await;
    f.back(1320).await;
    assert_eq!(f.batch(1500).await, 1);
    f.beat("one", 4261).await;
    let stale = f.claim(4261).await;
    assert!(!f.validate(&stale, 4261).await);
    let current = f.start_attempt(4261).await;
    assert!(current.text.contains("约 5 分钟"));
    f.store
        .mark_client_notification_batch_sent(&current.id, "worker", "accepted", f.at(4261))
        .await
        .unwrap();
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent' AND subject LIKE '%Client back online%'").await, 1);
}

#[tokio::test]
async fn a_short_outage_does_not_reopen_a_sent_unknown_or_pre_upgrade_recovery() {
    for prior in ["sent", "unknown", "legacy"] {
        let f = Outage::new().await;
        f.scan(180).await;
        f.sent(660).await;
        f.back(900).await;
        let last = match prior {
            "sent" => {
                f.sent(1080).await;
                1020
            }
            "unknown" => {
                assert_eq!(f.batch(1080).await, 1);
                f.start_attempt(1080).await;
                1020
            }
            _ => {
                // Before recovery messages existed, only the offline item was recorded.
                f.store
                    .conn
                    .lock()
                    .await
                    .execute(
                        "DELETE FROM client_notification_events WHERE kind='client_recovered'",
                        [],
                    )
                    .unwrap();
                f.beat("one", 14 * 86400).await;
                14 * 86400
            }
        };
        f.scan(last + 180).await;
        if prior == "unknown" {
            let stale = f.claim(1200).await;
            assert!(!f.validate(&stale, 1200).await);
        }
        f.back(last + 300).await;
        assert_eq!(f.batch(last + 480).await, 0, "{prior}");
        assert_eq!(f.count("SELECT COUNT(*) FROM client_notification_events WHERE episode=2 AND kind='client_recovered'").await, 0, "{prior}");
    }
}

#[tokio::test]
async fn only_due_offline_clients_count_toward_an_incident_and_recoveries_stay_separate() {
    for threshold in [2, 3] {
        let mut f = Outage::new().await;
        f.policy.storm_min_clients = threshold;
        f.sync().await;
        f.scan(180).await;
        f.sent(660).await;
        f.add("two", 480).await;
        f.add("three", 480).await;
        f.add("future", 600).await;
        f.scan(780).await;
        f.back(900).await;
        assert_eq!(f.batch(1140).await, 2);
        assert_eq!(
            f.count("SELECT COUNT(*) FROM notification_deliveries WHERE delivery_kind='incident'")
                .await,
            i64::from(threshold == 2)
        );
        assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='pending' AND subject LIKE '%two%' AND subject LIKE '%three%' AND subject NOT LIKE '%future%'").await,1);
        assert_eq!(f.count("SELECT COUNT(*) FROM (SELECT batch_id FROM notification_delivery_items i JOIN client_notification_events e ON i.event_id=e.id GROUP BY batch_id HAVING COUNT(DISTINCT kind)>1)").await,0);
        assert_eq!(f.batch(1260).await, 1);
        assert_eq!(
            f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='suppressed_storm'")
                .await,
            0
        );
    }
}

#[tokio::test]
async fn a_partial_digest_requeues_only_the_still_offline_client() {
    let f = Outage::new().await;
    f.add("two", 0).await;
    f.scan(180).await;
    assert_eq!(f.batch(660).await, 1);
    f.back(670).await;
    let both = f.claim(790).await;
    assert!(!f.validate(&both, 790).await);
    f.sent(791).await;
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent' AND subject LIKE '%two%' AND subject NOT LIKE '%one%'").await,1);
}

#[tokio::test]
async fn channel_and_owner_requeue_preserve_the_deadline_and_never_replay_sent_rows() {
    let mut f = Outage::new().await;
    f.template.telegram.enabled = true;
    f.sync().await;
    f.bind("telegram", "42", "123").await;
    f.scan(180).await;
    assert_eq!(f.batch(660).await, 1);
    {
        let c = f.store.conn.lock().await;
        c.execute("UPDATE user_notification_channels SET enabled=0", [])
            .unwrap();
        crate::telegram::bind::cancel_channel_deliveries(
            &c,
            "owner@example.com",
            "telegram",
            &f.at(670).to_rfc3339(),
            "unbound",
        )
        .unwrap();
    }
    f.sent(680).await;
    assert_eq!(f.due(1).await, f.at(600));
    f.back(900).await;
    assert_eq!(f.batch(1080).await, 1);
    f.store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE installations SET owner_email='other@example.com'",
            [],
        )
        .unwrap();
    let old = f.claim(1081).await;
    assert!(!f.validate(&old, 1081).await);
    f.sent(1082).await;
    f.sync().await;
    assert_eq!(f.batch(1090).await, 0);
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent' AND recipient='other@example.com'").await,1);
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent' AND recipient='owner@example.com'").await,1);
    f.scan(1200).await;
    assert_eq!(f.due(2).await, f.at(2460));
}

#[tokio::test]
async fn deferred_offline_mail_only_becomes_backlog_after_a_platform_refusal() {
    let f = Outage::new().await;
    f.scan(180).await;
    assert_eq!(f.batch(660).await, 1);
    let b = f.start_attempt(660).await;
    f.store
        .finish_client_notification_batch(
            &b.id,
            "worker",
            "retry",
            Some("platform_rejected"),
            None,
            Some("quota"),
            None,
            f.at(661),
        )
        .await
        .unwrap();
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE not_before>created_at AND attempts=0 AND status='retry'").await,1);
    let c = f.store.conn.lock().await;
    email_retry::EmailQueue::Client
        .expire_tx(&c, f.at(660 + 86400))
        .unwrap();
    drop(c);
    assert_eq!(
        f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='dead_letter'")
            .await,
        1
    );
}

#[tokio::test]
async fn restart_waits_for_heartbeats_before_batching_an_overdue_outage() {
    for returns in [true, false] {
        let f = Outage::new().await;
        f.scan(180).await;
        f.store
            .begin_notification_observation(f.at(680), Duration::from_secs(180));
        assert_eq!(f.batch(680).await, 0);
        assert_eq!(f.due(1).await, f.at(600));
        if returns {
            f.beat("one", 700).await;
            f.beat("one", 820).await;
        }
        assert_eq!(f.batch(859).await, 0);
        f.scan(860).await;
        if returns {
            assert_eq!(f.batch(860).await, 0);
            assert_eq!(
                f.count("SELECT COUNT(*) FROM notification_deliveries")
                    .await,
                0
            );
            assert_eq!(f.count("SELECT COUNT(*) FROM client_notification_events WHERE status='cancelled_recovered'").await, 1);
        } else {
            f.sent(860).await;
            assert_eq!(f.batch(865).await, 0);
            assert_eq!(
                f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent'")
                    .await,
                1
            );
        }
    }
}

#[tokio::test]
async fn restart_defers_an_unsent_batch_without_charging_the_only_hourly_slot() {
    let mut f = Outage::new().await;
    f.policy.recipient_hourly_limit = 1;
    f.sync().await;
    f.scan(180).await;
    assert_eq!(f.batch(660).await, 1);
    f.store
        .begin_notification_observation(f.at(690), Duration::from_secs(180));
    let b = f.claim(690).await;
    assert!(!f.validate(&b, 690).await);
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE attempts=0 AND status='retry' AND not_before=created_at").await, 1);
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_delivery_attempts WHERE status='cancelled' AND started_at IS NULL").await, 1);
    assert_eq!(f.due(1).await, f.at(600));
    let retry = f.claim(720).await;
    assert!(!f.validate(&retry, 720).await);
    let first = f.start_attempt(870).await;
    assert_eq!(first.id, b.id);
    assert_eq!(first.attempts, 1);
}

#[tokio::test]
async fn restart_still_allows_recovery_and_registration_delivery() {
    let f = Outage::new().await;
    f.scan(180).await;
    f.sent(660).await;
    f.back(900).await;
    f.store
        .begin_notification_observation(f.at(1050), Duration::from_secs(180));
    f.store
        .conn
        .lock()
        .await
        .execute(
            "INSERT INTO client_notification_events(id,dedupe_key,kind,installation_id,episode,
             status,occurred_at,not_before,snapshot_json,created_at,updated_at)
         VALUES ('reg','reg','client_registered','one',0,'pending',?1,?1,'{}',?1,?1)",
            params![f.at(1075).to_rfc3339()],
        )
        .unwrap();
    assert_eq!(f.batch(1080).await, 2);
    let recovery = f.start_attempt(1080).await;
    assert!(recovery.subject.contains("Client back online"));
    let registration = f.start_attempt(1080).await;
    assert!(registration.subject.contains("Client installed"));
}

#[tokio::test]
async fn reopen_keeps_pending_deadlines_and_never_recreates_sent_notifications() {
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = test_config("offline-reopen");
    config.data_dir = dir.path().to_owned();
    config.database.path = dir.path().join("router.db");
    config.resend_from = Some("router@example.com".into());
    config.resend_api_key = Some("re_test".into());
    crate::test_support::database_at(&config.database.path).unwrap();
    let mut f = Outage::new().await;
    f.store = AppStore::new(&config).unwrap();
    f.start = Utc::now();
    f.template = NotificationTemplateContext::from_config(&config);
    f.add("one", 0).await;
    f.scan(180).await;
    drop(f.store);
    f.store = AppStore::new(&config).unwrap();
    f.store
        .begin_notification_observation(f.at(480), Duration::from_secs(180));
    assert_eq!(f.batch(599).await, 0);
    assert_eq!(f.batch(659).await, 0);
    f.sent(660).await;
    drop(f.store);
    f.store = AppStore::new(&config).unwrap();
    f.scan(700).await;
    assert_eq!(f.batch(700).await, 0);
    f.back(900).await;
    drop(f.store);
    f.store = AppStore::new(&config).unwrap();
    f.sent(1080).await;
    f.scan(1090).await;
    assert_eq!(f.batch(1090).await, 0);
    assert_eq!(
        f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='sent'")
            .await,
        2
    );
}

const DASHBOARD: &str = "https://router.example.com";
const CLIENT_LINK: &str = "https://router.example.com/?focusKind=client&focusId=974040ee-long&drawerKind=client&drawerId=974040ee-long";

fn status_data(name: &str) -> ClientStatusData {
    ClientStatusData {
        installation_id: "974040ee-long".into(),
        tunnel_subdomain: Some(name.into()),
        client_url: Some("https://wasdelta.router.example.com/".into()),
        version: Some("1.2.3".into()),
        last_heartbeat_at: Some("2026-12-30T10:50:00.123456789Z".parse().unwrap()),
        ..Default::default()
    }
}

#[test]
fn status_copy_is_bilingual_and_uses_a_safe_name_and_direct_link_on_every_channel() {
    let mut client = status_data("wasdelta");
    let mail = render_client_status_email(&[client.clone()], false, DASHBOARD);
    assert_eq!(
        mail.subject,
        "Client 已离线：wasdelta / Client offline: wasdelta"
    );
    assert!(mail.text.contains("从 2026-12-30 10:50 UTC 起，wasdelta 一直没有连上 Router。它上面的 Share 和租用现在都用不了。先看机器是否开机、能否上网，再看 tokenswitch-client 是否在运行。恢复后会再通知你一次。"));
    assert!(
        mail.text
            .contains("wasdelta has not reached the Router since 2026-12-30 10:50 UTC.")
    );
    assert!(
        mail.text
            .contains("You will get one more message when it is back.")
    );
    assert!(mail.text.contains(CLIENT_LINK));
    assert!(mail.html.contains(&html_escape(CLIENT_LINK)));
    assert!(
        mail.telegram
            .text
            .contains(&crate::telegram::escape_html(CLIENT_LINK))
    );
    for label in [
        "最后联系 / Last contact",
        "版本 / Version",
        "Client 地址 / Client URL",
        "查看这台 Client / View this Client",
    ] {
        assert!(mail.text.contains(label));
    }
    for old in [
        "123456789",
        "Offline confirmed",
        "Subdomain:",
        "Owner:",
        "intentionally not sent",
    ] {
        assert!(!mail.text.contains(old));
    }
    client.tunnel_subdomain = Some("a<&\r\nb".into());
    client.version = Some("v<&\n1".into());
    let mail = render_client_status_email(&[client.clone()], false, DASHBOARD);
    assert!(!mail.subject.contains(['\r', '\n']));
    assert!(mail.subject.contains("974040ee"));
    assert!(!mail.text.contains("a<&"));
    client.tunnel_subdomain = Some("a<&b".into());
    let mail = render_client_status_email(&[client.clone()], false, DASHBOARD);
    for text in [&mail.html, &mail.telegram.text] {
        assert!(text.contains("a&lt;&amp;b"));
        assert!(text.contains("v&lt;&amp;1"));
    }
    client.tunnel_subdomain = None;
    client.last_heartbeat_at = None;
    client.recovered_at = Some(Utc.with_ymd_and_hms(2026, 12, 30, 11, 37, 0).unwrap());
    let mail = render_client_status_email(&[client], false, DASHBOARD);
    assert_eq!(
        mail.subject,
        "Client 已恢复：974040ee / Client back online: 974040ee"
    );
    assert!(mail.text.contains("974040ee 已重新连上 Router。"));
    assert!(!mail.text.contains("0 minutes"));
}

#[test]
fn recovery_uses_first_heartbeat_and_full_utc_minutes_across_midnight() {
    let mut client = status_data("wasdelta");
    let start = client.last_heartbeat_at.unwrap();
    client.recovered_at = Some(start + Delta::minutes(47));
    let mail = render_client_status_email(&[client.clone()], false, DASHBOARD);
    assert_eq!(
        mail.subject,
        "Client 已恢复：wasdelta / Client back online: wasdelta"
    );
    assert!(
        mail.text
            .contains("wasdelta 已重新连上 Router，这次断开约 47 分钟（2026-12-30 10:50 UTC 至 2026-12-30 11:37 UTC）。")
    );
    assert!(mail.text.contains(
        "wasdelta is connected to the Router again after about 47 minutes (2026-12-30 10:50 UTC to 2026-12-30 11:37 UTC)."
    ));
    assert!(mail.text.contains(CLIENT_LINK));
    client.recovered_at = Some(start + Delta::minutes(125));
    let mail = render_client_status_email(&[client.clone()], false, DASHBOARD);
    assert!(mail.text.contains("约 2 小时 5 分钟"));
    assert!(mail.text.contains("about 2 h 5 min"));
    client.recovered_at = Some(start + Delta::hours(15));
    let mail = render_client_status_email(&[client], false, DASHBOARD);
    assert!(
        mail.text
            .contains("2026-12-30 10:50 UTC 至 2026-12-31 01:50 UTC")
    );
}

#[test]
fn whole_hour_recoveries_omit_zero_minutes_in_single_messages_and_digests() {
    let clients = [("one", 1), ("two", 2)].map(|(name, hours)| {
        let mut client = status_data(name);
        client.recovered_at = Some(client.last_heartbeat_at.unwrap() + Delta::hours(hours));
        client
    });
    let single = render_client_status_email(&clients[..1], false, DASHBOARD);
    let digest = render_client_status_email(&clients, false, DASHBOARD);
    for body in [&single.text, &single.html, &single.telegram.text] {
        assert!(body.contains("约 1 小时（2026-12-30 10:50 UTC 至 2026-12-30 11:50 UTC）"));
        assert!(body.contains("about 1 h (2026-12-30 10:50 UTC to 2026-12-30 11:50 UTC)"));
    }
    for body in [&digest.text, &digest.html, &digest.telegram.text] {
        assert!(body.contains("约 1 小时 / about 1 h"));
        assert!(body.contains("约 2 小时 / about 2 h"));
        assert!(!body.contains("小时 0 分钟"));
        assert!(!body.contains("h 0 min"));
    }
}

#[test]
fn status_digest_names_each_machine_and_links_to_its_drawer() {
    let mut clients = ["a", "b", "c"].map(|name| ClientStatusData {
        installation_id: name.into(),
        ..status_data(name)
    });
    let mail = render_client_status_email(&clients, false, DASHBOARD);
    assert_eq!(
        mail.subject,
        "3 台 Client 已离线：a、b、c / 3 Clients offline: a, b, c"
    );
    assert!(mail.text.contains("/?tab=mine&view=client"));
    for client in &mut clients {
        assert!(
            mail.text
                .contains(&format!("drawerId={}", client.installation_id))
        );
        client.recovered_at = Some(client.last_heartbeat_at.unwrap() + Delta::minutes(47));
    }
    let mail = render_client_status_email(&clients, false, DASHBOARD);
    assert_eq!(
        mail.subject,
        "3 台 Client 已恢复：a、b、c / 3 Clients back online: a, b, c"
    );
    assert_eq!(mail.text.matches("47 分钟").count(), 3);
    clients[2].tunnel_subdomain = Some("很长".repeat(30));
    let mail = render_client_status_email(&clients, false, DASHBOARD);
    assert!(mail.subject.contains("a、b 等"));
    assert!(mail.subject.contains("a, b and 1 more"));
    assert!(mail.subject.len() <= 200);
}

#[tokio::test]
async fn only_a_future_dashboard_deadline_is_announced() {
    for mode in ["listed", "protected", "ordinary", "past"] {
        let mut f = Outage::new().await;
        f.template.retention_secs = if mode == "past" { 500 } else { 7200 };
        let id = if matches!(mode, "listed" | "protected") {
            let c = f.store.conn.lock().await;
            crate::test_support::online_listing(&c, "listed", "seller", "owner@example.com");
            if mode == "protected" {
                crate::test_support::online_lease(
                    &c,
                    "lease",
                    "listed",
                    "seller",
                    "buyer",
                    &f.start.to_rfc3339(),
                );
                c.execute("UPDATE online_client_listings SET state='unlisted'", [])
                    .unwrap();
            }
            c.execute("UPDATE installation_notification_state SET monitoring_enabled=0 WHERE installation_id='one'",[]).unwrap();
            "listed"
        } else {
            "one"
        };
        f.beat(id, 0).await;
        f.scan(180).await;
        f.store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE installations SET last_seen_at=?1 WHERE id=?2",
                params![f.at(60).to_rfc3339(), id],
            )
            .unwrap();
        assert_eq!(f.batch(660).await, 1);
        let mail = f.claim(660).await;
        assert_eq!(
            mail.text.contains(
                "到 2026-12-30 12:51 UTC 还没恢复，会从 Client 市场自动下架，恢复后要重新挂售。"
            ),
            mode == "listed"
        );
        assert_eq!(
            mail.text
                .contains("到 2026-12-30 12:51 UTC 还没恢复，Router 会移除这台 Client。"),
            mode == "ordinary"
        );
        assert_eq!(
            mail.text.contains("If it is still offline at"),
            matches!(mode, "listed" | "ordinary")
        );
    }
}

#[tokio::test]
async fn delivery_history_exposes_the_recovery_kind_and_masks_its_owner() {
    let f = Outage::new().await;
    f.scan(180).await;
    f.sent(660).await;
    f.back(900).await;
    f.sent(1080).await;
    let records = f
        .store
        .list_client_notification_deliveries(10)
        .await
        .unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].event_kind, "client_recovered");
    assert_eq!(records[0].event_count, 1);
    assert_eq!(records[1].event_kind, "client_offline");
    assert!(!records[0].target_masked.contains("owner@example.com"));
}

#[tokio::test]
async fn recovery_before_the_first_call_does_not_delay_the_next_alert() {
    let f = Outage::new().await;
    f.scan(180).await;
    assert_eq!(f.batch(660).await, 1);
    f.back(661).await;
    let cancelled = f.claim(781).await;
    assert!(!f.validate(&cancelled, 781).await);
    f.scan(961).await;
    assert_eq!(f.due(2).await, f.at(1381));
    assert_eq!(f.batch(1381).await, 0);
    assert_eq!(f.batch(1441).await, 1);
}

#[tokio::test]
async fn a_large_bark_digest_leaves_every_omitted_client_pending() {
    let mut f = Outage::new().await;
    let settings = BarkSettings {
        enabled: true,
        server_url: "http://127.0.0.1:8181".into(),
        credential_master_key: Some("41".repeat(32)),
        ..Default::default()
    };
    f.template.bark = BarkNotificationContext::from_settings(&settings);
    f.sync().await;
    f.bind(
        "bark",
        "test",
        f.template.bark.provider_identity.as_deref().unwrap(),
    )
    .await;
    for n in 0..24 {
        f.add(&format!("long-installation-identifier-for-device-{n}"), 0)
            .await;
    }
    f.scan(180).await;
    assert_eq!(f.batch(660).await, 1);
    let first = f.claim(660).await;
    assert!(first.channel.is_bark());
    let included = f
        .count("SELECT COUNT(*) FROM notification_delivery_items")
        .await;
    assert_eq!(first.text.matches("drawerId=").count() as i64, included);
    assert!(!first.text.ends_with('…'));
    assert!(included < 25);
    assert_eq!(
        f.count("SELECT COUNT(*) FROM client_notification_events WHERE status='pending'")
            .await,
        25 - included
    );
}

#[tokio::test]
async fn legacy_pending_and_sent_events_survive_upgrade_without_a_made_up_duration() {
    let f = Outage::new().await;
    f.scan(180).await;
    {
        let c = f.store.conn.lock().await;
        c.execute(
            "UPDATE client_notification_events SET not_before=occurred_at, snapshot_json='{}'",
            [],
        )
        .unwrap();
    }
    f.sent(240).await;
    f.back(900).await;
    assert_eq!(f.batch(1080).await, 1);
    let recovery = f.claim(1080).await;
    assert!(recovery.subject.contains("Client back online: one"));
    assert!(recovery.text.contains("one 已重新连上 Router。"));
    assert!(!recovery.text.contains("minutes"));
}

#[tokio::test]
async fn abandoned_telegram_call_is_not_sent_twice_and_still_qualifies_for_recovery() {
    let mut f = Outage::new().await;
    f.template.telegram.enabled = true;
    f.sync().await;
    f.bind("telegram", "42", "123").await;
    f.scan(180).await;
    assert_eq!(f.batch(660).await, 1);
    f.start_attempt(660).await;
    let reclaimed = f
        .store
        .claim_client_notification_batch("replacement", f.at(760), 90)
        .await
        .unwrap();
    assert!(matches!(reclaimed, ClientNotificationClaim::Empty));
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE status='dead_letter' AND attempts=1 AND failure_kind='provider_result_unknown'").await,1);
    f.back(900).await;
    assert_eq!(f.batch(1080).await, 1);
    assert_eq!(
        f.count("SELECT COUNT(*) FROM client_notification_events WHERE kind='client_recovered'")
            .await,
        1
    );
}

#[tokio::test]
async fn new_owner_between_validation_and_charge_gets_one_rebuilt_delivery() {
    let f = Outage::new().await;
    f.scan(180).await;
    assert_eq!(f.batch(660).await, 1);
    let b = f.claim(660).await;
    assert!(f.validate(&b, 660).await);
    f.store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE installations SET owner_email='other@example.com'",
            [],
        )
        .unwrap();
    assert!(
        !f.store
            .start_client_notification_attempt(&b.id, &b.attempt_id, "worker", &f.policy, f.at(661))
            .await
            .unwrap()
    );
    f.sent(662).await;
    assert_eq!(f.count("SELECT COUNT(*) FROM notification_deliveries WHERE recipient='other@example.com' AND status='sent'").await,1);
}

mod flapping;
