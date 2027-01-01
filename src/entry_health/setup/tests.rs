use super::*;
use crate::db::params;
use crate::email_health::Reason;
use crate::metrics::MetricsRegistry;
use crate::store::tests::test_config;
use crate::test_support::TestDirectory;
use axum::http::StatusCode;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::time::timeout;

#[tokio::test]
async fn ssh_reads_one_bounded_line_without_sending_data() {
    for (bytes, expected) in [
        (b"SSH-2.0-test\r\n".to_vec(), Ssh::Passed),
        (b"HTTP/1.1 200 OK\r\nSSH-2.0-fake\n".to_vec(), Ssh::NotSsh),
        (vec![], Ssh::Closed),
        (
            [b"SSH-2.0-".as_slice(), &[b'x'; 248], b"\n"].concat(),
            Ssh::NotSsh,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket.write_all(&bytes).await.unwrap();
            socket.shutdown().await.unwrap();
            let mut received = vec![];
            // Dropping a connection with unread bytes may reset it.
            let _ = socket.read_to_end(&mut received).await;
            assert!(received.is_empty());
        };
        let (actual, _) = tokio::join!(
            ssh_banner("127.0.0.1", port, Duration::from_secs(1)),
            server
        );
        assert_eq!(actual, expected);
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    assert_eq!(
        ssh_banner("127.0.0.1", port, Duration::from_millis(100)).await,
        Ssh::Timeout
    );
    drop(listener);
    assert_eq!(
        ssh_banner("127.0.0.1", port, Duration::from_secs(1)).await,
        Ssh::Unreachable
    );
}

fn config(dir: &TestDirectory) -> Config {
    let mut config = test_config("setup");
    config.data_dir = dir.path().to_owned();
    config.database.path = dir.path().join("main.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.use_localhost = false;
    config.tunnel_domain = "router.example:8443".into();
    config.ssh_public_addr = "203.0.113.5:2223".into();
    config.router_owner_email = Some("owner@example.test".into());
    config.resend_api_key = Some("re_private".into());
    config.resend_from = Some("private@example.test".into());
    config
}

#[tokio::test]
async fn real_tunnel_supersedes_failure_without_opening_a_socket() {
    let dir = TestDirectory::new().unwrap();
    let mut cfg = config(&dir);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    cfg.ssh_public_addr = listener.local_addr().unwrap().to_string();
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let health = EntryHealth::new(&cfg).unwrap();
    health.setup.results.lock().unwrap().ssh = Ssh::Unreachable;
    store.note_live_tunnel();
    let now = store.last_tunnel_at.load(Ordering::Relaxed);
    assert!(store.recent_tunnel(now + 86_399));
    assert!(!store.recent_tunnel(now + 86_400));
    health.setup.check_ssh(&store).await;
    assert!(
        timeout(Duration::from_millis(30), listener.accept())
            .await
            .is_err()
    );
    assert_eq!(health.checklist(&store, true, false)["ssh"], "passed");
}

#[test]
fn a_slow_check_and_clicks_within_ten_seconds_share_one_request() {
    let mut results = Results::default();
    let start = Instant::now();
    assert!(results.request(start));
    assert!(!results.request(start));
    assert!(!results.request(start + Duration::from_secs(12)));
    results.checking = false;
    assert!(!results.request(start + Duration::from_secs(9)));
    assert!(results.request(start + Duration::from_secs(10)));
}

#[tokio::test]
async fn newest_login_or_test_counts_and_unrelated_notifications_do_not() {
    let dir = TestDirectory::new().unwrap();
    let mut cfg = config(&dir);
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let checks = Checks::new(&cfg);
    let mut results = Results {
        loaded: true,
        ..Default::default()
    };
    let c = store.conn.lock().await;
    assert_eq!(history(&c).unwrap(), (0, None));
    assert_eq!(checks.mail(&store, &results), "not_sent");
    c.execute_batch(r#"
        INSERT INTO email_send_logs(id,email_type,to_email,status,created_at)
            VALUES('1','login_code','redacted','sent','2020-07-01');
        INSERT INTO admin_audit_log(id,action,payload_json,created_at)
            VALUES('a','user_notifications.channel.test','{"channel":"email","ok":false}','2020-07-02'),
                  ('b','user_notifications.channel.test','{"channel":"bark","ok":true}','2020-07-03');
    "#).unwrap();
    results.history = history(&c).unwrap().1;
    assert_eq!(checks.mail(&store, &results), "rejected");
    c.execute_batch(
        "INSERT INTO email_send_logs(id,email_type,to_email,status,created_at)
        VALUES('2','login_code','redacted','sent','2020-07-04')",
    )
    .unwrap();
    results.history = history(&c).unwrap().1;
    assert_eq!(checks.mail(&store, &results), "passed");
    drop(c);
    store
        .record_failed_login_email(Mail::Failed(Reason::Quota))
        .await;
    results.history = store.read(history).await.unwrap().1;
    assert_eq!(checks.mail(&store, &results), "quota");
    store
        .platform_email
        .record_setup(Mail::Failed(Reason::Domain));
    store.platform_email.record(Mail::Accepted);
    assert_eq!(checks.mail(&store, &results), "domain");
    store.platform_email.record_login(&Ok(()));
    assert_eq!(checks.mail(&store, &results), "passed");
    cfg.resend_api_key = None;
    assert_eq!(Checks::new(&cfg).mail(&store, &results), "unconfigured");
}

fn session(c: &Connection, user: &str) -> HeaderMap {
    let login = crate::market_finance_auth::test_session(c, user);
    c.execute(
        "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
        params![crate::store::hash_token(user), login.session_id],
    )
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {user}").parse().unwrap(),
    );
    headers
}

async fn request(state: &ServerState, method: Method, headers: HeaderMap) -> (StatusCode, Value) {
    let response = handle(State(state.clone()), method, headers)
        .await
        .into_response();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn only_owner_one_read_no_secrets_no_live_probe_and_localhost_disabled() {
    let dir = TestDirectory::new().unwrap();
    let cfg = config(&dir);
    let mut state = crate::proxy::tests::proxy_test_state(&cfg, Arc::default());
    let entries = EntryHealth::new(&cfg).unwrap();
    state.metrics = MetricsRegistry::with_entries(cfg.metrics.clone(), Some(entries.clone()));
    let (owner, other) = {
        let mut c = state.store.conn.lock().await;
        let owner = session(&c, "owner");
        let other = session(&c, "other");
        c.record_request_sql();
        assert!(!owner_read(&state, &c, &owner).unwrap());
        c.assert_request_plans(&["user_sessions", "client_identities", "installations"]);
        c.execute_batch("INSERT INTO client_identities(installation_id,public_key,lifecycle,created_at,updated_at)
            VALUES('client-secret','pubkey','active','t','t')").unwrap();
        (owner, other)
    };
    for method in [Method::GET, Method::POST] {
        assert_eq!(
            request(&state, method.clone(), HeaderMap::new()).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            request(&state, method, other.clone()).await.0,
            StatusCode::FORBIDDEN
        );
    }
    entries.record(WEB, Ok(()), 10);
    entries.record(API, Err(Failure::Dns), 10);
    entries.record_shares(["probe_succeeded"].into_iter(), 10);
    state
        .store
        .platform_email
        .record_setup(Mail::Failed(Reason::Credentials));
    let (status, body) = request(&state, Method::GET, owner.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"enabled":true,"checking":false,"initializing":true,"domain":"router.example:8443",
        "web":"passed","api":"failed","share":"passed","client":true,"mail":"credentials",
        "sshHost":"203.0.113.5","sshPort":2223,"ssh":"pending"})
    );
    let (a, b) = tokio::join!(
        request(&state, Method::POST, owner.clone()),
        request(&state, Method::POST, owner.clone())
    );
    assert_eq!(a.1["checking"], true);
    assert_eq!(a, b);
    assert!(
        timeout(Duration::from_millis(50), entries.setup.wake.notified())
            .await
            .is_ok()
    );
    assert!(
        timeout(Duration::from_millis(30), entries.setup.wake.notified())
            .await
            .is_err()
    );
    state.config.use_localhost = true;
    assert_eq!(
        request(&state, Method::GET, owner).await.1,
        json!({"enabled":false})
    );
}

#[test]
fn setup_prints_actual_addresses_and_rejects_unsafe_command_input() {
    let dir = TestDirectory::new().unwrap();
    let cfg = config(&dir);
    let text = next_steps(&cfg);
    for s in [
        "https://router.example:8443/v1/healthz",
        "api.router.example",
        "*.router.example",
        "203.0.113.5:2223",
    ] {
        assert!(text.contains(s));
    }
    assert!(!text.contains("private"));
    for raw in ["name:secret@example.org:2222", "-e:2222", "host;id:22"] {
        assert!(address(raw).is_none());
    }
}
