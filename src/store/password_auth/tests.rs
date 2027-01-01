use super::*;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};

pub(crate) fn assert_password_notices(conn: &Connection, sources: &[&str]) {
    let counts: (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*), (SELECT COUNT(*) FROM auth_password_notifications)
         FROM market_notification_outbox WHERE event_kind='login_password_changed'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (sources.len() as i64, 0));
    for (index, source) in sources.iter().enumerate() {
        let version = index as i64 + 1;
        let (payload, time): (String, String) = conn.query_row(
            "SELECT m.payload_json,e.created_at FROM market_notification_outbox m
             JOIN auth_password_events e ON e.id=m.object_id AND e.user_id=m.recipient_user_id
             WHERE m.event_kind='login_password_changed' AND m.mandatory=1
               AND m.object_kind='auth_password_event' AND m.dedupe_key='login_password_changed:'||e.id
               AND m.created_at=e.created_at AND e.auth_version=?1 AND e.source=?2",
            params![version, source], |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        // Exact allowlist, including values. No password, hash, actor or IP.
        assert!(
            serde_json::from_str::<Value>(&payload).unwrap()
                == json!({
                    "source": source, "firstSet": index == 0, "authVersion": version, "notificationTime": time
                })
        );
    }
}

// Recreate the queue as it was before the upgrade for the legacy worker tests.
fn legacy_notice_tx(conn: &Connection, event: &str) {
    assert_eq!(
        conn.execute(
            "INSERT INTO auth_password_notifications(event_id,next_attempt_at)
         SELECT object_id,created_at FROM market_notification_outbox
         WHERE event_kind='login_password_changed' AND object_id=?1",
            params![event],
        )
        .unwrap(),
        1
    );
    conn.execute(
        "DELETE FROM market_notification_outbox
        WHERE event_kind='login_password_changed' AND object_id=?1",
        params![event],
    )
    .unwrap();
}

fn fixture() -> (AppStore, Config, SigningKey) {
    let mut config = crate::store::tests::test_config("password-auth");
    config.data_dir = config.database.path.with_extension("data");
    crate::test_support::database_at(&config.database.path).unwrap();
    let store = AppStore::new(&config).unwrap();
    let key = SigningKey::generate(&mut rand::rngs::OsRng);
    (store, config, key)
}

async fn seed(store: &AppStore, key: &SigningKey) -> AuthSession {
    let now = Utc::now();
    let conn = store.conn.lock().await;
    conn.execute("INSERT INTO auth_devices(id,public_key,kind,platform,app_version,status,created_at,last_seen_at)
        VALUES('browser',?1,'browser','test','test','active',?2,?2)",
        params![base64::engine::general_purpose::STANDARD.encode(key.verifying_key().as_bytes()),now.to_rfc3339()]).unwrap();
    let user = upsert_user_by_email(&conn, "buyer@example.test", now).unwrap();
    record_verified_email_user(&conn, &user.id, now).unwrap();
    let session = AuthSession {
        financial_proof_id: None,
        session_id: "email-session".into(),
        user_id: user.id,
        email: user.email,
        auth_source_kind: AUTH_SOURCE_AUTH_DEVICE.into(),
        auth_source_id: "browser".into(),
        access_token_hash: hash_token("email-access"),
        refresh_token_hash: hash_token("email-refresh"),
        access_expires_at: now + Duration::hours(1),
        refresh_expires_at: now + Duration::days(1),
        created_at: now,
        last_used_at: now,
    };
    persist_session(&conn, &session).unwrap();
    record_email_login(&conn, &session.session_id, now).unwrap();
    session
}

fn request(key: &SigningKey, email: &str, password: &str) -> PasswordLoginRequest {
    let now = Utc::now().timestamp_millis();
    let nonce = Uuid::new_v4().to_string();
    let body = serde_json::json!({"email":email,"password":password}).to_string();
    let payload = format!("{PROTOCOL_EPOCH}\nbrowser\nauth_password_login\n{body}\n{now}\n{nonce}");
    PasswordLoginRequest {
        email: email.into(),
        password: Zeroizing::new(password.to_owned()),
        auth_device_id: "browser".into(),
        timestamp_ms: now,
        nonce,
        signature: base64::engine::general_purpose::STANDARD
            .encode(key.sign(payload.as_bytes()).to_bytes()),
    }
}

fn update(password: &str, version: i64) -> PasswordUpdateRequest {
    PasswordUpdateRequest {
        new_password: Zeroizing::new(password.to_owned()),
        expected_version: version,
        current_password: None,
        email_code: None,
        auth_device_id: None,
    }
}

pub(crate) async fn browser_code(
    store: &AppStore,
    config: &Config,
    email: &str,
    device: &str,
    code: &str,
    issued_at: DateTime<Utc>,
) {
    let mut conn = store.conn.lock().await;
    persist_sent_login_challenge(
        &mut conn,
        config,
        email,
        AUTH_SOURCE_AUTH_DEVICE,
        device,
        &hash_token(&format!("{email}:{code}")),
        None,
        &metadata(),
        issued_at,
    )
    .unwrap();
}

