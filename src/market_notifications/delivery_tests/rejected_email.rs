use super::*;
use crate::email_health::PlatformEmail;
use crate::notifications::{
    DeliveryFailure, FrozenEmailEnvelope, send_resend_frozen_email_to, tests::start_mock_resend,
};
use axum::http::StatusCode;

fn at(seconds: i64) -> String {
    (DateTime::parse_from_rfc3339(AT).unwrap() + chrono::Duration::seconds(seconds)).to_rfc3339()
}

fn mail(c: &Connection, i: &Claimed, envelope: Value, seconds: i64) -> Prepared {
    prepare_tx(c, i, "email", "receipt", envelope, true, &at(seconds)).unwrap()
}

async fn rejection(status: u16, name: &str) -> Result<String, DeliveryFailure> {
    let body = json!({"name":name,"message":"monthly_quota_exceeded"}).to_string();
    let (endpoint, _, server) =
        start_mock_resend(StatusCode::from_u16(status).unwrap(), &body, None).await;
    let result = send_resend_frozen_email_to(
        &reqwest::Client::builder().no_proxy().build().unwrap(),
        "mock-key",
        FrozenEmailEnvelope {
            from: "router@example.test",
            recipient: "buyer@example.test",
            subject: "Receipt",
            html: "<p>Receipt</p>",
            text: "Receipt",
            reply_to: None,
            idempotency_key: "test-receipt",
        },
        &PlatformEmail::mock(&endpoint),
    )
    .await;
    server.abort();
    result
}

#[tokio::test]
async fn platform_rejections_wait_ten_minutes_without_spending_attempts() {
    for (status, name) in [
        (401, "invalid_api_key"),
        (403, "validation_error"),
        (429, "daily_quota_exceeded"),
    ] {
        let rejected = rejection(status, name).await;
        let error = rejected.as_ref().unwrap_err();
        assert!(error.platform_rejected);
        assert_eq!(error.retryable, status == 429);
        let c = db();
        let i = task(&c);
        let mut a = sending(mail(&c, &i, envelope(), 0));
        for n in 0..20 {
            let now = n * 600;
            assert_eq!(a.attempts, 1);
            assert!(finish_attempt_tx(&c, &a, &rejected, &at(now)).unwrap());
            assert!(c.query_row(
                "SELECT status='queued' AND attempts=0 AND first_attempt_at IS NULL AND created_at=?2
                 FROM market_notification_deliveries WHERE id=?1", params![a.id, AT], |r| r.get::<_,bool>(0)
            ).unwrap());
            assert!(
                matches!(mail(&c, &i, envelope(), now+599), Prepared::Deferred(t) if t.to_rfc3339()==at(now+600))
            );
            let next = sending(mail(&c, &i, envelope(), now + 600));
            assert_ne!(next.key, a.key);
            assert!(!finish_attempt_tx(&c, &a, &rejected, &at(now + 600)).unwrap());
            a = next;
        }
        assert!(finish_attempt_tx(&c, &a, &Ok("accepted".into()), &at(12000)).unwrap());
        assert!(matches!(mail(&c, &i, envelope(), 12600), Prepared::Done(s) if s=="sent"));
    }
}

#[tokio::test]
async fn address_rejection_rate_limit_and_server_error_keep_their_original_rules() {
    for (status, name, expected) in [
        (422, "invalid_to_address", "failed"),
        (429, "rate_limit_exceeded", "queued"),
        (503, "invalid_api_key", "queued"),
    ] {
        let result = rejection(status, name).await;
        assert!(!result.as_ref().unwrap_err().platform_rejected);
        let c = db();
        let i = task(&c);
        let a = sending(mail(&c, &i, envelope(), 0));
        finish_attempt_tx(&c, &a, &result, AT).unwrap();
        assert!(c.query_row(
            "SELECT status=?1 AND attempts=1 AND first_attempt_at=?2 AND next_attempt_at=?3 FROM market_notification_deliveries",
            params![expected, AT, at(120)], |r| r.get::<_,bool>(0)
        ).unwrap());
    }
}

#[tokio::test]
async fn rejection_after_timeout_preserves_the_first_attempt_and_blocks_account_changes() {
    let c = db();
    let i = task(&c);
    let first = sending(mail(&c, &i, envelope(), 0));
    finish_attempt_tx(&c, &first, &Err(failure("timeout", true, None)), AT).unwrap();
    let second = sending(mail(&c, &i, envelope(), 120));
    let rejected = rejection(401, "invalid_api_key").await;
    finish_attempt_tx(&c, &second, &rejected, &at(120)).unwrap();
    assert!(c.query_row(
        "SELECT status='queued' AND attempts=1 AND first_attempt_at=?1 AND next_attempt_at=?2 FROM market_notification_deliveries",
        params![AT, at(720)], |r| r.get::<_,bool>(0)
    ).unwrap());
    let mut changed = envelope();
    changed["credentialFingerprint"] = json!("new-account");
    assert!(matches!(mail(&c, &i, changed, 720), Prepared::Done(s) if s=="uncertain"));
}

