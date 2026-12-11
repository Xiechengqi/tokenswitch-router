use super::*;
use serde_json::json;

#[tokio::test]
async fn router_upgrade_http_checks_actor_options_and_the_shared_maintenance_lock() {
    let mut config = proxy_test_config("upgrade-http");
    config.admin_emails.insert("operator@example.test".into());
    let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
    {
        let conn = state.store.conn.lock().await;
        for actor in ["operator", "visitor"] {
            let session = crate::market_finance_auth::test_session(&conn, actor);
            conn.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                crate::db::params![
                    base64::engine::general_purpose::STANDARD.encode(Sha256::digest(actor)),
                    session.session_id
                ],
            )
            .unwrap();
        }
    }
    // Keep the real worker from starting or touching the host's installation.
    let _maintenance = state
        .upgrade_registry
        .reserve_service_action()
        .await
        .unwrap();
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
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |path, actor| {
        client
            .post(format!("http://{addr}/v1/admin/upgrade{path}"))
            .header("host", "router.test")
            .bearer_auth(actor)
    };
    for (actor, expected) in [
        ("unknown", StatusCode::UNAUTHORIZED),
        ("visitor", StatusCode::FORBIDDEN),
    ] {
        assert_eq!(
            post("/start", actor)
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    for options in [
        json!({"maxDownloadBytesPerSecond": 0}),
        json!({"githubProxyBaseUrl": "http://example.test"}),
    ] {
        assert_eq!(
            post("/start", "operator")
                .json(&options)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    for request in [
        post("", "operator"),
        post("", "operator").json(&json!({})),
        post("/start", "operator").json(
            &json!({"maxDownloadBytesPerSecond": 262144, "githubProxyBaseUrl": "https://sina.dev"}),
        ),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.json::<serde_json::Value>().await.unwrap()["code"],
            "SERVICE_OPERATION_IN_PROGRESS"
        );
    }
    assert!(state.upgrade_registry.current().await.is_none());
    server.abort();
    drop(state);
    let _ = std::fs::remove_file(config.database.path);
}
