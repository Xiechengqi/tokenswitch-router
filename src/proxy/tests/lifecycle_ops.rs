use super::*;
use serde_json::{Value, json};

#[tokio::test]
async fn lifecycle_http_owner_removal_and_receipt_survive_tunnel_loss() {
    let mut cfg = proxy_test_config("lifecycle-remote");
    cfg.router_owner_email = Some("operator@example.test".into());
    let state = proxy_test_state(&cfg, Arc::new(ProxyRegistry::default()));
    crate::store::tests::insert_signed_installation(&state.store, "old").await;
    crate::store::tests::insert_setup_client_tunnel(&state.store, "old", "figode").await;
    {
        let c = state.store.conn.lock().await;
        let actor = crate::market_finance_auth::test_session(&c, "owner");
        c.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            crate::db::params![
                base64::engine::general_purpose::STANDARD
                    .encode(Sha256::digest("owner-access-token")),
                actor.session_id
            ],
        )
        .unwrap();
        c.execute(
            "UPDATE installations SET owner_email=?1 WHERE id='old'",
            crate::db::params![actor.email],
        )
        .unwrap();
        c.execute(
            "UPDATE installation_client_tunnels SET owner_email=?1 WHERE installation_id='old'",
            crate::db::params![actor.email],
        )
        .unwrap();
        crate::public_hosts::claim(
            &c,
            crate::public_hosts::NewPublicHost {
                label: "figode",
                route_id: "client:old",
                kind: crate::namespace::PublicHostKind::Client,
                subject_id: "old",
                installation_id: Some("old"),
                target_lane_id: "old",
            },
        )
        .unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let backend = listener.local_addr().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    let service = tokio::spawn(async move {
        let app=axum::Router::new().route("/_ctl/process/uninstall",axum::routing::post(move|headers:HeaderMap,axum::Json(data):axum::Json<Value>|{
            let tx=tx.clone();async move{
                assert!(headers.contains_key("x-ctl-signature"));
                assert_eq!(data["actorEmail"],"owner@example.test");
                tx.send(data.clone()).await.unwrap();
                axum::Json(json!({"accepted":true,"preview":data["preview"],"requestId":data["requestId"]}))
            }
        }));
        axum::serve(listener, app).await.unwrap();
    });
    state
        .proxy
        .set_route_with_kind(
            "figode".into(),
            backend.to_string(),
            RouteKind::ClientWeb,
            Some("old".into()),
            None,
            None,
            None,
            false,
            -1,
            None,
        )
        .await;
    let app = crate::api::router(state.clone());
    let run = |path: &str, body: Value| {
        let req = Request::builder()
            .uri(path)
            .method("POST")
            .header("host", "router.test")
            .header("authorization", "Bearer owner-access-token")
            .header("content-type", "application/json")
            .extension(ConnectInfo("127.0.0.1:2323".parse::<SocketAddr>().unwrap()))
            .body(Body::from(body.to_string()))
            .unwrap();
        tower::ServiceExt::oneshot(app.clone(), req)
    };
    async fn result(r: Response) -> Value {
        let status = r.status();
        let bytes = axum::body::to_bytes(r.into_body(), 65536).await.unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }
    let plan = result(
        run(
            "/v1/installations/old/lifecycle/preview",
            json!({"action":"delist"}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(rx.recv().await.unwrap()["preview"], true);
    let input = json!({"action":"delist","operationId":plan["operationId"],"confirmation":"figode","revision":plan["revision"],"online":true,"cleanupLocal":true});
    let mut stale = input.clone();
    stale["revision"] = json!(500);
    assert_eq!(
        run("/v1/installations/old/delist", stale)
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let status = result(
        run("/v1/installations/old/delist", input.clone())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status["removal"], "completed");
    assert_eq!(status["cleanup"], "accepted");
    assert!(
        state
            .proxy
            .active_client_route_for_installation("old")
            .await
            .is_none()
    );
    let request = rx.recv().await.unwrap();
    assert_eq!(request["preview"], false);
    let id = status["operationId"].as_str().unwrap();
    let url = format!("/v1/client-lifecycle/operations/{id}/receipt");
    assert_eq!(
        run(&url, json!({"receipt":"z".repeat(64),"ok":true}))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let receipt = json!({"receipt":request["receipt"],"ok":true});
    result(run(&url, receipt.clone()).await.unwrap()).await;
    assert_eq!(
        run(&url, receipt).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let poll = Request::builder()
        .uri(format!("/web-api/lifecycle/operations/{id}"))
        .header("host", "figode.router.test")
        .header("x-client-operation", status["poll"].as_str().unwrap())
        .extension(ConnectInfo("127.0.0.1:2323".parse::<SocketAddr>().unwrap()))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        result(tower::ServiceExt::oneshot(app.clone(), poll).await.unwrap()).await["cleanup"],
        "completed"
    );
    assert_eq!(
        result(run("/v1/installations/old/delist", input).await.unwrap()).await["cleanup"],
        "completed"
    );
    assert!(rx.try_recv().is_err());
    state
        .proxy
        .set_route_with_kind(
            "figode".into(),
            backend.to_string(),
            RouteKind::ClientWeb,
            Some("replacement".into()),
            None,
            None,
            None,
            false,
            -1,
            None,
        )
        .await;
    let req = Request::builder()
        .uri("/web-api/context")
        .header("host", "figode.router.test")
        .header("authorization", "Bearer old-local-credential")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        proxy_handler(
            State(state),
            ConnectInfo("127.0.0.1:2323".parse().unwrap()),
            req
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    service.abort();
}

/// Optional cross-repository test. Everything including the Client data directory
/// is provisioned on loopback for this test. No installed service is touched.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires a locally built TOKENSWITCH_TEST_CLIENT_BINARY"]
async fn lifecycle_real_client_password_to_confirmed_erasure() {
    use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
    let binary = std::env::var("TOKENSWITCH_TEST_CLIENT_BINARY").unwrap();
    let cfg = proxy_test_config("lifecycle-e2e");
    let state = proxy_test_state(&cfg, Arc::new(ProxyRegistry::default()));
    let signing =
        crate::store::tests::insert_signed_installation(&state.store, "life-install").await;
    crate::store::tests::insert_setup_client_tunnel(&state.store, "life-install", "figode").await;
    {
        let c = state.store.conn.lock().await;
        crate::public_hosts::claim(
            &c,
            crate::public_hosts::NewPublicHost {
                label: "figode",
                route_id: "client:life-install",
                kind: crate::namespace::PublicHostKind::Client,
                subject_id: "life-install",
                installation_id: Some("life-install"),
                target_lane_id: "life-install",
            },
        )
        .unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::api::router(state.clone());
    let router = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let client_addr = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let directory = crate::test_support::TestDirectory::new().unwrap();
    let tmp = directory.path();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE installations SET control_secret_b64=?1 WHERE id='life-install'",
            crate::db::params![Uuid::new_v4().simple().to_string()],
        )
        .unwrap();
    let secret = state
        .store
        .installation_control_secret("life-install")
        .await
        .unwrap()
        .unwrap();
    let password = Uuid::new_v4().to_string();
    let hash = Argon2::default()
        .hash_password(
            password.as_bytes(),
            &SaltString::generate(&mut rand::rngs::OsRng),
        )
        .unwrap()
        .to_string();
    let b64 = base64::engine::general_purpose::STANDARD;
    let conf = json!({"auth":{"passwordHash":hash},"owner":{"email":"owner@example.com"},
        "client":{"tunnelSubdomain":"figode"},"router":{"domain":"router.test","url":format!("http://{addr}"),
        "identity":{"installationId":"life-install","publicKey":b64.encode(signing.verifying_key().to_bytes()),"privateKey":b64.encode(signing.to_bytes()),"controlSecret":secret}}});
    std::fs::write(tmp.join("server.json"), conf.to_string()).unwrap();
    let mut child = tokio::process::Command::new(binary)
        .env_clear()
        .env("PATH", "/nonexistent")
        .env("HOME", tmp)
        .env("TOKENSWITCH_CLIENT_LOG", "error")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .arg("--config-dir")
        .arg(tmp)
        .arg("--port")
        .arg(client_addr.port().to_string())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(45))
        .build()
        .unwrap();
    for _ in 0..100 {
        if http
            .get(format!("http://{client_addr}/health"))
            .send()
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    state
        .proxy
        .set_route_with_kind(
            "figode".into(),
            client_addr.to_string(),
            RouteKind::ClientWeb,
            Some("life-install".into()),
            None,
            None,
            None,
            false,
            -1,
            None,
        )
        .await;
    let direct = |path: &str| http.post(format!("http://{client_addr}{path}"));
    let web = |path: &str| {
        http.post(format!("http://{addr}{path}"))
            .header("host", "figode.router.test")
            .header("origin", "http://figode.router.test")
    };
    async fn response_json(r: reqwest::Response) -> Value {
        if !r.status().is_success() {
            let code = r.status();
            let path = r.url().path().to_owned();
            let data = r.json::<Value>().await.unwrap_or_default();
            panic!("{path} returned {code}: {}", data["message"]);
        }
        r.json().await.unwrap()
    }
    let login = response_json(
        direct("/api/auth/login")
            .json(&json!({"method":"password","password":password}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let local = response_json(
        direct("/web-api/lifecycle/preview")
            .bearer_auth(login["token"].as_str().unwrap())
            .json(&json!({"action":"shutdown"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(local["label"], "figode");
    let login = response_json(
        web("/web-api/auth/password/login")
            .json(&json!({"password":password}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let access = login["accessToken"].as_str().unwrap();
    let plan = response_json(
        web("/web-api/lifecycle/preview")
            .bearer_auth(access)
            .json(&json!({"action":"uninstall"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(plan["label"], "figode");
    let backup = web("/web-api/owner/backup")
        .bearer_auth(access)
        .send()
        .await
        .unwrap();
    assert_eq!(backup.status(), StatusCode::OK);
    assert!(backup.bytes().await.unwrap().starts_with(b"PK"));
    let result=response_json(web("/web-api/lifecycle/uninstall").bearer_auth(access).json(&json!({"action":"uninstall","confirmation":"figode","release":true,"online":true,"cleanupLocal":true,"revision":plan["revision"],"operationId":plan["operationId"]})).send().await.unwrap()).await;
    assert_eq!(result["removal"], "completed");
    assert!(
        tokio::time::timeout(Duration::from_secs(90), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    let progress = response_json(
        http.get(format!(
            "http://{addr}/web-api/lifecycle/operations/{}",
            result["operationId"].as_str().unwrap()
        ))
        .header("host", "figode.router.test")
        .header("x-client-operation", result["poll"].as_str().unwrap())
        .send()
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(progress["cleanup"], "completed");
    assert!(tmp.join(".tokenswitch-uninstalled").is_file());
    assert_eq!(std::fs::read_dir(tmp).unwrap().count(), 2);
    assert!(
        state
            .store
            .installation_control_secret("life-install")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        state
            .store
            .register_installation(
                signed_registration_request(&signing, "old-key-reconnect"),
                crate::models::ClientMetadata {
                    ip: None,
                    country_code: None
                }
            )
            .await
            .unwrap_err()
            .code(),
        Some("client_delisted")
    );
    router.abort();
}
