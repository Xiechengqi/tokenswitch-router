use super::*;

pub(super) fn changes(c: &Connection) -> i64 {
    c.query_row("SELECT total_changes()", [], |r| r.get(0))
        .unwrap()
}

async fn total(store: &AppStore) -> i64 {
    changes(&*store.conn.lock().await)
}

fn metadata(ip: Option<&str>, country: Option<&str>) -> ClientMetadata {
    ClientMetadata {
        ip: ip.map(str::to_owned),
        country_code: country.map(str::to_owned),
    }
}

#[tokio::test]
async fn second_touch_compares_both_optional_fields_and_the_five_second_boundary() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    insert_installation(&store, "inst").await;
    let c = store.conn.lock().await;
    let now = Utc::now();
    let touch = |ip, country, delta, writes| {
        let before = changes(&c);
        touch_installation_activity(
            &c,
            "inst",
            &metadata(ip, country),
            now + Duration::seconds(delta),
        )
        .unwrap();
        assert_eq!(changes(&c) - before, writes, "{ip:?} {country:?} {delta}");
    };
    let ip = Some("192.0.2.1");
    touch(None, None, 0, 0);
    touch(ip, None, 0, 1);
    touch(ip, Some("CN"), 0, 1);
    touch(ip, Some("CN"), 1, 0);
    touch(Some("192.0.2.2"), None, 2, 1);
    touch(None, Some("US"), 3, 1);
    touch(None, None, 8, 0);
    touch(None, None, 9, 1);
    touch(None, None, 8, 1);
    let installation = get_installation(&c, "inst").unwrap().unwrap();
    assert_eq!(installation.last_seen_ip.as_deref(), Some("192.0.2.2"));
    assert_eq!(installation.country_code.as_deref(), Some("US"));
    assert_eq!(installation.last_seen_at, now + Duration::seconds(8));
}

#[tokio::test]
async fn every_signed_heartbeat_and_the_standalone_legacy_heartbeat_are_recorded() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let key = insert_signed_installation(&store, "inst").await;
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE installations SET last_seen_at=?1",
            params![(Utc::now() - Duration::seconds(10)).to_rfc3339()],
        )
        .unwrap();
    let payload = ["share"];
    for nonce in ["first", "second", "third"] {
        let before = total(&store).await;
        let now = Utc::now();
        let ms = now.timestamp_millis();
        let signature = sign_test_payload(&key, "inst", "share_edit_events", &payload, ms, nonce);
        store
            .verify_share_edit_event_stream("inst", &payload, ms, nonce, &signature)
            .await
            .unwrap();
        let c = store.conn.lock().await;
        assert_eq!(changes(&c) - before, 2); // nonce plus presence, even back to back
        let seen = get_installation(&c, "inst").unwrap().unwrap().last_seen_at;
        assert!((now..=Utc::now()).contains(&seen));
    }
    let before = total(&store).await;
    store
        .record_share_heartbeat(
            ShareHeartbeatRequest {
                installation_id: "inst".into(),
                share_id: "s".into(),
            },
            metadata(None, None),
        )
        .await
        .unwrap();
    assert_eq!(total(&store).await - before, 1);
}

pub(super) async fn new_key(store: &AppStore) -> String {
    let user = store
        .ensure_user_by_email("buyer@example.org")
        .await
        .unwrap();
    let raw = share_keys::create(
        &*store.conn.lock().await,
        &user.id,
        share_keys::Rules {
            name: "meter".into(),
            share_ids: vec![],
            daily_limit_picos: Some("1".into()),
            expires_ms: None,
        },
        Utc::now(),
        None,
    )
    .unwrap();
    hash_token(&raw)
}