#[tokio::test]
async fn an_unclear_result_after_refusals_never_outlives_the_first_day() {
    let rejected = rejection(401, "invalid_api_key").await;
    let c = db();
    let i = task(&c);
    let first = sending(mail(&c, &i, envelope(), 0));
    finish_attempt_tx(&c, &first, &rejected, AT).unwrap();
    let late = sending(mail(&c, &i, envelope(), 86_000));
    let timeout = Err(failure("timeout", true, None));
    finish_attempt_tx(&c, &late, &timeout, &at(86_000)).unwrap();
    let retry = sending(mail(&c, &i, envelope(), 86_120));
    assert_eq!(retry.key, late.key);
    finish_attempt_tx(&c, &retry, &timeout, &at(86_120)).unwrap();
    assert!(matches!(mail(&c, &i, envelope(), 86_400), Prepared::Done(s) if s=="uncertain"));
}

#[tokio::test]
async fn held_back_mail_is_paced_and_new_mail_is_not() {
    let rejected = rejection(429, "daily_quota_exceeded").await;
    let c = db();
    let mut held = Vec::new();
    for n in 0..60 {
        let mut i = task(&c);
        i.payload["notificationEventKey"] = json!(format!("held-{n}"));
        let a = sending(mail(&c, &i, envelope(), 0));
        finish_attempt_tx(&c, &a, &rejected, AT).unwrap();
        held.push(i);
    }
    // A refused retry leaves the whole budget for the moment mail works again.
    for i in &held {
        let a = sending(mail(&c, i, envelope(), 600));
        finish_attempt_tx(&c, &a, &rejected, &at(600)).unwrap();
    }
    let send_due = |seconds: i64| {
        let mut sent = 0;
        for i in &held {
            match mail(&c, i, envelope(), seconds) {
                Prepared::Send(a) => {
                    finish_attempt_tx(&c, &a, &Ok("accepted".into()), &at(seconds)).unwrap();
                    sent += 1;
                }
                Prepared::Deferred(t) => assert_eq!(t.to_rfc3339(), at(seconds + 600)),
                Prepared::Done(s) => assert_eq!(s, "sent"),
            }
        }
        sent
    };
    assert_eq!(send_due(1_200), 20);
    assert_eq!(send_due(1_800), 0);
    let mut new = task(&c);
    new.payload["notificationEventKey"] = json!("new");
    let a = sending(mail(&c, &new, envelope(), 1_800));
    finish_attempt_tx(&c, &a, &Ok("accepted".into()), &at(1_800)).unwrap();
    assert_eq!(send_due(4_801), 20);
    assert_eq!(send_due(8_402), 10);
    assert_eq!(send_due(12_003), 0);
}

