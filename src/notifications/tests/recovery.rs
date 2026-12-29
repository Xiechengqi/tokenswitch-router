use super::*;
use crate::db::params;
use crate::notifications::email_retry::EmailQueue::{self, Chat, Client};
use crate::store::tests::{insert_installation, test_config};
use chrono::Duration as Delta;
use serde_json::Value;

type Reply = (StatusCode, &'static str);
const REJECT: Reply = (StatusCode::UNAUTHORIZED, r#"{"name":"invalid_api_key"}"#);
const DOMAIN: Reply = (StatusCode::FORBIDDEN, r#"{"name":"validation_error"}"#);
const QUOTA: Reply = (
    StatusCode::TOO_MANY_REQUESTS,
    r#"{"name":"daily_quota_exceeded"}"#,
);
const ACCEPT: Reply = (StatusCode::OK, r#"{"id":"accepted"}"#);
const TIMEOUT: Reply = (StatusCode::OK, "delayed");
const OLD: &str = "Old <old@example.com>";
const NEW: &str = "New <new@example.com>";

struct Mail {
    queue: EmailQueue,
    table: &'static str,
    store: AppStore,
    config: Config,
    policy: ClientNotificationPolicy,
}

impl Mail {
    async fn new(queue: EmailQueue, limit: i64) -> Self {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let mut config = test_config("email-recovery");
        config.resend_api_key = Some("re_test".into());
        config.resend_from = Some(OLD.into());
        config.resend_reply_to = Some("old-reply@example.com".into());
        config.client_notifications.recipient_hourly_limit = limit;
        config.client_notifications.global_hourly_limit = limit;
        let policy = ClientNotificationPolicy::from(&config.client_notifications);
        store
            .sync_client_notification_runtime(
                &policy,
                &NotificationTemplateContext::from_config(&config),
                Utc::now(),
            )
            .await
            .unwrap();
        insert_installation(&store, "device").await;
        let now = Utc::now().to_rfc3339();
        let conn = store.conn.lock().await;
        let table = match queue {
            Client => {
                conn.execute(
                    "INSERT INTO installation_notification_state
                     (installation_id, presence_state, offline_episode, created_at, updated_at)
                     VALUES ('device', 'offline', 1, ?1, ?1)",
                    params![now],
                )
                .unwrap();
                "notification_deliveries"
            }
            Chat => {
                conn.execute(
                    "INSERT INTO chat_rooms(id, installation_id, client_label_snapshot,
                     owner_user_id_snapshot, owner_email_snapshot, created_at, updated_at)
                     VALUES ('room','device','Device','owner','owner@example.com',?1,?1)",
                    params![now],
                )
                .unwrap();
                "chat_email_deliveries"
            }
        };
        drop(conn);
        let mail = Self {
            queue,
            table,
            store,
            config,
            policy,
        };
        mail.enqueue(1).await;
        mail
    }

    async fn enqueue(&self, n: i64) {
        let conn = self.store.conn.lock().await;
        let now = (Utc::now() - Delta::minutes(2)).to_rfc3339();
        let id = format!("mail-{n}!");
        match self.queue {
            Client => {
                conn.execute(
                    "INSERT INTO client_notification_events(id, dedupe_key, kind, installation_id,
                     episode, status, occurred_at, not_before, snapshot_json, created_at, updated_at)
                     VALUES (?1, ?1, 'client_offline', 'device', 1, 'batched', ?2, ?2, '{}', ?2, ?2)",
                    params![id,now],
                ).unwrap();
                conn.execute(
                    "INSERT INTO notification_deliveries(id, notification_lane, recipient,
                     from_address, reply_to, subject, html_body, text_body, idempotency_key,
                     status, not_before, template_fingerprint, created_at, updated_at)
                     VALUES (?1, 'offline', 'owner@example.com', ?2, 'old-reply@example.com',
                     'offline', '<b>device</b>', ?1, ?1, 'pending', ?3, 'test', ?3, ?3)",
                    params![id, OLD, now],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO notification_delivery_items VALUES (?1,?1,'owner@example.com','email')",
                    params![id],
                ).unwrap();
            }
            Chat => {
                // Two messages per closed window. A partial read must not suppress it.
                let start = (Utc::now() - Delta::minutes(n + 3)).to_rfc3339();
                for suffix in ["a", "b"] {
                    let message = format!("{id}{suffix}");
                    conn.execute(
                        "INSERT INTO chat_messages(id, room_id, author_user_id, author_email,
                         author_label, client_message_id, body, created_at, updated_at)
                         VALUES (?1,'room','visitor','visitor@example.com','Visitor',?1,?1,?2,?2)",
                        params![message, start],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO chat_email_events(id,message_id,room_id,installation_id,
                         owner_generation,recipient,status,window_started_at,window_ends_at,created_at,updated_at)
                         VALUES (?1,?1,'room','device',1,'owner@example.com','pending',?2,?3,?2,?2)",
                        params![message,start,now],
                    ).unwrap();
                }
            }
        }
    }

    async fn cycle(&mut self, reply: Reply) -> Vec<CapturedRequest> {
        let timeout = reply == TIMEOUT;
        let delay = if timeout {
            Duration::from_secs(5)
        } else {
            Duration::ZERO
        };
        let (endpoint, requests, server) =
            start_mock_resend_with_delay(reply.0, reply.1, None, delay).await;
        self.store.platform_email = Arc::new(PlatformEmail::mock(&endpoint));
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(if timeout { 250 } else { 5_000 }))
            .build()
            .unwrap();
        let template = NotificationTemplateContext::from_config(&self.config);
        match self.queue {
            Client => run_notification_cycle(
                &self.store,
                &self.policy,
                &template,
                self.config.resend_api_key.as_deref(),
                None,
                &http,
                &self.store.platform_email,
                &http,
                None,
                None,
                "worker",
                false,
            )
            .await
            .unwrap(),
            Chat => crate::client_chat::run_chat_email_cycle(
                &self.store,
                &self.config,
                &template,
                &http,
                "worker",
                Utc::now(),
            )
            .await
            .unwrap(),
        }
        server.abort();
        requests.lock().await.clone()
    }

    async fn one(&mut self, reply: Reply) -> CapturedRequest {
        let mut requests = self.cycle(reply).await;
        assert_eq!(requests.len(), 1, "{}", self.table);
        requests.pop().unwrap()
    }

    async fn update(&self, sql: &str) {
        self.store
            .conn
            .lock()
            .await
            .execute(&format!("UPDATE {} SET {sql}", self.table), [])
            .unwrap();
    }

    // Move the two due times into the past without changing the queue classification.
    async fn due(&self) {
        let now = Utc::now();
        self.store
            .conn
            .lock()
            .await
            .execute(
                &format!(
                    "UPDATE {} SET created_at = ?1,
                      not_before = CASE WHEN not_before > created_at THEN ?2 ELSE ?1 END,
                      next_attempt_at = ?2 WHERE status = 'retry'",
                    self.table
                ),
                params![
                    (now - Delta::hours(4)).to_rfc3339(),
                    (now - Delta::minutes(1)).to_rfc3339()
                ],
            )
            .unwrap();
    }

    async fn state(&self) -> (String, i64, String) {
        self.store
            .conn
            .lock()
            .await
            .query_row(
                &format!(
                    "SELECT status, attempts, COALESCE(error_message, '') FROM {}",
                    self.table
                ),
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    }

    async fn count(&self, table: &str, condition: &str) -> i64 {
        self.store
            .conn
            .lock()
            .await
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE {condition}"),
                [],
                |r| r.get(0),
            )
            .unwrap()
    }
}