#[tokio::test]
async fn key_first_use_stale_and_future_are_written_but_recent_is_not() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let hash = new_key(&store).await;
    for (age, writes) in [
        (None, 1),
        (None, 0),
        (Some(59), 0),
        (Some(61), 1),
        (Some(-30), 1),
    ] {
        if let Some(age) = age {
            store
                .conn
                .lock()
                .await
                .execute(
                    "UPDATE user_api_tokens SET last_used_at=?1",
                    params![(Utc::now() - Duration::seconds(age)).to_rfc3339()],
                )
                .unwrap();
        }
        let before = total(&store).await;
        let now = Utc::now();
        store
            .lookup_key_for_request(&hash, "share:invoke", false)
            .await
            .unwrap()
            .unwrap();
        let c = store.conn.lock().await;
        assert_eq!(changes(&c) - before, writes);
        if writes == 1 {
            let used: String = c
                .query_row("SELECT last_used_at FROM user_api_tokens", [], |r| r.get(0))
                .unwrap();
            assert!((now..=Utc::now()).contains(&parse_dt_sql(&used).unwrap()));
        }
    }
}

#[tokio::test]
async fn session_repairs_email_and_usage_independently_and_always_revalidates() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    for (i, invalidate) in [
        "UPDATE user_sessions SET revoked_at=created_at",
        "UPDATE user_sessions SET access_expires_at=created_at",
        "UPDATE user_sessions SET refresh_expires_at=created_at",
        "UPDATE users SET auth_version=auth_version+1",
        "UPDATE users SET status='blocked'",
    ]
    .iter()
    .enumerate()
    {
        let token = format!("token-{i}");
        let user = store
            .ensure_user_by_email(&format!("user{i}@example.org"))
            .await
            .unwrap();
        let mut session = chat_test_session(&user.id, &user.email);
        session.access_token_hash = hash_token(&token);
        persist_session(&*store.conn.lock().await, &session).unwrap();
        for (age, writes) in [
            (None, 1),
            (None, 0),
            (Some(295), 0),
            (Some(301), 1),
            (Some(-10), 1),
        ] {
            if let Some(age) = age {
                store
                    .conn
                    .lock()
                    .await
                    .execute(
                        "UPDATE user_sessions SET last_used_at=?1 WHERE id=?2",
                        params![
                            (Utc::now() - Duration::seconds(age)).to_rfc3339(),
                            session.session_id
                        ],
                    )
                    .unwrap();
            }
            let before = total(&store).await;
            let now = Utc::now();
            let original = store
                .resolve_session_by_access_token(&token)
                .await
                .unwrap()
                .unwrap();
            let c = store.conn.lock().await;
            assert_eq!(changes(&c) - before, writes);
            let saved = get_session_by_access_hash(&c, &session.access_token_hash)
                .unwrap()
                .unwrap();
            if age.is_some() && writes == 1 {
                assert!((now..=Utc::now()).contains(&saved.last_used_at));
            } else {
                assert_eq!(saved.last_used_at, original.last_used_at);
            }
        }
        store.conn.lock().await.execute(invalidate, []).unwrap();
        let before = total(&store).await;
        assert!(
            store
                .resolve_session_by_access_token(&token)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(total(&store).await, before);
    }
}