#[tokio::test]
async fn quota_rejections_honor_retry_after_and_expire_from_delivery_creation() {
    let mut rejected = rejection(429, "monthly_quota_exceeded").await;
    rejected.as_mut().unwrap_err().retry_at = Some(at(900).parse().unwrap());
    for (seconds, expected) in [(86399, "queued"), (86400, "failed")] {
        let c = db();
        let i = task(&c);
        let first = sending(mail(&c, &i, envelope(), 0));
        finish_attempt_tx(&c, &first, &rejected, AT).unwrap();
        assert!(
            matches!(mail(&c, &i, envelope(), 600), Prepared::Deferred(t) if t.to_rfc3339()==at(900))
        );
        let a = sending(mail(&c, &i, envelope(), 86399));
        finish_attempt_tx(&c, &a, &rejected, &at(seconds)).unwrap();
        assert!(
            c.query_row(
                "SELECT status=?1 AND attempts=0 FROM market_notification_deliveries",
                params![expected],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        assert!(matches!(mail(&c, &i, envelope(), 86400), Prepared::Done(s) if s=="failed"));
    }
}

#[tokio::test]
async fn only_current_mail_retries_with_new_credentials_and_never_repeats_telegram() {
    use crate::proxy::{
        ProxyRegistry,
        tests::{proxy_test_config, proxy_test_state},
    };
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = proxy_test_config("rejected-mail");
    config.database.path = dir.path().join("router.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.resend_from = Some("old@example.test".into());
    config.resend_api_key = Some("old-key".into());
    let mut state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let (platform, denied) = crate::notifications::tests::rejecting_resend().await;
    state.store.platform_email = platform;
    let now = (Utc::now() - chrono::Duration::minutes(1)).to_rfc3339();
    for user in ["current", "obsolete", "disabled", "changed"] {
        let i = {
            let c = state.store.conn.lock().await;
            c.execute("INSERT INTO users(id,email_normalized,status,email_verified_at,created_at,last_login_at)
                VALUES(?1,?1||'@example.test','active',?2,?2,?2)",params![user,now]).unwrap();
            let kind = if user == "obsolete" {
                c.execute("INSERT INTO market_voucher_seller_suspensions(user_id,version,suspended,reason,updated_at)
                    VALUES(?1,1,1,'test',?2)",params![user,now]).unwrap();
                "voucher_seller_changed"
            } else {
                "seller_income_week"
            };
            enqueue_user_notification_tx(
                &c,
                "provider",
                user,
                kind,
                "seller",
                user,
                user,
                json!({"suspended":true}),
                &now,
            )
            .unwrap();
            let i = claim_tx(&c, "worker", &now).unwrap().remove(0);
            if user == "current" {
                c.execute("INSERT INTO user_notification_channels(user_id,channel,enabled,state,target,created_at,updated_at)
                    VALUES('current','telegram',1,'ready','42',?1,?1)",params![now]).unwrap();
                let tg = sending(
                    prepare_tx(
                        &c,
                        &i,
                        "telegram",
                        purpose(&i).unwrap(),
                        json!({"target":"42"}),
                        true,
                        &now,
                    )
                    .unwrap(),
                );
                finish_attempt_tx(&c, &tg, &Ok("telegram-once".into()), &now).unwrap();
            }
            i
        };
        let result = delivery::deliver(&state, &http, &i).await;
        assert!(result.as_ref().unwrap_err().retryable);
        let c = state.store.conn.lock().await;
        finish_tx(&c, &i, &result, &now).unwrap();
        assert!(c.query_row(
            "SELECT n.status='queued' AND d.status='queued' AND n.next_attempt_at=d.next_attempt_at
             FROM market_notification_outbox n JOIN market_notification_deliveries d ON d.event_id=n.id
             WHERE n.id=?1 AND d.channel='email'",params![i.id], |r| r.get::<_,bool>(0)
        ).unwrap());
    }
    denied.abort();
    {
        let c = state.store.conn.lock().await;
        c.execute_batch("UPDATE market_voucher_seller_suspensions SET suspended=0 WHERE user_id='obsolete';
            INSERT INTO market_notification_preferences VALUES('disabled','seller_income_week',0,'t');
            UPDATE users SET email_normalized='new@example.test' WHERE id='changed';").unwrap();
        // Make both queues due without sleeping or changing the creation time.
        c.execute(
            "UPDATE market_notification_deliveries SET next_attempt_at=?1 WHERE status='queued'",
            params![now],
        )
        .unwrap();
        c.execute(
            "UPDATE market_notification_outbox SET next_attempt_at=?1 WHERE status='queued'",
            params![now],
        )
        .unwrap();
    }
    state.config.resend_api_key = Some("new-key".into());
    state.config.resend_from = Some("new-sender@example.test".into());
    let (url, requests, accepted) =
        start_mock_resend(StatusCode::OK, r#"{"id":"email-once"}"#, None).await;
    state.store.platform_email = Arc::new(PlatformEmail::mock(&url));
    for _ in 0..4 {
        let i = claim_tx(&*state.store.conn.lock().await, "worker", &now)
            .unwrap()
            .remove(0);
        let result = delivery::deliver(&state, &http, &i).await;
        let expected = match i.recipient_user_id.as_str() {
            "current" => "email:sent,telegram:sent",
            "obsolete" => "superseded",
            "disabled" => "suppressed",
            "changed" => "email:suppressed",
            _ => unreachable!(),
        };
        assert_eq!(result.as_ref().unwrap(), expected);
        finish_tx(&*state.store.conn.lock().await, &i, &result, &now).unwrap();
    }
    accepted.abort();
    assert_eq!(requests.lock().await.len(), 1);
    let c = state.store.conn.lock().await;
    assert!(claim_tx(&c, "worker", &now).unwrap().is_empty());
    assert!(c.query_row(
        "SELECT attempts=1 AND provider_message_id='email-once' AND json_extract(envelope_json,'$.credentialFingerprint')=?1
            AND json_extract(envelope_json,'$.from')='TokenSwitch <new-sender@example.test>'
         FROM market_notification_deliveries WHERE recipient_user_id='current' AND channel='email'",
        params![hex::encode(Sha256::digest(b"new-key"))], |r| r.get::<_,bool>(0)
    ).unwrap());
    assert!(c.query_row(
        "SELECT attempts=1 AND provider_message_id='telegram-once' FROM market_notification_deliveries WHERE channel='telegram'",
        [], |r| r.get::<_,bool>(0)
    ).unwrap());
}
