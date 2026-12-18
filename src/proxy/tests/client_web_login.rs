use super::*;
use serde_json::{Value, json};

#[tokio::test]
async fn client_window_http_exchange_is_single_use_target_bound_and_revocable() {
    let mut config = proxy_test_config("client-window-http");
    config.use_localhost = false;
    config.router_owner_email = Some("visitor@example.test".into());
    let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
    let access = "owner-access-token";
    let now = Utc::now().to_rfc3339();
    {
        let conn = state.store.conn.lock().await;
        let actor = crate::market_finance_auth::test_session(&conn, "owner");
        let visitor = crate::market_finance_auth::test_session(&conn, "visitor");
        conn.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            crate::db::params![
                base64::engine::general_purpose::STANDARD
                    .encode(Sha256::digest("visitor-access-token")),
                visitor.session_id
            ],
        )
        .unwrap();
        conn.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            crate::db::params![
                base64::engine::general_purpose::STANDARD.encode(Sha256::digest(access)),
                actor.session_id
            ],
        )
        .unwrap();
        conn.execute("INSERT INTO installations(id,public_key,platform,app_version,owner_email,owner_verified_at,created_at,last_seen_at,client_activated_at,control_secret_b64) VALUES('installation','public','linux','1',?1,?2,?2,?2,?2,'control-secret-at-least-thirty-two-bytes')",crate::db::params![actor.email,now]).unwrap();
        conn.execute("INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,enabled,created_at,updated_at,last_seen_at) VALUES('installation',?1,'client-alpha',1,?2,?2,?2)",crate::db::params![actor.email,now]).unwrap();
        conn.execute("INSERT INTO public_hosts(label,route_id,kind,subject_id,installation_id,target_lane_id,lifecycle,revision,created_at,updated_at) VALUES('client-alpha','client:installation','client','installation','installation','installation','active',1,?1,?1)",crate::db::params![now]).unwrap();
    }
    let backend_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let backend_addr = backend_listener.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        axum::serve(
            backend_listener,
            axum::Router::new().fallback(any(|uri: axum::http::Uri, headers: HeaderMap| async move {
                assert!(!headers.contains_key(crate::store::client_web_sessions::WINDOW_HEADER));
                let encoded = headers
                    .get(crate::ingress_context::INGRESS_CONTEXT_HEADER)
                    .unwrap()
                    .to_str()
                    .unwrap();
                let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(encoded)
                    .unwrap();
                let context: crate::ingress_context::IngressContext =
                    serde_json::from_slice(&decoded).unwrap();
                if uri.path()=="/" {
                    return axum::response::Html("<html><head><meta name='cc-owner-launch-v1'><meta name='cc-workspace-launch-v1'></head></html>").into_response();
                }
                if uri.path() == "/web-api/events" {
                    let stream = async_stream::stream! {
                        yield Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"event: connected\ndata: {}\n\n"));
                        std::future::pending::<()>().await;
                    };
                    return ([(header::CONTENT_TYPE, "text/event-stream")], Body::from_stream(stream)).into_response();
                }
                axum::Json(json!({"email":context.user_email,"role":context.user_role})).into_response()
            })),
        )
        .await
        .unwrap();
    });
    state
        .proxy
        .set_route_with_kind(
            "client-alpha".into(),
            backend_addr.to_string(),
            RouteKind::ClientWeb,
            Some("installation".into()),
            None,
            None,
            None,
            false,
            0,
            None,
        )
        .await;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::api::router(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let client = reqwest::Client::new();
    // A reserved hostname must not serve code from the installation until
    // its owner has consented on the Router origin.
    {
        let c = state.store.conn.lock().await;
        c.execute("UPDATE installations SET owner_email=NULL,owner_verified_at=NULL,client_activated_at=NULL WHERE id='installation'",[]).unwrap();
        c.execute("INSERT INTO client_owner_claims VALUES('installation','owner@example.test','pending',datetime('now'))",[]).unwrap();
    }
    let landing = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(format!("http://{addr}/"))
        .header("host", "client-alpha.router.test")
        .send()
        .await
        .unwrap();
    assert!(landing.status().is_redirection(), "{:?}", landing.status());
    assert_eq!(
        landing.headers()["location"],
        "https://router.test/client-login/?id=installation&client=client-alpha&claim=1"
    );
    // Debug builds may omit frontend assets. With an export, follow the
    // redirect through the Router document handler, including password reset.
    if std::path::Path::new("frontend/out/index.html").exists() {
        let location = landing.headers()["location"].to_str().unwrap();
        let path = location.strip_prefix("https://router.test").unwrap();
        for suffix in ["", "&password=1", "&reject=1"] {
            let page = client
                .get(format!("http://{addr}{path}{suffix}"))
                .header("host", "router.test")
                .send()
                .await
                .unwrap();
            assert_eq!(page.status(), StatusCode::OK);
            let html = page.text().await.unwrap();
            assert!(html.contains("name=\"robots\" content=\"noindex\""));
            assert!(html.contains(r#"\"client-login\""#));
        }
    }
    let login = client
        .post(format!("http://{addr}/web-api/auth/password/login"))
        .header("host", "client-alpha.router.test")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::FORBIDDEN);
    let consent = |origin: &str, bearer: &str| {
        client
            .post(format!("http://{addr}/v1/auth/client-activation"))
            .header("host", "router.test")
            .header("origin", origin)
            .bearer_auth(bearer)
            .json(
                &json!({"installationId":"installation","subdomain":"client-alpha","reject":false}),
            )
    };
    assert_eq!(
        consent("https://router.test", access)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE user_sessions SET auth_method='email',authenticated_at=?1",
            crate::db::params![now],
        )
        .unwrap();
    assert_eq!(
        consent("https://client-alpha.router.test", access)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        consent("https://router.test", "visitor-access-token")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    // A long-lived session alone never claims; only a fresh sign-in does.
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE user_sessions SET auth_method='password',authenticated_at=datetime('now','-11 minutes')",
            [],
        )
        .unwrap();
    assert_eq!(
        consent("https://router.test", access)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE user_sessions SET auth_method='password',authenticated_at=?1",
            crate::db::params![now],
        )
        .unwrap();
    let approved = consent("https://router.test", access).send().await.unwrap();
    assert_eq!(
        approved.status(),
        StatusCode::OK,
        "{}",
        approved.text().await.unwrap()
    );
    assert_eq!(approved.json::<Value>().await.unwrap()["first"], true);
    // After the first sign-in claimed it, the Client hands every later sign-in
    // back to the Router login page without the claim marker.
    let no_redirect = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    for (query, expected) in [
        (
            "login=1",
            "https://router.test/client-login/?id=installation&client=client-alpha",
        ),
        (
            "verify-password=1",
            "https://router.test/client-login/?id=installation&client=client-alpha&password=1",
        ),
    ] {
        let handoff = no_redirect
            .get(format!("http://{addr}/?{query}"))
            .header("host", "client-alpha.router.test")
            .send()
            .await
            .unwrap();
        assert!(handoff.status().is_redirection(), "{query}");
        assert_eq!(handoff.headers()["location"], expected);
    }
    let nonce = Uuid::new_v4().to_string();
    let input = json!({"installationId":"installation","kind":"console","nonce":nonce});
    assert_eq!(
        client
            .post(format!("http://{addr}/v1/auth/client-web-tickets"))
            .header("host", "router.test")
            .bearer_auth("visitor-access-token")
            .json(&input)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .post(format!("http://{addr}/v1/auth/client-web-tickets"))
            .header("host", "client-alpha.router.test")
            .bearer_auth(access)
            .json(&input)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let issue = client
        .post(format!("http://{addr}/v1/auth/client-web-tickets"))
        .header("host", "router.test")
        .bearer_auth(access)
        .json(&json!({"installationId":"installation","kind":"console","nonce":nonce}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        issue.status(),
        StatusCode::OK,
        "{}",
        issue.text().await.unwrap()
    );
    let issued: Value = issue.json().await.unwrap();
    let handoff = client
        .post(format!("http://{addr}/web-api/auth/router-launch"))
        .header("host", "client-alpha.router.test")
        .header("origin", "https://router.test")
        .form(&[
            ("nonce", nonce.as_str()),
            ("ticket", issued["ticket"].as_str().unwrap()),
            ("prompt", "first"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(handoff.status(), StatusCode::OK);
    assert_eq!(handoff.headers()["cache-control"], "private, no-store");
    let page = handoff.text().await.unwrap();
    assert!(
        page.contains("cc-owner-ticket")
            && page.contains("cc-owner-prompt")
            && !page.contains("cc-lease-ticket")
    );
    let exchange = |host: &str| {
        client
            .post(format!("http://{addr}/web-api/auth/router-exchange"))
            .header("host", host)
            .header("origin", format!("https://{host}"))
            .json(&json!({"ticket":issued["ticket"],"nonce":nonce}))
    };
    assert_eq!(
        exchange("other.router.test").send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .post(format!("http://{addr}/web-api/auth/router-exchange"))
            .header("host", "client-alpha.router.test")
            .header("origin", "https://client-alpha.router.test")
            .json(&json!({"ticket":issued["ticket"],"nonce":Uuid::new_v4().to_string()}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let exchanged = exchange("client-alpha.router.test").send().await.unwrap();
    assert_eq!(exchanged.status(), StatusCode::OK);
    let credential: Value = exchanged.json().await.unwrap();
    assert_eq!(
        exchange("client-alpha.router.test")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let set_password = || {
        client
            .post(format!("http://{addr}/web-api/auth/password/set"))
            .header("host", "client-alpha.router.test")
            .header(
                crate::store::client_web_sessions::WINDOW_HEADER,
                credential["token"].as_str().unwrap(),
            )
            .json(&json!({"newPassword":"fixture-only"}))
    };
    assert_eq!(
        set_password().send().await.unwrap().status(),
        StatusCode::OK
    );
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE user_sessions SET authenticated_at=datetime('now','-11 minutes')",
            [],
        )
        .unwrap();
    // An active, bound owner window does not need a second mailbox login.
    assert_eq!(
        set_password().send().await.unwrap().status(),
        StatusCode::OK
    );
    let context = || {
        client
            .get(format!("http://{addr}/web-api/context"))
            .header("host", "client-alpha.router.test")
            .header(
                crate::store::client_web_sessions::WINDOW_HEADER,
                credential["token"].as_str().unwrap(),
            )
    };
    let response = context().send().await.unwrap();
    let status = response.status();
    let bytes = response.bytes().await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["email"], "owner@example.test");
    assert_eq!(body["role"], "owner");
    let mut events = client
        .get(format!("http://{addr}/web-api/events"))
        .header("host", "client-alpha.router.test")
        .header(
            crate::store::client_web_sessions::WINDOW_HEADER,
            credential["token"].as_str().unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(events.status(), StatusCode::OK);
    assert!(events.chunk().await.unwrap().is_some());
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE user_sessions SET revoked_at=?1 WHERE id='session-owner'",
            crate::db::params![now],
        )
        .unwrap();
    assert_eq!(
        context().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(6), events.chunk())
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
    server.abort();
    backend.abort();
}