/// Attempts that still count as guesses; settled ones do not.
pub(crate) fn attempts(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM auth_password_attempts WHERE id NOT LIKE 'ok:%'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn unchanged(conn: &Connection, session: &AuthSession, count: i64) {
    let user = status(conn, &session.email).unwrap();
    assert!(!user.has_password);
    assert_eq!(user.version, 0);
    assert_eq!(attempts(conn), count);
    assert!(
        get_session_by_access_hash(conn, &session.access_token_hash)
            .unwrap()
            .is_some()
    );
    assert_password_notices(conn, &[]);
}

fn metadata() -> ClientMetadata {
    ClientMetadata {
        ip: Some("192.0.2.1".into()),
        country_code: None,
    }
}

#[test]
fn password_policy_accepts_six_to_128_unicode_characters_without_composition_rules() {
    for password in [
        "123456",
        "1234567",
        "12345678",
        "  ab  ",
        "  long password  ",
        "correct horse battery staple",
        &"密".repeat(6),
        &"🔑".repeat(6),
        &"x".repeat(128),
        &"🔑".repeat(128),
    ] {
        assert!(validate_password(password).is_ok());
    }
    for password in [
        "",
        "short",
        &"🔑".repeat(5),
        "      ",
        &"\u{2003}".repeat(6),
        "invalid\nlong password",
        "invalid\u{007f}long password",
        "abc\0def",
        &"x".repeat(129),
        &"🔑".repeat(129),
    ] {
        let error = validate_password(password).unwrap_err();
        assert_eq!(error.code(), Some("password_policy"));
        assert!(error.to_string().contains("6–128"));
    }
}

#[tokio::test]
async fn setup_login_change_cli_reset_and_refresh_revocation() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    let original = seed(&store, &key).await;
    let error = store
        .update_password(&config, &original, update("short", 0), "192.0.2.1")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("password_policy"));
    assert!(
        store
            .resolve_session_by_access_token("email-access")
            .await
            .unwrap()
            .is_some()
    );
    {
        let conn = store.conn.lock().await;
        let password = status(&conn, &original.email).unwrap();
        assert!(!password.has_password);
        assert_eq!(password.version, 0);
    }
    let setup = store
        .update_password(&config, &original, update("first6", 0), "192.0.2.1")
        .await
        .unwrap();
    assert!(setup.password.as_ref().unwrap().has_password);
    assert!(!setup.password.as_ref().unwrap().proof_required);
    assert_eq!(setup.password.as_ref().unwrap().version, 1);
    assert!(
        store
            .resolve_session_by_access_token("email-access")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .refresh_session(
                &config,
                RefreshSessionRequest {
                    refresh_token: "email-refresh".into()
                }
            )
            .await
            .is_err()
    );
    let password_login = store
        .password_login(
            &config,
            request(&key, "buyer@example.test", "first6"),
            metadata(),
        )
        .await
        .unwrap();
    assert_eq!(password_login.password.as_ref().unwrap().version, 1);
    assert!(password_login.password.as_ref().unwrap().proof_required);
    let session = store
        .resolve_session_by_access_token(&password_login.access_token)
        .await
        .unwrap()
        .unwrap();
    let error = store
        .update_password(&config, &session, update("next06", 0), "192.0.2.1")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("password_changed"));
    let error = store
        .update_password(&config, &session, update("next06", 1), "192.0.2.1")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("password_proof_required"));
    assert_eq!(attempts(&*store.conn.lock().await), 0);
    let changed = store
        .update_password(
            &config,
            &session,
            PasswordUpdateRequest {
                current_password: Some(Zeroizing::new("first6".into())),
                ..update("next06", 1)
            },
            "192.0.2.1",
        )
        .await
        .unwrap();
    assert!(changed.password.as_ref().unwrap().proof_required);
    assert_eq!(changed.password.as_ref().unwrap().version, 2);
    assert_eq!(attempts(&*store.conn.lock().await), 0);
    for token in [&setup.access_token, &password_login.access_token] {
        assert!(
            store
                .resolve_session_by_access_token(token)
                .await
                .unwrap()
                .is_none()
        );
    }
    assert!(
        store
            .resolve_session_by_access_token(&changed.access_token)
            .await
            .unwrap()
            .is_some()
    );
    assert_password_notices(&*store.conn.lock().await, &["web", "web"]);
    let rotated = store
        .refresh_session(
            &config,
            RefreshSessionRequest {
                refresh_token: changed.refresh_token.clone(),
            },
        )
        .await
        .unwrap();
    {
        let conn = store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let status = replace_tx(
            &tx,
            "buyer@example.test",
            "not-used-in-this-test",
            2,
            "local_cli",
            "uid:0",
            "cli-reset",
            Utc::now(),
        )
        .unwrap();
        assert_eq!(status.version, 3);
        tx.commit().unwrap();
    }
    for refresh in [changed.refresh_token, rotated.refresh_token] {
        assert!(
            store
                .refresh_session(
                    &config,
                    RefreshSessionRequest {
                        refresh_token: refresh
                    }
                )
                .await
                .is_err()
        );
    }
    assert!(
        store
            .resolve_session_by_access_token(&rotated.access_token)
            .await
            .unwrap()
            .is_none()
    );
    let conn = store.conn.lock().await;
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM auth_password_events", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_password_notices(&conn, &["web", "web", "local_cli"]);
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM user_api_tokens", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn refresh_preserves_real_email_proof_and_does_not_renew_it() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    let session = seed(&store, &key).await;
    let event = {
        let conn = store.conn.lock().await;
        let old = (Utc::now() - Duration::minutes(11)).to_rfc3339();
        conn.execute(
            "UPDATE user_sessions SET email_authenticated_at=?1 WHERE id=?2",
            params![old, session.session_id],
        )
        .unwrap();
        session_state(&conn, &session.session_id)
            .unwrap()
            .login_event_id
    };
    let refreshed = store
        .refresh_session(
            &config,
            RefreshSessionRequest {
                refresh_token: "email-refresh".into(),
            },
        )
        .await
        .unwrap();
    let state = refreshed.password.unwrap();
    assert_eq!(state.login_event_id, event);
    assert!(state.proof_required);
    {
        let conn = store.conn.lock().await;
        let proof: String = conn
            .query_row(
                "SELECT email_authenticated_at FROM user_sessions WHERE access_token_hash=?1",
                params![hash_token(&refreshed.access_token)],
                |r| r.get(0),
            )
            .unwrap();
        assert!(DateTime::parse_from_rfc3339(&proof).unwrap() < Utc::now() - Duration::minutes(10));
    }
    let session = store
        .resolve_session_by_access_token(&refreshed.access_token)
        .await
        .unwrap()
        .unwrap();
    let error = store
        .update_password(
            &config,
            &session,
            update("long enough password", 0),
            "192.0.2.1",
        )
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("password_proof_required"));
    unchanged(&*store.conn.lock().await, &session, 0);
}