#[tokio::test]
async fn disabled_telegram_compares_each_field_and_still_cleans_new_deliveries() {
    let (store, cfg) = setup_store("disabled-telegram").await;
    let email = "owner@example.com";
    store
        .apply_telegram_bot_identity("123", "router_bot", "test")
        .await
        .unwrap();
    bind_test_telegram(&store, email, "123", "4242").await;
    store
        .create_telegram_bind_link(email, 900, None)
        .await
        .unwrap();
    let pending = |c: &Connection, id: &str| {
        insert_test_notification_batch(c, id, email, "pending", Utc::now(), None, None, None);
        c.execute("UPDATE notification_deliveries SET channel='telegram',channel_target='4242',provider_identity='123' WHERE id=?1",params![id]).unwrap();
    };
    pending(&*store.conn.lock().await, "early");
    store.mark_telegram_bot_disabled().await.unwrap();
    let c = store.conn.lock().await;
    let disabled = || {
        c.query_row("SELECT readiness='disabled' AND transport_status='unknown'
          AND config_fingerprint IS NULL AND last_error IS NULL AND last_failure_code IS NULL
          AND last_failure_hint IS NULL AND last_failure_details_json IS NULL AND last_failure_at IS NULL
          FROM telegram_bot_runtime",[],|r|r.get::<_,bool>(0)).unwrap()
    };
    assert!(disabled());
    assert_eq!(c.query_row("SELECT COUNT(*) FROM telegram_bind_tokens WHERE revoked_at IS NOT NULL AND consumed_at IS NULL",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    let cancelled = || {
        c.query_row(
            "SELECT COUNT(*) FROM notification_deliveries WHERE status='cancelled_channel_changed'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(cancelled(), 1);
    let mark = || {
        crate::telegram::bind::mark_telegram_bot_disabled_tx(&c, &Utc::now().to_rfc3339()).unwrap()
    };
    let before = changes(&c);
    mark();
    assert_eq!(changes(&c), before);
    for change in [
        "readiness='ready'",
        "transport_status='error'",
        "config_fingerprint='old'",
        "last_error='old'",
        "last_failure_code='old'",
        "last_failure_hint='old'",
        "last_failure_details_json='{}'",
        "last_failure_at='2026-12-01T12:00:00Z'",
    ] {
        c.execute(&format!("UPDATE telegram_bot_runtime SET {change}"), [])
            .unwrap();
        let before = changes(&c);
        mark();
        assert_eq!(changes(&c) - before, 1, "{change}");
        assert!(disabled());
    }
    pending(&c, "late");
    let updated = || {
        c.query_row("SELECT updated_at FROM telegram_bot_runtime", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
    };
    let at = updated();
    mark();
    assert_eq!(cancelled(), 2);
    assert_eq!(updated(), at);
    drop(c);
    drop(store);
    let _ = std::fs::remove_file(cfg.database.path);
}

#[tokio::test]
async fn cursor_changes_only_on_insert_advance_or_owner_switch() {
    let (store, cfg) = setup_store("cursor-changes").await;
    for id in ["a", "b"] {
        insert_installation(&store, id).await;
    }
    insert_share(&store, "a", "s", "cursor-test", "active").await;
    for (owner, next, expected, writes) in [
        ("a", 4, 4, 1),
        ("a", 4, 4, 0),
        ("a", 5, 5, 1),
        ("a", 1, 5, 0),
        ("b", 5, 5, 1),
        ("a", 1, 1, 1),
    ] {
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE shares SET installation_id=?1 WHERE share_id='s'",
                params![owner],
            )
            .unwrap();
        let before = total(&store).await;
        store
            .persist_share_request_log_recovery_page(owner, "s", next, &[])
            .await
            .unwrap();
        assert_eq!(total(&store).await - before, writes);
        assert_eq!(
            store
                .share_request_log_recovery_cursor("s", owner)
                .await
                .unwrap(),
            expected
        );
    }
    drop(store);
    let _ = std::fs::remove_file(cfg.database.path);
}

// Extending any SET list must also extend the one-field-at-a-time cases above.
#[test]
fn guarded_assignments_are_all_covered() {
    let store = include_str!("../../store.rs");
    let bot = include_str!("../../telegram/bind.rs");
    for (source, function, statement, expected) in [
        (
            store,
            "fn touch_installation_activity(",
            "UPDATE installations",
            "last_seen_at last_seen_ip country_code",
        ),
        (
            store,
            "fn lookup_key_for_request(",
            "UPDATE user_api_tokens",
            "last_used_at",
        ),
        (
            store,
            "fn resolve_session_by_access_token(",
            "UPDATE users",
            "email_verified_at",
        ),
        (
            store,
            "fn resolve_session_by_access_token(",
            "UPDATE user_sessions",
            "last_used_at",
        ),
        (
            store,
            "fn persist_share_request_log_recovery_page(",
            "ON CONFLICT(share_id) DO UPDATE",
            "installation_id export_sequence updated_at",
        ),
        (
            bot,
            "fn mark_telegram_bot_disabled_tx(",
            "UPDATE telegram_bot_runtime",
            "readiness transport_status config_fingerprint last_error last_failure_code last_failure_hint last_failure_details_json last_failure_at updated_at",
        ),
    ] {
        let sql = source
            .split_once(function)
            .unwrap()
            .1
            .split_once(statement)
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        let (set, condition) = sql.split_once("WHERE").unwrap();
        let fields = expected.split_whitespace();
        assert_eq!(
            set.matches('=').count(),
            fields.clone().count(),
            "{function}"
        );
        for field in fields {
            assert!(
                set.contains(field) && (field == "updated_at" || condition.contains(field)),
                "{function} {field}"
            );
        }
    }
}
