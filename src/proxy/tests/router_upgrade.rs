use super::*;
use serde_json::json;

#[tokio::test]
async fn router_upgrade_http_checks_actor_options_and_the_shared_maintenance_lock() {
    let mut config = proxy_test_config("upgrade-http");
    config.data_dir = config.database.path.with_extension("upgrade-data");
    std::fs::create_dir(&config.data_dir).unwrap();
    config.admin_emails.insert("operator@example.test".into());
    config.admin_emails.insert("operator2@example.test".into());
    let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
    {
        let conn = state.store.conn.lock().await;
        for actor in ["operator", "operator2", "visitor"] {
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
    let settings_url = format!("http://{addr}/v1/admin/upgrade/settings");
    let get = |actor| {
        client
            .get(&settings_url)
            .header("host", "router.test")
            .bearer_auth(actor)
    };
    let patch = |actor, body: serde_json::Value| {
        client
            .patch(&settings_url)
            .header("host", "router.test")
            .bearer_auth(actor)
            .json(&body)
    };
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
        assert_eq!(get(actor).send().await.unwrap().status(), expected);
        assert_eq!(
            patch(actor, json!({"rate":{"unit":"B/s","value":1_000_000}}))
                .send()
                .await
                .unwrap()
                .status(),
            expected
        );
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
    let defaults =
        json!({"rate":{"value":null,"unit":"B/s"},"proxy":{"mode":"direct","customUrl":null}});
    let mut expected_defaults = defaults.clone();
    expected_defaults["revision"] = json!(0);
    expected_defaults["idle"] = json!({"minutes":null});
    let response = get("operator").send().await.unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap(),
        expected_defaults
    );
    let path = config.data_dir.join("upgrade-download-settings.json");
    let mut legacy = expected_defaults.clone();
    legacy["rate"] = json!({"value":2,"unit":"MiB/s"});
    // The download file never holds the idle group: an older Router rejects it.
    let mut legacy_file = legacy.clone();
    legacy_file.as_object_mut().unwrap().remove("idle");
    std::fs::write(&path, serde_json::to_vec(&legacy_file).unwrap()).unwrap();
    assert_eq!(
        get("operator")
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap(),
        legacy
    );
    let (rate, proxy) = tokio::join!(
        patch("operator", json!({"rate":{"value":500_000,"unit":"B/s"}})).send(),
        patch(
            "operator2",
            json!({"proxy":{"mode":"custom","customUrl":"https://MIRROR.example:8443/cache/"}})
        )
        .send()
    );
    assert_eq!(rate.unwrap().status(), StatusCode::OK);
    assert_eq!(proxy.unwrap().status(), StatusCode::OK);
    let configured_file = json!({"revision":2,"rate":{"value":500_000,"unit":"B/s"},"proxy":{"mode":"custom","customUrl":"https://mirror.example:8443/cache"}});
    let mut configured = configured_file.clone();
    configured["idle"] = json!({"minutes":null});
    let outdated = patch(
        "operator",
        json!({"expectedRevision":0, "rate":{"value":1_000_000,"unit":"B/s"}}),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(outdated.status(), StatusCode::CONFLICT);
    assert_eq!(
        outdated.json::<serde_json::Value>().await.unwrap()["details"]["revision"],
        2
    );
    for invalid in [
        json!({"rate":{"value":0,"unit":"B/s"}}),
        json!({"rate":{"value":9007199254740992_u64,"unit":"B/s"}}),
        json!({"rate":{"value":9007199254740991_u64,"unit":"MiB/s"}}),
        json!({"rate":{"value":null,"unit":"KiB/s"},"proxy":{"mode":"custom","customUrl":"http://invalid.test"}}),
        json!({"proxy":{"mode":"custom","customUrl":null}}),
        json!({"idle":{"minutes":0}}),
        json!({"idle":{"minutes":1441}}),
    ] {
        assert_eq!(
            patch("operator", invalid).send().await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    // Unknown fields fail body parsing, which axum reports as 422.
    assert_eq!(
        patch("operator", json!({"idle":{"minutes":5,"unit":"h"}}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        get("operator2")
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap(),
        configured
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap(),
        configured_file
    );
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions())
            & 0o777,
        0o600
    );
    let idle_path = config.data_dir.join("upgrade-idle-settings.json");
    assert!(!idle_path.exists());
    let mut idle_configured = configured.clone();
    idle_configured["revision"] = json!(3);
    idle_configured["idle"] = json!({"minutes":15});
    assert_eq!(
        patch(
            "operator",
            json!({"expectedRevision":2, "idle":{"minutes":15}})
        )
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap(),
        idle_configured
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&idle_path).unwrap()).unwrap(),
        json!({"minutes":15})
    );
    let mut configured_file = configured_file;
    configured_file["revision"] = json!(3);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap(),
        configured_file
    );
    // Rate and proxy changes leave the saved idle wait alone.
    expected_defaults["revision"] = json!(4);
    expected_defaults["idle"] = json!({"minutes":15});
    assert_eq!(
        patch("operator", defaults.clone())
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap(),
        expected_defaults
    );
    std::fs::write(&path, b"damaged settings").unwrap();
    assert_eq!(
        get("operator").send().await.unwrap().status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        patch("operator", defaults).send().await.unwrap().status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"damaged settings");
    for options in [
        json!({"maxDownloadBytesPerSecond": 0}),
        json!({"githubProxyBaseUrl": "http://example.test"}),
        json!({"idleMinutes": 0}),
        json!({"idleMinutes": 1441}),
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
        post("/start", "operator").json(&json!({"idleMinutes": 30})),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.json::<serde_json::Value>().await.unwrap()["code"],
            "SERVICE_OPERATION_IN_PROGRESS"
        );
    }
    assert!(state.upgrade_registry.current().await.is_none());
    let skip = post("/skip-idle-wait", "operator")
        .json(&json!({"taskId": "00000000-0000-0000-0000-000000000000"}))
        .send()
        .await
        .unwrap();
    assert_eq!(skip.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        post("/skip-idle-wait", "visitor")
            .json(&json!({"taskId": "00000000-0000-0000-0000-000000000000"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
    drop(state);
    let _ = std::fs::remove_file(config.database.path);
    std::fs::remove_dir_all(config.data_dir).unwrap();
}