#[tokio::test]
async fn cli_cannot_create_verify_or_enable_accounts_and_stale_versions_fail() {
    let (store, _, key) = fixture();
    let session = seed(&store, &key).await;
    let conn = store.conn.lock().await;
    conn.execute(
        "UPDATE users SET status='disabled',email_verified_at=NULL WHERE id=?1",
        params![session.user_id],
    )
    .unwrap();
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    assert!(
        replace_tx(
            &tx,
            "missing@example.test",
            "hash",
            0,
            "local_cli",
            "uid:0",
            "unknown",
            Utc::now()
        )
        .is_err()
    );
    let user = replace_tx(
        &tx,
        &session.email,
        "hash",
        0,
        "local_cli",
        "uid:0",
        "first",
        Utc::now(),
    )
    .unwrap();
    assert_eq!(user.status, "disabled");
    assert!(!user.email_verified);
    assert!(
        replace_tx(
            &tx,
            &session.email,
            "another",
            0,
            "local_cli",
            "uid:0",
            "stale",
            Utc::now()
        )
        .is_err()
    );
    tx.commit().unwrap();
    assert_eq!(status(&conn, &session.email).unwrap().version, 1);
}

// Keep the real verifier and use a low-cost Argon2 credential for the loops.
pub(crate) fn seed_password(conn: &Connection, user: &str) {
    let hash = Argon2::new(
        argon2::Algorithm::Argon2id,
        argon2::Version::V0x13,
        ArgonParams::new(64, 1, 1, None).unwrap(),
    )
    .hash_password(b"first6", &SaltString::generate(&mut OsRng))
    .unwrap()
    .to_string();
    conn.execute(
        "INSERT INTO user_password_credentials VALUES(?1,?2,?3)",
        params![user, hash, Utc::now().to_rfc3339()],
    )
    .unwrap();
}

#[tokio::test]
async fn successful_logins_release_only_their_own_slots() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    let actor = seed(&store, &key).await;
    seed_password(&*store.conn.lock().await, &actor.user_id);
    let login = |password: &str| {
        store.password_login(&config, request(&key, &actor.email, password), metadata())
    };
    for _ in 0..9 {
        assert_eq!(
            login("wrong0").await.unwrap_err().code(),
            Some("password_invalid")
        );
    }
    let ids = |conn: &Connection| {
        conn.query_row(
            "SELECT group_concat(id) FROM (SELECT id FROM auth_password_attempts WHERE id NOT LIKE 'ok:%' ORDER BY id)",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let failed = ids(&*store.conn.lock().await);
    for _ in 0..30 {
        login("first6").await.unwrap();
    }
    assert_eq!(ids(&*store.conn.lock().await), failed);
    assert_eq!(
        login("wrong0").await.unwrap_err().code(),
        Some("password_invalid")
    );
    for password in ["wrong0", "first6"] {
        assert_eq!(
            login(password).await.unwrap_err().code(),
            Some("PASSWORD_RATE_LIMITED")
        );
    }
    let conn = store.conn.lock().await;
    assert_eq!(attempts(&conn), 10);
    conn.execute(
        "UPDATE auth_password_attempts SET created_at=?1 WHERE id=?2",
        params![
            (Utc::now() - Duration::minutes(15)).to_rfc3339(),
            failed.split(',').next().unwrap()
        ],
    )
    .unwrap();
    drop(conn);
    login("first6").await.unwrap();
    assert_eq!(attempts(&*store.conn.lock().await), 9);
}

#[tokio::test]
async fn concurrent_bad_logins_cannot_pass_ten_reservations() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    let actor = seed(&store, &key).await;
    seed_password(&*store.conn.lock().await, &actor.user_id);
    let results =
        futures_util::future::join_all((0..20).map(|_| {
            store.password_login(&config, request(&key, &actor.email, "wrong0"), metadata())
        }))
        .await;
    let mut verified = 0;
    let mut limited = 0;
    for result in results {
        match result.unwrap_err().code() {
            Some("password_invalid") => verified += 1,
            Some("PASSWORD_RATE_LIMITED") => limited += 1,
            Some("password_busy") => (), // The worker pool can fill after reservation.
            _ => panic!("unexpected login error"),
        }
    }
    assert!((1..=10).contains(&verified));
    assert_eq!(limited, 10);
    assert_eq!(attempts(&*store.conn.lock().await), 10);
}

#[tokio::test]
async fn retry_after_tracks_the_last_full_budget_to_reopen() {
    use axum::response::IntoResponse;
    let conn = crate::test_support::database().unwrap();
    let start = Utc::now();
    let reserve = |time| reserve_attempt(&conn, "a@example.test", "ip", "device", time);
    for _ in 0..10 {
        reserve(start).unwrap();
    }
    for (ms, expected) in [(0, 900), (120_001, 780), (899_999, 1)] {
        let error = reserve(start + Duration::milliseconds(ms)).unwrap_err();
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()["retry-after"], expected.to_string());
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], "PASSWORD_RATE_LIMITED");
        assert_eq!(body["details"], json!({"retryAfterSeconds":expected}));
    }
    reserve(start + Duration::seconds(900)).unwrap();
    // A separate device fills later than the pair. Both must have a free slot.
    for i in 0..20 {
        reserve_attempt(
            &conn,
            &format!("user-{i}"),
            "other",
            "shared",
            start + Duration::seconds(910),
        )
        .unwrap();
    }
    for _ in 1..10 {
        reserve(start + Duration::seconds(920)).unwrap();
    }
    let response = reserve_attempt(
        &conn,
        "a@example.test",
        "ip",
        "shared",
        start + Duration::seconds(930),
    )
    .unwrap_err()
    .into_response();
    assert_eq!(response.headers()["retry-after"], "880");
}

/// A known password must not keep the hashing workers busy without end, and
/// the correct entries must not eat into anybody's guesses.
#[test]
fn settled_attempts_leave_guesses_alone_but_stay_bounded() {
    let conn = crate::test_support::database().unwrap();
    let now = Utc::now();
    let settle = |email: &str, source: &str| {
        reserve_attempt(&conn, email, source, "device", now)
            .and_then(|id| release_attempt_tx(&conn, &id))
    };
    for _ in 0..200 {
        settle("a@example.test", "ip").unwrap();
    }
    assert_eq!(attempts(&conn), 0);
    let error = settle("a@example.test", "elsewhere").unwrap_err();
    assert_eq!(error.code(), Some("PASSWORD_RATE_LIMITED"));
    for _ in 0..10 {
        reserve_attempt(&conn, "b@example.test", "ip", "device", now).unwrap();
    }
    assert!(reserve_attempt(&conn, "b@example.test", "ip", "device", now).is_err());
    for _ in 0..190 {
        settle("c@example.test", "ip").unwrap();
    }
    assert!(settle("d@example.test", "ip").is_err());
    settle("d@example.test", "elsewhere").unwrap();
    let later = now + Duration::minutes(15);
    reserve_attempt(&conn, "a@example.test", "ip", "device", later).unwrap();
    assert_eq!(attempts(&conn), 1);
}

