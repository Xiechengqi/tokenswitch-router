use super::*;
use crate::db::params;
use crate::email_health::Reason;
use crate::namespace::PROTOCOL_EPOCH;
use crate::notifications::tests::start_mock_resend;
use crate::store::tests::{insert_installation, insert_test_login_challenge, test_config};
use crate::test_support::TestDirectory;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

const EMAIL: &str = "login@example.test";
const SOURCE: &str = "login-test";
const KEY: &str = "re_fake_secret";

async fn fixture() -> (TestDirectory, ServerState, SigningKey) {
    let dir = TestDirectory::new().unwrap();
    let mut config = test_config("email-code");
    config.database.path = dir.path().join("main.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.resend_from = Some("sender@example.test".into());
    let state = crate::proxy::tests::proxy_test_state(&config, Arc::default());
    let key = SigningKey::generate(&mut rand::rngs::OsRng);
    let public = STANDARD.encode(key.verifying_key().as_bytes());
    insert_installation(&state.store, SOURCE).await;
    {
        let conn = state.store.conn.lock().await;
        conn.execute(
            "UPDATE installations SET public_key=?1 WHERE id=?2",
            params![public, SOURCE],
        )
        .unwrap();
        conn.execute("INSERT INTO auth_devices(id,public_key,kind,platform,app_version,status,created_at,last_seen_at)
            VALUES(?1,?2,'browser','test','test','active',?3,?3)",
            params![SOURCE, public, Utc::now().to_rfc3339()]).unwrap();
    }
    (dir, state, key)
}

async fn request(
    state: &ServerState,
    key: &SigningKey,
    client_web: bool,
) -> Result<Json<RequestEmailCodeResponse>, AppError> {
    let timestamp_ms = Utc::now().timestamp_millis();
    let nonce = Uuid::new_v4().to_string();
    let body = json!({"email": EMAIL, "purpose": "login"});
    let payload =
        format!("{PROTOCOL_EPOCH}\n{SOURCE}\nauth_request_code\n{body}\n{timestamp_ms}\n{nonce}");
    let signature = STANDARD.encode(key.sign(payload.as_bytes()).to_bytes());
    let peer = ConnectInfo("127.0.0.1:1234".parse().unwrap());
    if client_web {
        request_client_web_email_code(
            State(state.clone()),
            HeaderMap::new(),
            peer,
            Json(ClientWebRequestEmailCodeRequest {
                email: EMAIL.into(),
                installation_id: SOURCE.into(),
                timestamp_ms,
                nonce,
                signature,
            }),
        )
        .await
    } else {
        request_email_code(
            State(state.clone()),
            HeaderMap::new(),
            peer,
            Json(RequestEmailCodeRequest {
                email: EMAIL.into(),
                auth_device_id: SOURCE.into(),
                timestamp_ms,
                nonce,
                signature,
            }),
        )
        .await
    }
}

async fn error_body(error: AppError, status: u16, code: &str) -> Value {
    let response = error.into_response();
    assert_eq!(response.status(), status);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["code"], code);
    body
}

async fn unavailable(error: AppError) {
    let body = error_body(error, 503, "email_code_unavailable").await;
    let id = Uuid::parse_str(body["errorId"].as_str().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({
            "errorId": id, "code": "email_code_unavailable", "details": {},
            "message": "We couldn't send the verification code."
        })
    );
}

fn local_client(endpoint: &str) -> Arc<resend_rs::Resend> {
    let address: SocketAddr = endpoint
        .trim_start_matches("http://")
        .trim_end_matches("/emails")
        .parse()
        .unwrap();
    assert!(address.ip().is_loopback());
    let http = reqwest::Client::builder()
        .no_proxy()
        .resolve("mail.test", address)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(500))
        .build()
        .unwrap();
    let client = resend_rs::Resend::with_client(KEY, http);
    assert_eq!(client.base_url(), "http://mail.test/");
    Arc::new(client)
}