#[tokio::test]
async fn platform_refusals_retry_every_ten_minutes_until_the_queue_deadline() {
    for queue in [Client, Chat] {
        let mut mail = Mail::new(queue, 1).await;
        let mut previous = String::new();
        for i in 0..13 {
            let reply = [REJECT, DOMAIN, QUOTA][i % 3];
            let request = mail.one(reply).await;
            assert_ne!(request.idempotency_key, previous);
            previous = request.idempotency_key;
            let (status, attempts, error) = mail.state().await;
            assert_eq!((status.as_str(), attempts), ("retry", 0));
            assert!(error.contains(reply.0.as_str()));
            assert_eq!(
                mail.count(
                    mail.table,
                    "abs((julianday(next_attempt_at) - julianday(updated_at))*86400 - 600) < 0.01"
                )
                .await,
                1
            );
            if i < 3 {
                assert!(mail.cycle(ACCEPT).await.is_empty());
            }
            mail.due().await;
        }
        let error = mail.state().await.2;
        mail.update(
            "created_at = strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-24 hours','-1 second')",
        )
        .await;
        assert!(mail.cycle(ACCEPT).await.is_empty());
        assert_eq!(mail.state().await, ("dead_letter".into(), 0, error));
        if matches!(queue, Chat) {
            assert_eq!(
                mail.count("chat_email_events", "status='dead_letter'")
                    .await,
                2
            );
        }
    }
}