#[test]
fn limits_bind_accounts_ips_devices_and_do_not_block_other_sources() {
    let conn = crate::test_support::database().unwrap();
    let now = Utc::now();
    for _ in 0..10 {
        reserve_attempt(&conn, "a@example.test", "ip-a", "device-a", now).unwrap();
    }
    assert!(reserve_attempt(&conn, "a@example.test", "ip-a", "new-device", now).is_err());
    assert!(reserve_attempt(&conn, "a@example.test", "ip-b", "device-b", now).is_ok());
    assert!(reserve_attempt(&conn, "b@example.test", "ip-a", "device-b", now).is_ok());
}

#[tokio::test]
async fn missing_password_login_is_uniform_and_signed_requests_cannot_be_replayed() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    seed(&store, &key).await;
    for email in ["buyer@example.test", "unknown@example.test"] {
        let input = request(&key, email, "any long password");
        let mut replay = request(&key, email, "any long password");
        replay.nonce = input.nonce.clone();
        replay.timestamp_ms = input.timestamp_ms;
        replay.signature = input.signature.clone();
        let error = store
            .password_login(&config, input, metadata())
            .await
            .unwrap_err();
        assert_eq!(error.code(), Some("password_unavailable"));
        assert!(matches!(
            store.password_login(&config, replay, metadata()).await,
            Err(AppError::Unauthorized(_))
        ));
    }
    let mut tampered = request(&key, "buyer@example.test", "any long password");
    tampered.password = Zeroizing::new("another password".into());
    assert!(matches!(
        store.password_login(&config, tampered, metadata()).await,
        Err(AppError::Unauthorized(_))
    ));
    let mut stale = request(&key, "buyer@example.test", "any long password");
    stale.timestamp_ms -= SIGNED_REQUEST_MAX_SKEW_MS + 1;
    assert!(matches!(
        store.password_login(&config, stale, metadata()).await,
        Err(AppError::Unauthorized(_))
    ));
    let conn = store.conn.lock().await;
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM auth_device_nonces WHERE action='auth_password_login'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM auth_password_attempts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM users WHERE email_normalized='unknown@example.test'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[tokio::test]
async fn passwords_never_verify_or_enable_an_account_and_reject_wrong_passwords() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    let session = seed(&store, &key).await;
    let hash = hash_password(Zeroizing::new("  correct long password  ".into()))
        .await
        .unwrap();
    {
        let conn = store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        replace_tx(
            &tx,
            &session.email,
            &hash,
            0,
            "local_cli",
            "uid:0",
            "set-for-login",
            Utc::now(),
        )
        .unwrap();
        tx.commit().unwrap();
    }
    for (account_status, verified, password) in [
        ("active", true, "correct long password"), // Do not trim password spaces.
        ("disabled", true, "  correct long password  "),
        ("active", false, "  correct long password  "),
    ] {
        {
            let conn = store.conn.lock().await;
            conn.execute(
                "UPDATE users SET status=?1,email_verified_at=?2 WHERE id=?3",
                params![
                    account_status,
                    verified.then(|| Utc::now().to_rfc3339()),
                    session.user_id
                ],
            )
            .unwrap();
        }
        let error = store
            .password_login(&config, request(&key, &session.email, password), metadata())
            .await
            .unwrap_err();
        assert_eq!(error.code(), Some("password_invalid"));
    }
    {
        let conn = store.conn.lock().await;
        assert!(!status(&conn, &session.email).unwrap().email_verified);
        conn.execute(
            "UPDATE users SET email_verified_at=?1 WHERE id=?2",
            params![Utc::now().to_rfc3339(), session.user_id],
        )
        .unwrap();
    }
    let result = store
        .password_login(
            &config,
            request(&key, &session.email, "  correct long password  "),
            metadata(),
        )
        .await
        .unwrap();
    assert_eq!(result.user.id, session.user_id);
    assert!(result.password.unwrap().has_password);
}

