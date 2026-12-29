use super::*;
use serde_json::{Value, json};

fn records(c: &Connection) -> Value {
    let count = |table: &str| {
        c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    json!([
        wallet_snapshot_tx(c, "sender").unwrap(),
        wallet_snapshot_tx(c, "recipient").unwrap(),
        crate::market_security::known_recipient_tx(c, "sender", "recipient").unwrap(),
        count("market_wallet_accounts"),
        count("market_wallet_transfers"),
        count("market_journal_transactions"),
        count("market_journal_postings"),
        count("market_financial_authorizations"),
        count("market_notification_outbox"),
        count("market_wallet_transfer_attempts"),
    ])
}

#[test]
fn unused_quote_stays_closed_without_moving_money_or_resetting_lookup_limits() {
    let (c, actor) = fixture();
    let input = quoted(&c, 100, "unused");
    c.execute(
        "INSERT INTO market_wallet_transfer_attempts VALUES('try','sender','127.0.0.1',?1)",
        params![AT],
    )
    .unwrap();
    let before = records(&c);
    for _ in 0..2 {
        assert_eq!(
            close_quote(&c, &actor, "unused").unwrap(),
            json!({"status":"notSent"})
        );
        assert!(matches!(commit(&c, &actor, "late-confirm", &input, AT),
            Err(AppError::NotFound(message)) if message == "wallet transfer quote not found"));
    }
    assert_eq!(records(&c), before);
    assert!(!crate::market_security::known_recipient_tx(&c, "sender", "recipient").unwrap());
}

#[test]
fn only_sender_can_close_or_recover_even_when_paused_and_held() {
    let (c, actor) = fixture();
    let other = crate::market_finance_auth::test_session(&c, "recipient");
    let input = quoted(&c, 100, "used");
    let missing = close_quote(&c, &other, "missing").unwrap();
    assert_eq!(missing, json!({"status":"notSent"}));
    assert_eq!(close_quote(&c, &other, "used").unwrap(), missing);
    let sent = commit(&c, &actor, "send-once", &input, AT).unwrap();
    assert_eq!(close_quote(&c, &other, "used").unwrap(), missing);

    let expired = quoted_at(&c, 200, "expired", false, "2020-01-01T00:00:00Z");
    c.execute("UPDATE market_wallet_policy SET transfers_paused=1", [])
        .unwrap();
    crate::market_reconcile::case_tx(&c, "wallet_projection_mismatch", "wallet", "sender", AT)
        .unwrap();
    assert_eq!(
        capacity_tx(&c, "sender", AT).unwrap().blockers,
        ["paused", "finance_hold"]
    );
    let before = records(&c);
    for _ in 0..2 {
        assert_eq!(
            close_quote(&c, &actor, "used").unwrap(),
            json!({"status":"sent","transfer":sent})
        );
        assert_eq!(close_quote(&c, &actor, &expired.quote_id).unwrap(), missing);
    }
    assert!(read_quote_tx(&c, "sender", "used").is_ok());
    assert!(matches!(
        read_quote_tx(&c, "sender", "expired"),
        Err(AppError::NotFound(_))
    ));
    assert_eq!(records(&c), before);
}

#[test]
fn legacy_pending_and_released_return_the_same_sender_view_as_confirmation() {
    let (c, actor) = fixture();
    let id = legacy_pending(&c, &actor, 100, "legacy");
    for status in ["pending", "completed"] {
        let before = records(&c);
        let transfer = sender_view_tx(&c, "sender", &id).unwrap();
        assert_eq!(transfer.status, status);
        assert_eq!(
            close_quote(&c, &actor, "legacy-q").unwrap(),
            json!({"status":"sent","transfer":transfer})
        );
        assert_eq!(records(&c), before);
        if status == "pending" {
            assert_eq!(release_due_isolated(&c, AT, 10), 1);
        }
    }
}

#[test]
fn independent_confirm_and_close_writers_have_only_two_outcomes() {
    let (c, actor) = fixture();
    c.pragma_update(None, "journal_mode", "WAL").unwrap();
    c.pragma_update(None, "busy_timeout", 5000_i64).unwrap();
    let path: String = c
        .query_row(
            "SELECT file FROM pragma_database_list WHERE name='main'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let mut sent = 0;
    for i in 0..16 {
        let id = format!("race-quote-{i}");
        let input = quoted(&c, 100, &id);
        let start = std::sync::Barrier::new(2);
        let (confirmed, closed) = std::thread::scope(|s| {
            let writer = s.spawn(|| {
                let db = Connection::open(&path).unwrap();
                db.pragma_update(None, "busy_timeout", 5000_i64).unwrap();
                start.wait();
                commit(&db, &actor, &format!("race-key-{i}"), &input, AT)
            });
            start.wait();
            let result = close_quote(&c, &actor, &id).unwrap();
            (writer.join().unwrap(), result)
        });
        let count: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM market_wallet_transfers WHERE quote_id=?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        match confirmed {
            Ok(transfer) => {
                assert_eq!(closed, json!({"status":"sent","transfer":transfer}));
                assert_eq!(count, 1);
                sent += 100;
            }
            Err(AppError::NotFound(message)) if message == "wallet transfer quote not found" => {
                assert_eq!(closed, json!({"status":"notSent"}));
                assert_eq!(count, 0);
            }
            Err(e) => panic!("unexpected confirmation error: {e}"),
        }
        assert_eq!(
            wallet_snapshot_tx(&c, "sender").unwrap().posted_units,
            86_400_000 - sent
        );
        assert_eq!(
            wallet_snapshot_tx(&c, "recipient").unwrap().posted_units,
            sent
        );
    }
    for user in ["sender", "recipient"] {
        crate::market_wallet::reconcile_wallet_tx(&c, user).unwrap();
    }
}

#[test]
fn recent_same_only_counts_matching_outbound_transfers_in_the_last_day() {
    let (c, _) = fixture();
    crate::market_finance_auth::test_session(&c, "third");
    let at = "2026-10-02T00:02:00Z".parse().unwrap();
    let recent = || recent_same_tx(&c, "sender", "recipient", 100, at).unwrap();
    let send =
        |from, to, amount, time| verified_transfer_for_test(&c, from, to, amount, time).unwrap();
    send("sender", "recipient", 100, AT);
    send("sender", "recipient", 101, "2026-10-01T00:03:00Z");
    send("sender", "third", 100, "2026-10-01T00:04:00Z");
    send("recipient", "sender", 100, "2026-10-01T00:05:00Z");
    assert!(recent().is_none());
    send("sender", "recipient", 100, "2026-10-01T00:06:00Z");
    let latest = "2026-10-02T00:01:59Z";
    send("sender", "recipient", 100, latest);
    assert_eq!(json!(recent()), json!({"count":2,"latestAt":latest}));
}

#[tokio::test]
async fn close_requires_login_and_matching_device_signature_but_no_password() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use axum::{body::Body, http::Request, middleware::from_fn_with_state};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use tower::ServiceExt;

    let state = proxy_test_state(&proxy_test_config("transfer-close"), Default::default());
    let token = "close-session";
    let signing = SigningKey::from_bytes(&[41; 32]);
    {
        let c = state.store.conn.lock().await;
        let actor = crate::market_finance_auth::test_session(&c, "sender");
        c.execute("INSERT INTO auth_devices(id,public_key,kind,platform,app_version,status,created_at,last_seen_at)
            VALUES('test-login',?1,'browser','test','test','active','2020-01-01','2020-01-01')",
            params![STANDARD.encode(signing.verifying_key().as_bytes())]).unwrap();
        c.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            params![crate::store::hash_token(token), actor.session_id],
        )
        .unwrap();
        quoted(&c, 100, "private");
    }
    let app = router()
        .layer(from_fn_with_state(
            state.clone(),
            crate::market_security::middleware,
        ))
        .with_state(state.clone());
    let path = "/v1/market-wallet/transfer-quotes/private/close";
    let time = Utc::now().timestamp_millis();
    let canonical = format!(
        "market-finance-v1\n{}\ntest-login\n{}\nPOST\n{path}\n{}\n\n{time}\nclose-nonce",
        crate::market_security::origin(&state),
        hex::encode(Sha256::digest(token)),
        hex::encode(Sha256::digest(b"{}"))
    );
    let signature = STANDARD.encode(signing.sign(canonical.as_bytes()).to_bytes());
    for (login, sig, expected) in [
        (false, signature.as_str(), StatusCode::UNAUTHORIZED),
        (true, "wrong", StatusCode::FORBIDDEN),
        (true, signature.as_str(), StatusCode::OK),
    ] {
        let mut request = Request::post(path)
            .header("x-router-device", "test-login")
            .header("x-router-request-time", time.to_string())
            .header("x-router-request-nonce", "close-nonce")
            .header("x-router-request-signature", sig);
        if login {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from("{}")).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        let c = state.store.conn.lock().await;
        assert_eq!(
            read_quote_tx(&c, "sender", "private").is_ok(),
            expected != StatusCode::OK
        );
    }
}