#[tokio::test]
async fn recovery_changes_only_sender_and_key_and_preserves_the_chat_window() {
    for queue in [Client, Chat] {
        let mut mail = Mail::new(queue, 1).await;
        if matches!(queue, Chat) {
            mail.store
                .mark_client_chat_read("room", "owner", 1)
                .await
                .unwrap();
        }
        let first = mail.one(DOMAIN).await;
        mail.due().await;
        mail.config.resend_from = Some(NEW.into());
        mail.config.resend_reply_to = Some("new-reply@example.com".into());
        mail.config.resend_api_key = Some("re_fixed".into());
        let sent = mail.one(ACCEPT).await;
        assert_ne!(sent.idempotency_key, first.idempotency_key);
        let mut original: Value = serde_json::from_slice(&first.body).unwrap();
        assert_eq!(original["from"], OLD);
        original["from"] = NEW.into();
        original["reply_to"] = "new-reply@example.com".into();
        assert_eq!(
            serde_json::from_slice::<Value>(&sent.body).unwrap(),
            original
        );
        if matches!(queue, Chat) {
            // A repeated aggregation after rotation must find even a sent delivery.
            mail.store
                .conn
                .lock()
                .await
                .execute("UPDATE chat_email_events SET status = 'pending'", [])
                .unwrap();
        }
        assert!(mail.cycle(ACCEPT).await.is_empty());
        assert_eq!(mail.count(mail.table, "1").await, 1);
        if matches!(queue, Chat) {
            assert_eq!(mail.count("chat_email_events", "status='sent'").await, 2);
        }
        assert_eq!(mail.state().await, ("sent".into(), 1, String::new()));
        assert_eq!(mail.count("email_send_logs", "status='sent'").await, 1);
    }
}

#[tokio::test]
async fn uncertain_requests_stay_frozen_even_across_later_refusals() {
    for queue in [Client, Chat] {
        for reply in [
            TIMEOUT,
            (StatusCode::BAD_GATEWAY, "upstream"),
            (StatusCode::OK, "{}"),
        ] {
            let mut mail = Mail::new(queue, 100).await;
            if reply == TIMEOUT {
                mail.one(REJECT).await;
                mail.due().await;
            }
            let uncertain = mail.one(reply).await;
            assert_eq!(mail.state().await.1, 1);
            mail.config.resend_from = Some(NEW.into());
            mail.config.resend_reply_to = None;
            mail.due().await;
            assert_eq!(mail.one(REJECT).await, uncertain);
            assert_eq!(mail.state().await.1, 1);
            mail.due().await;
            assert_eq!(mail.one(ACCEPT).await, uncertain);
        }
    }
}

#[tokio::test]
async fn invalid_recipient_is_permanent_and_ordinary_failures_still_stop_at_twelve() {
    for queue in [Client, Chat] {
        let mut mail = Mail::new(queue, 100).await;
        mail.one((
            StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"name":"invalid_to_address"}"#,
        ))
        .await;
        let (status, attempts, _) = mail.state().await;
        assert_eq!((status.as_str(), attempts), ("dead_letter", 1));
        assert!(mail.cycle(ACCEPT).await.is_empty());

        let mut mail = Mail::new(queue, 100).await;
        mail.one(QUOTA).await;
        mail.update("attempts=11").await;
        mail.due().await;
        mail.one((StatusCode::INTERNAL_SERVER_ERROR, "unknown"))
            .await;
        let (status, attempts, _) = mail.state().await;
        assert_eq!((status.as_str(), attempts), ("dead_letter", 12));
    }
}

