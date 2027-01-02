use super::*;

const SAFARI: &[u8] = b"Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

/// A finished interactive login, without the notice work that follows it.
fn login(conn: &Connection, device: &str, method: &str, at: DateTime<Utc>) -> String {
    let user = upsert_user_by_email(conn, "owner@example.test", at).unwrap();
    let hash = hash_token(&generate_secret(48));
    let session = AuthSession {
        session_id: Uuid::new_v4().to_string(),
        user_id: user.id,
        email: user.email,
        auth_source_kind: AUTH_SOURCE_AUTH_DEVICE.into(),
        auth_source_id: device.into(),
        access_token_hash: hash.clone(),
        refresh_token_hash: hash_token(&generate_secret(64)),
        access_expires_at: at + Duration::hours(1),
        refresh_expires_at: at + Duration::days(30),
        created_at: at,
        last_used_at: at,
        financial_proof_id: None,
    };
    persist_session(conn, &session).unwrap();
    conn.execute(
        "UPDATE user_sessions SET auth_method=?2,authenticated_at=?3 WHERE id=?1",
        params![session.session_id, method, at.to_rfc3339()],
    )
    .unwrap();
    hash
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn a_user_agent_becomes_one_of_a_few_fixed_names() {
    for (ua, name) in [
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36",
            "Chrome · Windows",
        ),
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36 Edg/139.0.0.0",
            "Edge · Windows",
        ),
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15",
            "Safari · macOS",
        ),
        (
            "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
            "Firefox · Linux",
        ),
        (
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/139.0 Mobile/15E148 Safari/604.1",
            "Chrome · iPhone",
        ),
        (
            "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Mobile Safari/537.36",
            "Chrome · Android",
        ),
    ] {
        assert_eq!(label(ua.as_bytes()).as_deref(), Some(name));
    }
    assert_eq!(label(SAFARI).as_deref(), Some("Safari · iPhone"));
    for unknown in [
        &b""[..],
        b"curl/8.5.0",
        b"<script>alert(1)</script>",
        b"\xff\xfe\x00",
        b"Chrome/139",
    ] {
        assert_eq!(label(unknown), None);
    }
    // Only the first 512 bytes are read.
    let mut long = vec![b'x'; 512];
    long.extend_from_slice(SAFARI);
    assert_eq!(label(&long), None);
}

#[tokio::test]
async fn at_most_five_notices_a_day_leave_the_site() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let conn = store.conn.lock().await;
    let now = Utc::now();
    let sign_in = |device: &str, method: &str, at| {
        let hash = login(&conn, device, method, at);
        record(&conn, &hash, SAFARI, None).unwrap();
    };
    sign_in("first", "password", now - Duration::days(3));
    // An older burst does not use up today's allowance.
    for i in 0..3 {
        let at = now - Duration::hours(25);
        sign_in(&format!("old-{i}"), "password", at);
    }
    for i in 0..3 {
        sign_in(&format!("code-{i}"), "email", now);
    }
    for i in 0..8 {
        sign_in(&format!("new-{i}"), "password", now);
    }
    let sent =
        "SELECT count(*) FROM market_notification_outbox WHERE event_kind='login_new_device'";
    let external = format!("{sent} AND json_extract(payload_json,'$.external')=1");
    assert_eq!(count(&conn, sent), 14);
    assert_eq!(count(&conn, &external), 8);
    assert_eq!(
        count(
            &conn,
            &format!("{external} AND created_at>='{}'", now.to_rfc3339())
        ),
        5
    );
}

#[tokio::test]
async fn the_oldest_devices_without_a_login_are_forgotten_after_fifty() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let conn = store.conn.lock().await;
    let now = Utc::now();
    for i in 0..52 {
        let hash = login(
            &conn,
            &format!("device-{i:02}"),
            "email",
            now - Duration::minutes(60 - i),
        );
        record(&conn, &hash, SAFARI, Some("DE")).unwrap();
    }
    let rows = "SELECT count(*) FROM user_login_devices";
    // All are still signed in, so nothing is dropped.
    assert_eq!(count(&conn, rows), 52);
    conn.execute_batch(
        "UPDATE user_sessions SET revoked_at='2026-01-01'
         WHERE auth_source_id BETWEEN 'device-01' AND 'device-05'",
    )
    .unwrap();
    let hash = login(&conn, "device-99", "email", now);
    record(&conn, &hash, SAFARI, None).unwrap();
    assert_eq!(count(&conn, rows), 50);
    assert_eq!(
        count(
            &conn,
            &format!("{rows} WHERE source_id IN ('device-01','device-02','device-03')")
        ),
        0
    );
    assert_eq!(
        count(
            &conn,
            &format!("{rows} WHERE source_id IN ('device-00','device-04','device-05','device-99')")
        ),
        4
    );
}

#[test]
fn a_notice_names_the_device_and_method_and_says_what_to_do() {
    let p = json!({"label":"Safari · iPhone","country":"DE","method":"password"});
    let bell = copy(&p, false);
    assert_eq!(
        bell.zh,
        "Safari · iPhone（DE）用密码登录了你的账号。如果不是你，请退出这台设备并修改登录密码。"
    );
    assert!(bell.en.starts_with(
        "Safari · iPhone (DE) signed in to your account with your password. If this wasn't you,"
    ));
    assert!(
        copy(&p, true)
            .zh
            .starts_with("Safari · iPhone 用密码登录了")
    );
    let unknown = copy(&json!({"label":null,"method":"email"}), false);
    assert!(unknown.zh.starts_with("一台未知设备用邮箱验证码登录"));
    assert!(unknown.en.starts_with("An unknown device signed in"));
}