#[tokio::test]
async fn delivery_failures_are_private_and_allow_immediate_retry() {
    // The SDK only accepts its base URL via the environment. Isolate it from
    // parallel tests without mutating process-wide variables.
    if std::env::var("RESEND_BASE_URL").as_deref() != Ok("http://mail.test") {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env("RESEND_BASE_URL", "http://mail.test")
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && output.contains("1 passed"),
            "{output}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }

    let (_dir, mut state, key) = fixture().await;
    unavailable(request(&state, &key, false).await.unwrap_err()).await;
    assert_eq!(
        state.store.platform_email.snapshot().consecutive_failures,
        0
    );

    for (status, reason) in [
        (StatusCode::UNAUTHORIZED, Reason::Credentials),
        (StatusCode::BAD_GATEWAY, Reason::Unreachable),
    ] {
        let body = json!({"statusCode":status.as_u16(), "name":"provider_error",
            "message":format!("provider details {EMAIL} {KEY}")});
        let (url, requests, server) = start_mock_resend(status, &body.to_string(), None).await;
        state.resend = Some(local_client(&url));
        unavailable(request(&state, &key, false).await.unwrap_err()).await;
        assert_eq!(requests.lock().await.len(), 1);
        assert_eq!(state.store.platform_email.snapshot().reason, Some(reason));
        server.abort();
    }

    // A listener that never answers, then the same port with no listener.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    state.resend = Some(local_client(&listener.local_addr().unwrap().to_string()));
    unavailable(request(&state, &key, false).await.unwrap_err()).await;
    drop(listener);
    unavailable(request(&state, &key, false).await.unwrap_err()).await;
    assert_eq!(
        state.store.platform_email.snapshot().consecutive_failures,
        4
    );
    let count: i64 = state
        .store
        .conn
        .lock()
        .await
        .query_row("SELECT COUNT(*) FROM email_login_challenges", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);

    let (url, requests, server) =
        start_mock_resend(StatusCode::OK, r#"{"id":"accepted"}"#, None).await;
    state.resend = Some(local_client(&url));
    assert!(request(&state, &key, false).await.unwrap().ok);
    assert_eq!(requests.lock().await.len(), 1);
    let mail: Value = serde_json::from_slice(&requests.lock().await[0].body).unwrap();
    assert_eq!(
        mail["subject"],
        "TokenSwitch 登录验证码 / Your TokenSwitch verification code"
    );
    let html = mail["html"]
        .as_str()
        .unwrap()
        .replace(r#"<span translate="no">TokenSwitch</span>"#, "TokenSwitch");
    assert_eq!(
        html.matches("Use this code to sign in to TokenSwitch or to change your password.")
            .count(),
        2
    );
    assert!(html.contains("This code expires in 10 minutes."));
    assert_eq!(
        state.store.platform_email.snapshot().consecutive_failures,
        0
    );
    server.abort();
}

async fn verify(
    state: &ServerState,
    code: &str,
) -> Result<Json<VerifyEmailCodeResponse>, AppError> {
    verify_client_web_email_code(
        State(state.clone()),
        HeaderMap::new(),
        ConnectInfo("127.0.0.1:1234".parse().unwrap()),
        Json(ClientWebVerifyEmailCodeRequest {
            email: EMAIL.into(),
            installation_id: SOURCE.into(),
            code: code.into(),
        }),
    )
    .await
}

#[tokio::test]
async fn client_web_limits_preserve_messages_and_failed_resend_keeps_code() {
    let (_dir, mut state, key) = fixture().await;
    let earlier = Utc::now() - chrono::Duration::minutes(2);
    insert_test_login_challenge(
        &state.store,
        &state.config,
        EMAIL,
        SOURCE,
        "123456",
        earlier,
    )
    .await;
    for (email, source, ip, message) in [
        (1, 2, 2, "email verification rate limit exceeded"),
        (
            2,
            1,
            2,
            "authentication source verification rate limit exceeded",
        ),
        (2, 2, 1, "ip verification rate limit exceeded"),
    ] {
        state.config.auth_email_hourly_limit = email;
        state.config.auth_source_hourly_limit = source;
        state.config.auth_ip_hourly_limit = ip;
        let error = request(&state, &key, true).await.unwrap_err();
        assert_eq!(
            error_body(error, 429, "email_code_rate_limited").await["message"],
            message
        );
    }

    state.config.auth_ip_hourly_limit = 2;
    unavailable(request(&state, &key, true).await.unwrap_err()).await;
    assert_eq!(verify(&state, "123456").await.unwrap().user.email, EMAIL);

    insert_test_login_challenge(
        &state.store,
        &state.config,
        EMAIL,
        SOURCE,
        "654321",
        Utc::now(),
    )
    .await;
    let error = request(&state, &key, true).await.unwrap_err();
    let body = error_body(error, 429, "email_code_cooldown").await;
    let seconds = body["details"]["retryAfterSeconds"].as_i64().unwrap();
    assert!((1..=state.config.auth_code_cooldown_secs).contains(&seconds));
    assert_eq!(
        body["message"],
        format!("verification email cooldown active, retry in {seconds}s")
    );
}

#[tokio::test]
async fn verification_errors_keep_their_http_status_and_message() {
    let (_dir, mut state, _key) = fixture().await;
    let error = verify_email_code(
        State(state.clone()),
        HeaderMap::new(),
        ConnectInfo("127.0.0.1:1234".parse().unwrap()),
        Json(VerifyEmailCodeRequest {
            email: EMAIL.into(),
            auth_device_id: SOURCE.into(),
            code: "123456".into(),
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error_body(error, 401, "email_code_expired").await["message"],
        "verification code expired or not found"
    );

    let expired = Utc::now() - chrono::Duration::seconds(state.config.auth_code_ttl_secs + 1);
    insert_test_login_challenge(
        &state.store,
        &state.config,
        EMAIL,
        SOURCE,
        "123456",
        expired,
    )
    .await;
    let error = verify(&state, "123456").await.unwrap_err();
    assert_eq!(
        error_body(error, 401, "email_code_expired").await["message"],
        "verification code expired or not found"
    );

    state.config.auth_max_verify_attempts = 1;
    insert_test_login_challenge(
        &state.store,
        &state.config,
        EMAIL,
        SOURCE,
        "123456",
        Utc::now(),
    )
    .await;
    for code in ["short", "000000"] {
        let error = verify(&state, code).await.unwrap_err();
        assert_eq!(
            error_body(error, 401, "email_code_invalid").await["message"],
            "invalid verification code"
        );
    }
    let error = verify(&state, "123456").await.unwrap_err();
    assert_eq!(
        error_body(error, 429, "email_code_attempts").await["message"],
        "too many invalid verification attempts"
    );
}

#[tokio::test]
async fn password_proofs_use_the_real_bearer_route_and_never_retry_as_login_errors() {
    use crate::store::password_auth::{
        self,
        tests::{assert_password_notices, attempts, browser_code},
    };
    let _hash = password_auth::HASH_TEST_LOCK.lock().await;
    let (_dir, mut state, key) = fixture().await;
    state.config.auth_max_verify_attempts = 5;
    browser_code(
        &state.store,
        &state.config,
        EMAIL,
        SOURCE,
        "123456",
        Utc::now() - chrono::Duration::minutes(2),
    )
    .await;
    let login = state
        .store
        .verify_email_code(
            &state.config,
            VerifyEmailCodeRequest {
                email: EMAIL.into(),
                code: "123456".into(),
                auth_device_id: SOURCE.into(),
            },
        )
        .await
        .unwrap();
    assert!(!login.password.unwrap().proof_required);
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE user_sessions SET email_authenticated_at=?1 WHERE user_id=?2",
            params![
                (Utc::now() - chrono::Duration::minutes(11)).to_rfc3339(),
                login.user.id
            ],
        )
        .unwrap();
    let api_key = state
        .store
        .reset_default_api_token(EMAIL)
        .await
        .unwrap()
        .api_token;
    let app = router(state.clone());
    let origin = format!("http://{}", state.config.tunnel_domain);
    let call = |bearer: Option<&str>, origin: &str, extra: Value| {
        let mut body = json!({"newPassword":"private-new", "expectedVersion":0});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut req = axum::http::Request::put("/v1/auth/password")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::HOST, &state.config.tunnel_domain)
            .header(header::ORIGIN, origin)
            .extension(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()));
        if let Some(token) = bearer {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        } else {
            req = req.header(
                header::COOKIE,
                format!("{ROUTER_LOCAL_ACCESS_COOKIE}={}", login.access_token),
            );
        }
        tower::ServiceExt::oneshot(app.clone(), req.body(Body::from(body.to_string())).unwrap())
    };
    let bearer = Some(login.access_token.as_str());
    for (auth, source, status) in [
        (None, origin.as_str(), 401),
        (Some(api_key.as_str()), origin.as_str(), 401),
        (bearer, "https://elsewhere.test", 403),
    ] {
        assert_eq!(
            call(auth, source, json!({})).await.unwrap().status(),
            status
        );
    }
    for extra in [
        json!({"emailCode":"654321"}),
        json!({"authDeviceId":SOURCE}),
        json!({"currentPassword":"private-old","emailCode":"654321","authDeviceId":SOURCE}),
        json!({"email":"other@example.test"}),
    ] {
        assert_eq!(call(bearer, &origin, extra).await.unwrap().status(), 422);
    }
    let check = |extra, status: u16, code: &'static str| {
        let response = call(bearer, &origin, extra);
        async move {
            let response = response.await.unwrap();
            assert_eq!(response.status(), status);
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let text = std::str::from_utf8(&bytes).unwrap();
            for secret in ["private-old", "private-new", "654321", "123456"] {
                assert!(!text.contains(secret));
            }
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["code"], code);
            body
        }
    };
    unavailable(request(&state, &key, false).await.unwrap_err()).await;
    let body = check(json!({}), 403, "password_proof_required").await;
    assert_eq!(
        body["message"],
        "修改密码前要先验证旧密码或邮箱验证码，请刷新页面后重试。 Verify your current password or an email code first. Reload the page and try again."
    );
    assert_eq!(attempts(&*state.store.conn.lock().await), 0);
    check(
        json!({"currentPassword":"private-old"}),
        403,
        "current_password_invalid",
    )
    .await;
    let proof = |code: &str| json!({"emailCode":code,"authDeviceId":SOURCE});
    check(proof("123456"), 403, "email_code_expired").await;
    browser_code(
        &state.store,
        &state.config,
        EMAIL,
        SOURCE,
        "123456",
        Utc::now(),
    )
    .await;
    for _ in 0..5 {
        check(proof("654321"), 403, "email_code_invalid").await;
    }
    check(proof("123456"), 429, "email_code_attempts").await;
    let conn = state.store.conn.lock().await;
    assert_eq!(attempts(&conn), 8);
    let user = password_auth::status(&conn, EMAIL).unwrap();
    assert!(!user.has_password);
    assert_eq!(user.version, 0);
    assert_password_notices(&conn, &[]);
    // The local CLI uses replace_tx independently of web proofs and email delivery.
    let tx = conn
        .transaction_with_behavior(crate::db::TransactionBehavior::Immediate)
        .unwrap();
    let result = password_auth::replace_tx(
        &tx,
        EMAIL,
        "unused-test-hash",
        0,
        "local_cli",
        "uid:0",
        "cli-set",
        Utc::now(),
    )
    .unwrap();
    assert!(result.has_password);
    assert_password_notices(&tx, &["local_cli"]);
    tx.commit().unwrap();
}