#[tokio::test]
async fn recovered_device_and_fully_read_chat_cancel_only_the_catch_up() {
    let mut client = Mail::new(Client, 1).await;
    client.one(REJECT).await;
    client.due().await;
    client
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE installation_notification_state SET presence_state='online'",
            [],
        )
        .unwrap();
    assert!(client.cycle(ACCEPT).await.is_empty());
    assert_eq!(client.state().await.0, "cancelled_recovered");

    let mut chat = Mail::new(Chat, 1).await;
    chat.store
        .mark_client_chat_read("room", "owner", i64::MAX)
        .await
        .unwrap();
    chat.one(REJECT).await;
    chat.due().await;
    assert!(chat.cycle(ACCEPT).await.is_empty());
    assert_eq!(chat.state().await.0, "cancelled");
    assert_eq!(
        chat.count("chat_email_events", "status='cancelled'").await,
        2
    );
}

#[tokio::test]
async fn rejected_attempts_leave_both_client_hourly_limits_available() {
    let mut mail = Mail::new(Client, 1).await;
    mail.one(REJECT).await;
    mail.due().await;
    mail.one(ACCEPT).await;
    mail.enqueue(2).await;
    let fresh = mail.one(ACCEPT).await;
    assert_eq!(fresh.idempotency_key, "mail-2!");
    mail.enqueue(3).await;
    assert!(mail.cycle(ACCEPT).await.is_empty());
    assert_eq!(
        mail.count(
            "notification_delivery_attempts",
            "status = 'cancelled' AND started_at IS NOT NULL AND error_message LIKE '%401%'"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn fresh_mail_precedes_backlog_and_each_queue_caps_recovery_at_twenty_and_fifty() {
    for queue in [Client, Chat] {
        let mut mail = Mail::new(queue, 100).await;
        for n in 2..=51 {
            mail.enqueue(n).await;
        }
        for expected in [25, 25, 1] {
            assert_eq!(mail.cycle(REJECT).await.len(), expected);
        }
        mail.due().await;
        mail.enqueue(52).await;
        let first = mail.cycle(ACCEPT).await;
        assert_eq!(first.len(), 21);
        assert!(String::from_utf8_lossy(&first[0].body).contains("mail-52!"));
        for expected in [20, 10, 0] {
            assert!(mail.cycle(ACCEPT).await.is_empty());
            mail.update("sent_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-2 hours'), updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-2 hours')
                         WHERE status='sent'").await;
            assert_eq!(mail.cycle(ACCEPT).await.len(), expected);
        }
        assert_eq!(mail.count(mail.table, "status='retry'").await, 1);
    }
}

#[tokio::test]
async fn manual_chat_retry_sends_after_the_automatic_deadline() {
    // Refused every time: the retry uses the repaired sender. Possibly sent
    // before: it keeps the original request.
    for uncertain in [false, true] {
        let mut mail = Mail::new(Chat, 1).await;
        let mut first = mail.one(REJECT).await;
        if uncertain {
            mail.due().await;
            first = mail.one((StatusCode::BAD_GATEWAY, "upstream")).await;
        }
        mail.update(
            "created_at = strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-25 hours'),
             not_before = strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-24 hours')",
        )
        .await;
        assert!(mail.cycle(ACCEPT).await.is_empty());
        assert_eq!(mail.state().await.0, "dead_letter");
        mail.config.resend_from = Some(NEW.into());
        let id: String = mail
            .store
            .conn
            .lock()
            .await
            .query_row("SELECT id FROM chat_email_deliveries", [], |r| r.get(0))
            .unwrap();
        mail.store
            .requeue_client_chat_delivery(
                &id,
                &NotificationTemplateContext::from_config(&mail.config),
                Utc::now(),
            )
            .await
            .unwrap();
        let sent = mail.one(ACCEPT).await;
        assert_eq!(sent.idempotency_key == first.idempotency_key, uncertain);
        let body: Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(body["from"], if uncertain { OLD } else { NEW });
        assert_eq!(mail.state().await.0, "sent");
        assert_eq!(mail.count("chat_email_events", "status='sent'").await, 2);
    }
}