#[tokio::test]
async fn legacy_session_versions_are_authoritative() {
    let (store, config, key) = fixture();
    let session = seed(&store, &key).await;
    {
        let conn = store.conn.lock().await;
        conn.execute(
            "UPDATE user_sessions SET auth_method='legacy',email_authenticated_at=NULL WHERE id=?1",
            params![session.session_id],
        )
        .unwrap();
    }
    assert!(
        session_state(&*store.conn.lock().await, &session.session_id)
            .unwrap()
            .proof_required
    );
    let error = store
        .update_password(&config, &session, update("valid6", 0), "192.0.2.1")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("password_proof_required"));
    unchanged(&*store.conn.lock().await, &session, 0);
    {
        let conn = store.conn.lock().await;
        conn.execute(
            "UPDATE users SET auth_version=1 WHERE id=?1",
            params![session.user_id],
        )
        .unwrap();
    }
    assert!(
        store
            .resolve_session_by_access_token("email-access")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .refresh_session(
                &config,
                RefreshSessionRequest {
                    refresh_token: "email-refresh".into()
                }
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn credential_audit_failure_rolls_back_hash_version_revocation_and_outbox() {
    let (store, _, key) = fixture();
    let session = seed(&store, &key).await;
    {
        let conn = store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        replace_tx(
            &tx,
            &session.email,
            "hash-one",
            0,
            "web",
            "test",
            "collision",
            Utc::now(),
        )
        .unwrap();
        tx.commit().unwrap();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        assert!(
            replace_tx(
                &tx,
                &session.email,
                "hash-two",
                1,
                "web",
                "test",
                "collision",
                Utc::now()
            )
            .is_err()
        );
        // No commit on a failed credential mutation.
    }
    let conn = store.conn.lock().await;
    assert_eq!(status(&conn, &session.email).unwrap().version, 1);
    assert_eq!(
        conn.query_row(
            "SELECT password_hash FROM user_password_credentials WHERE user_id=?1",
            params![session.user_id],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "hash-one"
    );
    assert_password_notices(&conn, &["web"]);
}

#[tokio::test]
async fn password_and_notice_commit_or_roll_back_together() {
    let (store, _, key) = fixture();
    let session = seed(&store, &key).await;
    let conn = store.conn.lock().await;
    for fail in [false, true] {
        if fail {
            conn.execute_batch(
                "CREATE TEMP TRIGGER fail_notice BEFORE INSERT ON market_notification_outbox
                BEGIN SELECT RAISE(ABORT, 'queue unavailable'); END;",
            )
            .unwrap();
        }
        {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            let result = replace_tx(
                &tx,
                &session.email,
                "hash",
                0,
                "web",
                &session.session_id,
                "change",
                Utc::now(),
            );
            assert_eq!(result.is_err(), fail);
            if !fail {
                assert_password_notices(&tx, &["web"]);
            }
            // Drop without committing, including after successful enqueue.
        }
        let user = status(&conn, &session.email).unwrap();
        assert_eq!(user.version, 0);
        assert!(!user.has_password);
        assert_password_notices(&conn, &[]);
        assert!(
            get_session_by_access_hash(&conn, &session.access_token_hash)
                .unwrap()
                .is_some()
        );
    }
}

#[tokio::test]
async fn password_notice_records_one_provider_attempt() {
    let (mut store, config, key) = fixture();
    let session = seed(&store, &key).await;
    let (platform, server) = crate::notifications::tests::rejecting_resend().await;
    store.platform_email = platform;
    {
        let conn = store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        replace_tx(
            &tx,
            &session.email,
            "hash",
            0,
            "local_cli",
            "uid:0",
            "notice",
            Utc::now(),
        )
        .unwrap();
        legacy_notice_tx(&tx, "notice");
        tx.commit().unwrap();
    }
    deliver_one_notice(
        &store,
        &reqwest::Client::new(),
        "re_test",
        "sender@example.test",
        &NotificationTemplateContext::from_config(&config),
        &config.data_dir,
    )
    .await
    .unwrap();
    server.abort();
    let health = store.platform_email.snapshot();
    assert_eq!(health.consecutive_failures, 1);
    assert_eq!(
        health.reason,
        Some(crate::email_health::Reason::Credentials)
    );
}

#[tokio::test]
async fn security_notices_are_frozen_leased_bounded_bilingual_and_logged_once() {
    let (store, config, key) = fixture();
    let session = seed(&store, &key).await;
    let now = Utc::now();
    let conn = store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    replace_tx(
        &tx,
        &session.email,
        "hash",
        0,
        "local_cli",
        "uid:0",
        "notice-one",
        now,
    )
    .unwrap();
    legacy_notice_tx(&tx, "notice-one");
    let password = "  <new-password> & \"secret\"  ";
    queue_password_notice_tx(
        &tx,
        &config.data_dir,
        &session.email,
        "notice-one",
        password,
    )
    .unwrap();
    let sealed: String = tx
        .query_row(
            "SELECT envelope_json FROM auth_password_notifications WHERE event_id='notice-one'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(sealed.starts_with(SEALED_PREFIX));
    assert!(!sealed.contains(password));
    tx.commit().unwrap();
    let template = NotificationTemplateContext::from_config(&config);
    let first = claim_notice(
        &conn,
        "sender@example.test",
        &template,
        &config.data_dir,
        now,
    )
    .unwrap()
    .unwrap();
    assert!(
        first
            .envelope
            .text
            .contains("The site owner did this on the server. All devices were signed out.")
    );
    assert!(first.envelope.html.contains("<html"));
    // A password sealed before the change is never emailed.
    assert!(!first.envelope.text.contains("new-password"));
    assert!(!first.envelope.html.contains("new-password"));
    assert!(!first.envelope.html.contains("<new-password>"));
    // No password, however it was set, waits before confirming payments.
    assert!(
        !first
            .envelope
            .text
            .contains("cannot confirm immediate wallet payments")
    );
    assert_eq!(
        first.envelope.subject.as_deref(),
        Some("TokenSwitch: 登录密码已修改 / Login password changed")
    );
    assert!(
        first
            .envelope
            .html
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    );
    assert!(
        claim_notice(
            &conn,
            "sender@example.test",
            &template,
            &config.data_dir,
            now
        )
        .unwrap()
        .is_none()
    );
    let second = claim_notice(
        &conn,
        "changed@example.test",
        &template,
        &config.data_dir,
        now + Duration::minutes(3),
    )
    .unwrap()
    .unwrap();
    assert_eq!(first.id, second.id);
    assert_eq!(second.envelope.from, "sender@example.test");
    assert_eq!(first.envelope.html, second.envelope.html);
    assert_eq!(first.envelope.subject, second.envelope.subject);
    // An expired worker cannot overwrite the newer delivery lease.
    finish_notice(
        &conn,
        &first,
        Ok("late-old-message".into()),
        now + Duration::minutes(3),
    )
    .unwrap();
    assert_eq!(
        conn.query_row("SELECT status FROM auth_password_notifications", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "sending"
    );
    finish_notice(
        &conn,
        &second,
        Err(crate::notifications::DeliveryFailure {
            retryable: true,
            platform_rejected: false,
            retry_at: None,
            message: "sensitive transport diagnostics".into(),
            failure_code: None,
            failure_hint: None,
            failure_details: None,
        }),
        now + Duration::minutes(3),
    )
    .unwrap();
    assert!(
        claim_notice(
            &conn,
            "changed@example.test",
            &template,
            &config.data_dir,
            now + Duration::minutes(4)
        )
        .unwrap()
        .is_none()
    );
    let retry = claim_notice(
        &conn,
        "changed@example.test",
        &template,
        &config.data_dir,
        now + Duration::hours(2),
    )
    .unwrap()
    .unwrap();
    finish_notice(
        &conn,
        &retry,
        Ok("one-message".into()),
        now + Duration::hours(2),
    )
    .unwrap();
    finish_notice(
        &conn,
        &retry,
        Ok("one-message".into()),
        now + Duration::hours(2),
    )
    .unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM email_send_logs WHERE email_type='password_changed'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert!(
        conn.query_row(
            "SELECT envelope_json FROM auth_password_notifications WHERE event_id='notice-one'",
            [],
            |r| r.get::<_, Option<String>>(0),
        )
        .unwrap()
        .is_none(),
        "successful delivery clears its secret payload"
    );
    assert!(
        claim_notice(
            &conn,
            "sender@example.test",
            &template,
            &config.data_dir,
            now + Duration::hours(3),
        )
        .unwrap()
        .is_none()
    );
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    replace_tx(
        &tx,
        &session.email,
        "hash-two",
        1,
        "web",
        "session",
        "notice-old",
        now - Duration::hours(13),
    )
    .unwrap();
    legacy_notice_tx(&tx, "notice-old");
    tx.commit().unwrap();
    assert!(
        claim_notice(
            &conn,
            "changed@example.test",
            &template,
            &config.data_dir,
            now
        )
        .unwrap()
        .is_none()
    );
    assert_eq!(
        conn.query_row(
            "SELECT status FROM auth_password_notifications WHERE event_id='notice-old'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "failed"
    );
}

#[test]
fn password_notice_cipher_binds_event_and_recipient_and_reloads_the_same_key() {
    let (_store, config, _) = fixture();
    let cipher = NoticeCipher::load(&config.data_dir, true).unwrap();
    let sealed = cipher
        .seal("password with spaces ", "event", "a@example.test")
        .unwrap();
    let reloaded = NoticeCipher::load(&config.data_dir, false).unwrap();
    assert_eq!(
        reloaded
            .open(&sealed, "event", "a@example.test")
            .unwrap()
            .as_str(),
        "password with spaces "
    );
    assert!(
        reloaded
            .open(&sealed, "other-event", "a@example.test")
            .is_err()
    );
    assert!(reloaded.open(&sealed, "event", "b@example.test").is_err());
    assert!(
        reloaded
            .open("password-notice:v1:bad:bad", "event", "a@example.test")
            .is_err()
    );
    assert_ne!(
        sealed,
        cipher
            .seal("password with spaces ", "event", "a@example.test")
            .unwrap()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(config.data_dir.join("password-notice-key"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[tokio::test]
async fn password_notice_secrets_are_cleared_on_supersession_permanent_failure_and_expiry() {
    let (store, config, key) = fixture();
    let session = seed(&store, &key).await;
    let conn = store.conn.lock().await;
    let now = Utc::now();
    let template = NotificationTemplateContext::from_config(&config);
    for (version, event, at) in [
        (0, "first", now),
        (1, "second", now),
        (2, "expired", now - Duration::hours(13)),
    ] {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        replace_tx(
            &tx,
            &session.email,
            "hash",
            version,
            "web",
            "session",
            event,
            at,
        )
        .unwrap();
        legacy_notice_tx(&tx, event);
        queue_password_notice_tx(&tx, &config.data_dir, &session.email, event, "secret<&>")
            .unwrap();
        tx.commit().unwrap();
        if event == "second" {
            let old: (String, Option<String>) = conn.query_row(
                "SELECT status,envelope_json FROM auth_password_notifications WHERE event_id='first'", [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ).unwrap();
            assert_eq!(old, ("failed".into(), None));
            let notice = claim_notice(
                &conn,
                "sender@example.test",
                &template,
                &config.data_dir,
                now,
            )
            .unwrap()
            .unwrap();
            assert_eq!(notice.id, "second");
            finish_notice(
                &conn,
                &notice,
                Err(crate::notifications::DeliveryFailure {
                    retryable: false,
                    platform_rejected: false,
                    retry_at: None,
                    message: "provider echoed secret<&>".into(),
                    failure_code: None,
                    failure_hint: None,
                    failure_details: None,
                }),
                now,
            )
            .unwrap();
            let failure: (Option<String>, String) = conn.query_row(
                "SELECT envelope_json,last_error FROM auth_password_notifications WHERE event_id='second'", [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ).unwrap();
            assert!(failure.0.is_none());
            assert!(!failure.1.contains("secret"));
        }
    }
    // This cleanup does not require any mail provider configuration.
    expire_notices(&conn, now).unwrap();
    assert_eq!(conn.query_row(
        "SELECT COUNT(*) FROM auth_password_notifications WHERE status='failed' AND envelope_json IS NULL", [], |r| r.get::<_, i64>(0),
    ).unwrap(), 3);
}

#[tokio::test]
async fn encrypted_password_notices_never_regenerate_a_missing_key_or_retain_corrupt_payloads() {
    let (store, config, key) = fixture();
    let session = seed(&store, &key).await;
    let conn = store.conn.lock().await;
    let now = Utc::now();
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    replace_tx(
        &tx,
        &session.email,
        "hash",
        0,
        "web",
        "session",
        "bound-notice",
        now,
    )
    .unwrap();
    legacy_notice_tx(&tx, "bound-notice");
    queue_password_notice_tx(
        &tx,
        &config.data_dir,
        &session.email,
        "bound-notice",
        "secret6",
    )
    .unwrap();
    tx.commit().unwrap();
    let template = NotificationTemplateContext::from_config(&config);
    let key_path = config.data_dir.join("password-notice-key");
    let backup_path = config.data_dir.join("saved-notice-key");
    std::fs::rename(&key_path, &backup_path).unwrap();
    assert!(
        claim_notice(
            &conn,
            "sender@example.test",
            &template,
            &config.data_dir,
            now
        )
        .is_err()
    );
    assert!(
        !key_path.exists(),
        "existing ciphertext must never acquire a newly generated key"
    );
    std::fs::rename(&backup_path, &key_path).unwrap();
    conn.execute(
        "UPDATE auth_password_notifications SET envelope_json=envelope_json || '!'",
        [],
    )
    .unwrap();
    assert!(
        claim_notice(
            &conn,
            "sender@example.test",
            &template,
            &config.data_dir,
            now
        )
        .unwrap()
        .is_none()
    );
    let failed: (String, Option<String>, String) = conn
        .query_row(
            "SELECT status,envelope_json,last_error FROM auth_password_notifications",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        failed,
        ("failed".into(), None, "invalid frozen notice".into())
    );
}

#[tokio::test]
async fn password_change_rejects_missing_or_expired_sessions_and_never_queues_the_password() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    let mut session = seed(&store, &key).await;
    let actual_hash = session.access_token_hash.clone();
    session.access_token_hash = "not-a-real-session".into();
    let input = || update("valid6", 0);
    assert!(
        store
            .update_password(&config, &session, input(), "192.0.2.1")
            .await
            .is_err()
    );
    session.access_token_hash = actual_hash;
    {
        let conn = store.conn.lock().await;
        conn.execute(
            "UPDATE user_sessions SET refresh_expires_at=?1 WHERE id=?2",
            params![
                (Utc::now() - Duration::seconds(1)).to_rfc3339(),
                session.session_id
            ],
        )
        .unwrap();
    }
    assert!(
        store
            .update_password(&config, &session, input(), "192.0.2.1")
            .await
            .is_err()
    );
    {
        let conn = store.conn.lock().await;
        conn.execute(
            "UPDATE user_sessions SET refresh_expires_at=?1 WHERE id=?2",
            params![
                (Utc::now() + Duration::days(1)).to_rfc3339(),
                session.session_id
            ],
        )
        .unwrap();
    }
    // The notice no longer carries the password, so no sealing key is needed:
    // even an unusable key target cannot block or leak the change.
    std::fs::create_dir(config.data_dir.join("password-notice-key")).unwrap();
    store
        .update_password(&config, &session, input(), "192.0.2.1")
        .await
        .unwrap();
    let conn = store.conn.lock().await;
    assert_eq!(status(&conn, &session.email).unwrap().version, 1);
    assert!(status(&conn, &session.email).unwrap().has_password);
    assert_password_notices(&conn, &["web"]);
}

#[test]
fn password_update_contract_accepts_optional_proof_and_defaults_to_requiring_it() {
    assert!(
        serde_json::from_value::<PasswordUpdateRequest>(serde_json::json!({
            "newPassword":"valid6", "expectedVersion":0,
        }))
        .is_ok()
    );
    assert!(
        serde_json::from_value::<PasswordUpdateRequest>(serde_json::json!({
            "newPassword":"valid6", "expectedVersion":0, "currentPassword":"old password",
        }))
        .is_ok()
    );
    assert!(serde_json::from_value::<PasswordUpdateRequest>(json!({
        "newPassword":"valid6", "expectedVersion":0, "emailCode":"123456", "authDeviceId":"browser",
    })).is_ok());
    for extra in [
        json!({"email":"other@example.test"}),
        json!({"currentPassword":null}),
    ] {
        let mut body = json!({"newPassword":"valid6", "expectedVersion":0});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(serde_json::from_value::<PasswordUpdateRequest>(body).is_err());
    }
    let legacy: PasswordState =
        serde_json::from_value(json!({"hasPassword":false,"version":0})).unwrap();
    assert!(legacy.proof_required);
}

#[test]
fn distributed_attempts_and_persistent_storage_have_bounded_budgets() {
    let conn = crate::test_support::database().unwrap();
    let now = Utc::now();
    for i in 0..100 {
        reserve_attempt(
            &conn,
            "target@example.test",
            &format!("ip-{i}"),
            &format!("device-{i}"),
            now,
        )
        .unwrap();
    }
    assert!(reserve_attempt(&conn, "target@example.test", "new-ip", "new-device", now).is_err());
    conn.execute("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<1900)
        INSERT INTO auth_password_attempts SELECT 'bulk-'||x,'email-'||x,'ip-'||x,'device-'||x,?1 FROM n", params![now.to_rfc3339()]).unwrap();
    assert!(reserve_attempt(&conn, "another@example.test", "new-ip", "new-device", now).is_err());
    reserve_attempt(
        &conn,
        "target@example.test",
        "new-ip",
        "new-device",
        now + Duration::minutes(16),
    )
    .unwrap();
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM auth_password_attempts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn recent_email_login_covers_setup_and_change_but_never_ignores_supplied_proof() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    let session = seed(&store, &key).await;
    assert!(
        !store
            .session_status(Some("email-access"))
            .await
            .unwrap()
            .password
            .unwrap()
            .proof_required
    );
    let setup = store
        .update_password(&config, &session, update("first6", 0), "ip")
        .await
        .unwrap();
    let session = store
        .resolve_session_by_access_token(&setup.access_token)
        .await
        .unwrap()
        .unwrap();
    let wrong = PasswordUpdateRequest {
        current_password: Some(Zeroizing::new("wrong0".into())),
        ..update("second", 1)
    };
    let error = store
        .update_password(&config, &session, wrong, "ip")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("current_password_invalid"));
    let error = store
        .update_password(&config, &session, with_code("000000", 1), "ip")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("email_code_expired"));
    let changed = store
        .update_password(&config, &session, update("second", 1), "ip")
        .await
        .unwrap();
    let state = changed.password.unwrap();
    assert!(!state.proof_required);
    assert_eq!(state.version, 2);
    let session = store
        .resolve_session_by_access_token(&changed.access_token)
        .await
        .unwrap()
        .unwrap();
    {
        let conn = store.conn.lock().await;
        for (offset, required) in [(4, false), (60, true), (-11 * 60, true)] {
            conn.execute(
                "UPDATE user_sessions SET email_authenticated_at=?1 WHERE id=?2",
                params![
                    (Utc::now() + Duration::seconds(offset)).to_rfc3339(),
                    session.session_id
                ],
            )
            .unwrap();
            assert_eq!(
                session_state(&conn, &session.session_id)
                    .unwrap()
                    .proof_required,
                required
            );
        }
    }
    let error = store
        .update_password(&config, &session, update("third6", 2), "ip")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("password_proof_required"));
    let conn = store.conn.lock().await;
    assert_eq!(attempts(&conn), 2);
    assert_eq!(status(&conn, &session.email).unwrap().version, 2);
    assert!(
        get_session_by_access_hash(&conn, &session.access_token_hash)
            .unwrap()
            .is_some()
    );
    assert_password_notices(&conn, &["web", "web"]);
}

#[tokio::test]
async fn wrong_current_password_costs_one_attempt_and_the_eleventh_is_limited() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    let session = seed(&store, &key).await;
    let original = hash_password(Zeroizing::new("first6".into()))
        .await
        .unwrap();
    {
        let conn = store.conn.lock().await;
        conn.execute(
            "INSERT INTO user_password_credentials VALUES(?1,?2,?3)",
            params![session.user_id, original, Utc::now().to_rfc3339()],
        )
        .unwrap();
    }
    let wrong = || PasswordUpdateRequest {
        current_password: Some(Zeroizing::new("incorrect".into())),
        ..update("second", 0)
    };
    let error = store
        .update_password(&config, &session, wrong(), "ip")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("current_password_invalid"));
    assert!(matches!(
        error,
        AppError::Coded {
            status: StatusCode::FORBIDDEN,
            ..
        }
    ));
    {
        let conn = store.conn.lock().await;
        assert_eq!(attempts(&conn), 1);
        for _ in 1..10 {
            reserve_attempt(
                &conn,
                &session.email,
                "ip",
                &session.auth_source_id,
                Utc::now(),
            )
            .unwrap();
        }
    }
    let error = store
        .update_password(&config, &session, wrong(), "ip")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("PASSWORD_RATE_LIMITED"));
    let conn = store.conn.lock().await;
    assert_eq!(attempts(&conn), 10);
    assert_eq!(status(&conn, &session.email).unwrap().version, 0);
    assert!(
        get_session_by_access_hash(&conn, &session.access_token_hash)
            .unwrap()
            .is_some()
    );
    let same: bool = conn
        .query_row(
            "SELECT password_hash=?2 FROM user_password_credentials WHERE user_id=?1",
            params![session.user_id, original],
            |r| r.get(0),
        )
        .unwrap();
    assert!(same);
    assert_password_notices(&conn, &[]);
}

fn with_code(code: &str, version: i64) -> PasswordUpdateRequest {
    PasswordUpdateRequest {
        email_code: Some(Zeroizing::new(code.into())),
        auth_device_id: Some("browser".into()),
        ..update("second", version)
    }
}

#[tokio::test]
async fn password_code_is_bound_to_email_and_browser_and_expires() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    let session = seed(&store, &key).await;
    let now = Utc::now();
    browser_code(
        &store,
        &config,
        "other@example.test",
        "browser",
        "123456",
        now,
    )
    .await;
    browser_code(&store, &config, &session.email, "other", "234567", now).await;
    browser_code(
        &store,
        &config,
        &session.email,
        "browser",
        "345678",
        now - Duration::seconds(config.auth_code_ttl_secs + 1),
    )
    .await;
    for (code, device) in [
        ("123456", "browser"),
        ("234567", "browser"),
        ("123456", "other"),
        ("345678", "browser"),
    ] {
        let mut input = with_code(code, 0);
        input.auth_device_id = Some(device.into());
        let error = store
            .update_password(&config, &session, input, "ip")
            .await
            .unwrap_err();
        assert_eq!(error.code(), Some("email_code_expired"));
    }
    {
        let conn = store.conn.lock().await;
        unchanged(&conn, &session, 4);
        conn.execute(
            "INSERT INTO auth_devices(id,public_key,kind,platform,app_version,status,created_at,last_seen_at)
             SELECT 'other',public_key||'-other',kind,platform,app_version,status,created_at,last_seen_at
             FROM auth_devices WHERE id='browser'",
            [],
        )
        .unwrap();
    }
    // A browser whose identity was replaced keeps its session, so the code it
    // asked for with the new identity must still work.
    let mut input = with_code("234567", 0);
    input.auth_device_id = Some("other".into());
    let changed = store
        .update_password(&config, &session, input, "ip")
        .await
        .unwrap();
    assert_eq!(changed.password.unwrap().version, 1);
}

#[tokio::test]
async fn code_consumption_rolls_back_with_conflict_or_notice_then_succeeds_only_once() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (store, config, key) = fixture();
    let session = seed(&store, &key).await;
    let old = (Utc::now() - Duration::minutes(11)).to_rfc3339();
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE user_sessions SET email_authenticated_at=?1 WHERE id=?2",
            params![old, session.session_id],
        )
        .unwrap();
    browser_code(
        &store,
        &config,
        &session.email,
        "browser",
        "123456",
        Utc::now(),
    )
    .await;
    for (attempt, trigger, expected) in [
        (
            1,
            "AFTER UPDATE OF consumed_at ON email_login_challenges BEGIN UPDATE users SET auth_version=auth_version+1; END",
            Some("password_changed"),
        ),
        (
            2,
            "BEFORE INSERT ON market_notification_outbox BEGIN SELECT RAISE(ABORT, 'queue unavailable'); END",
            None,
        ),
    ] {
        store
            .conn
            .lock()
            .await
            .execute_batch(&format!("CREATE TEMP TRIGGER fail_change {trigger};"))
            .unwrap();
        let error = store
            .update_password(&config, &session, with_code("123456", 0), "ip")
            .await
            .unwrap_err();
        assert_eq!(error.code(), expected);
        let conn = store.conn.lock().await;
        conn.execute_batch("DROP TRIGGER fail_change").unwrap();
        unchanged(&conn, &session, attempt);
        assert!(
            conn.query_row(
                "SELECT consumed_at IS NULL FROM email_login_challenges",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
    }
    let result = store
        .update_password(&config, &session, with_code("123456", 0), "ip")
        .await
        .unwrap();
    assert!(result.password.as_ref().unwrap().proof_required);
    let replacement = store
        .resolve_session_by_access_token(&result.access_token)
        .await
        .unwrap()
        .unwrap();
    let error = store
        .update_password(&config, &replacement, with_code("123456", 1), "ip")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("email_code_expired"));
    let conn = store.conn.lock().await;
    assert!(
        get_session_by_access_hash(&conn, &session.access_token_hash)
            .unwrap()
            .is_none()
    );
    assert_eq!(status(&conn, &replacement.email).unwrap().version, 1);
    let proof: String = conn
        .query_row(
            "SELECT email_authenticated_at FROM user_sessions WHERE id=?1",
            params![replacement.session_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(proof, old);
    assert_password_notices(&conn, &["web"]);
}
