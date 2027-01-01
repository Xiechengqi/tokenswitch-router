use super::*;
use crate::db::params;
use crate::store::tests::{insert_installation, insert_share, test_share_request_log_entry};
use serde_json::json;
use tower::ServiceExt;

const ALICE: &str = "alice@example.test";
const ANNE: &str = "anne@example.test";
const MASKED: &str = "a***e@example.test";

// Viewer, Alice's visible address, Anne's visible address.
const VIEWERS: [(Option<&str>, &str, &str); 5] = [
    (None, MASKED, MASKED),
    (Some("owner"), ALICE, ANNE),
    (Some("other"), MASKED, MASKED),
    (Some("alice"), ALICE, MASKED),
    (Some("admin"), ALICE, ANNE),
];

fn assert_addresses(body: &Value, alice: &str, anne: &str) {
    let text = body.to_string();
    assert_eq!(text.contains(ALICE), alice == ALICE);
    assert_eq!(text.contains(ANNE), anne == ANNE);
}

async fn fixture() -> (crate::test_support::TestDirectory, ServerState) {
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = proxy_test_config("dashboard-visibility");
    config.database.path = dir.path().join("main.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.admin_emails.insert("admin@example.test".into());
    let state = proxy_test_state(&config, Arc::default());
    insert_installation(&state.store, "client").await;
    insert_share(&state.store, "client", "s", "demo", "active").await;
    {
        let conn = state.store.conn.lock().await;
        for actor in ["admin", "owner", "alice", "other"] {
            let session = crate::market_finance_auth::test_session(&conn, actor);
            conn.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                params![crate::store::hash_token(actor), session.session_id],
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE users SET email_normalized='owner@example.com' WHERE id='owner'",
            [],
        )
        .unwrap();
    }
    (dir, state)
}

async fn get(app: &axum::Router, path: &str, actor: Option<&str>) -> Value {
    let mut req = Request::builder()
        .uri(path)
        .header("host", "router.test")
        .extension(ConnectInfo(SocketAddr::from((Ipv4Addr::LOCALHOST, 12999))));
    if let Some(actor) = actor {
        req = req.header("authorization", format!("Bearer {actor}"));
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{actor:?} {path}");
    if path.starts_with("/v1/shares/") {
        assert_eq!(res.headers()[header::CACHE_CONTROL], "private, no-store");
    }
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test(start_paused = true)]
async fn dashboard_visibility_merges_colliding_keys_per_app_and_isolates_cached_viewers() {
    let (_dir, state) = fixture().await;
    let mut permits = Vec::new();
    for (id, app, email) in [
        ("a", "codex", ALICE),
        ("b", "codex", ANNE),
        ("c", "codex", ANNE),
        ("d", "claude", ALICE),
    ] {
        permits.push(
            state
                .proxy
                .try_acquire_share_permit(id, "s", Some(app), -1, Some(email))
                .await
                .unwrap(),
        );
    }
    let app = crate::api::router(state);
    for (actor, alice, anne) in VIEWERS.into_iter().chain([VIEWERS[0]]) {
        let body = get(&app, "/v1/dashboard", actor).await;
        assert_addresses(&body, alice, anne);
        let share = &body["shares"][0];
        let counts = &share["activeRequestsByUser"];
        let codex = if alice == anne {
            json!({(MASKED): 3})
        } else {
            json!({(alice): 1, (anne): 2})
        };
        assert_eq!(counts["codex"], codex);
        assert_eq!(counts["claude"], json!({(alice): 1}));
        assert_eq!(
            share["activeRequestsByApp"],
            json!({"codex": 3, "claude": 1})
        );
        assert_eq!(share["activeRequests"], 4);
        assert_eq!(body["stats"]["totalActiveRequests"], 4);
    }
}

#[tokio::test]
async fn dashboard_visibility_covers_request_logs_ticker_events_and_error_messages() {
    let (_dir, state) = fixture().await;
    let mut log = test_share_request_log_entry("request", "s", Utc::now().timestamp());
    log.user_email = Some(ALICE.into());
    log.error_message = Some(format!("failed for {ALICE}, {ANNE}"));
    {
        let conn = state.store.conn.lock().await;
        crate::store::upsert_share_request_log_tx(&conn, "client", log).unwrap();
    }
    let app = crate::api::router(state);
    for (actor, alice, anne) in VIEWERS {
        let body = get(&app, "/v1/dashboard", actor).await;
        assert_addresses(&body, alice, anne);
        assert_eq!(body["shares"][0]["recentRequests"][0]["userEmail"], alice);
        assert_eq!(
            body["tickerShares"][0]["recentRequests"][0]["userEmail"],
            alice
        );
        assert_eq!(body["recentRequestEvents"][0]["userEmail"], alice);
        let logs = get(&app, "/v1/shares/s/request-logs", actor).await;
        assert_addresses(&logs, alice, anne);
        assert_eq!(
            logs["logs"][0]["errorMessage"],
            format!("failed for {alice}, {anne}")
        );
        let usage = get(&app, "/v1/shares/s/usage-by-email", actor).await;
        assert_eq!(usage.to_string().contains(ALICE), alice == ALICE);
    }
}

#[tokio::test]
async fn dashboard_visibility_masks_addresses_in_health_checks_and_summaries() {
    let (_dir, state) = fixture().await;
    state
        .store
        .record_share_model_health_check(crate::models::ShareModelHealthCheckEntry {
            request_id: "check".into(),
            share_id: "s".into(),
            subdomain: "demo".into(),
            app_type: "codex".into(),
            requested_model: "model".into(),
            actual_model: "model".into(),
            status: "failed".into(),
            status_code: Some(429),
            latency_ms: 1,
            first_token_ms: None,
            error_message: Some(format!("busy: {ANNE}")),
            checked_at: Utc::now().timestamp(),
            source: "test".into(),
        })
        .await
        .unwrap();
    let app = crate::api::router(state);
    let guest = get(&app, "/v1/dashboard", None).await;
    assert!(!guest.to_string().contains(ANNE));
    let share = &guest["shares"][0];
    for check in [
        &share["recentModelHealthChecks"][0],
        &share["modelHealth"]["codex"][0],
    ] {
        assert_eq!(check["errorMessage"], format!("busy: {MASKED}"));
    }
    assert!(
        get(&app, "/v1/dashboard", Some("owner"))
            .await
            .to_string()
            .contains(ANNE)
    );
}

#[tokio::test]
async fn image_jobs_and_image_request_logs_share_email_visibility() {
    let (_dir, state) = fixture().await;
    state.store.conn.lock().await.execute(
        "INSERT INTO image_generation_request_logs(request_id,share_id,installation_id,share_name,
          provider_id,provider_name,app_type,model,status,created_at,created_by_email,error_message,prompt_preview)
          VALUES('image','s','client','demo','p','provider','codex','model','failed',1,?1,?2,'private prompt')",
        params![ALICE, format!("failed for {ANNE}")],
    ).unwrap();
    let app = crate::api::router(state);
    for (path, key) in [("image-jobs", "jobs"), ("image-request-logs", "logs")] {
        for (actor, alice, anne) in VIEWERS {
            let body = get(&app, &format!("/v1/shares/s/{path}"), actor).await;
            assert_addresses(&body, alice, anne);
            assert_eq!(body[key][0]["createdByEmail"], alice);
            assert_eq!(body[key][0]["errorMessage"], format!("failed for {anne}"));
            assert_eq!(
                body.to_string().contains("private prompt"),
                actor == Some("owner")
            );
        }
    }
}

#[tokio::test]
async fn recent_error_visibility_covers_the_caller_and_addresses_in_json_keys() {
    let (_dir, state) = fixture().await;
    state.store.conn.lock().await.execute(
        "INSERT INTO share_request_error_snapshots(id,share_id,history_scope,captured_at,status_code,
          caller_email,path,body_text,body_capture_reason)
          SELECT 'e',share_id,error_history_scope,?1,429,?2,?3,?4,'buffered' FROM shares WHERE share_id='s'",
        params![Utc::now().to_rfc3339(), ALICE, format!("/v1/{ANNE}"), json!({(ANNE): "error"}).to_string()],
    ).unwrap();
    let app = crate::api::router(state);
    for (actor, alice, anne) in VIEWERS {
        let body = get(&app, "/v1/shares/s/recent-errors", actor).await;
        assert_addresses(&body, alice, anne);
        assert_eq!(body["errors"][0]["callerEmail"], alice);
        assert_eq!(
            body["errors"][0]["bodyText"],
            json!({(anne): "error"}).to_string()
        );
    }
}

#[tokio::test]
async fn recent_error_visibility_hides_the_upstream_host_from_all_but_the_manager() {
    let (_dir, state) = fixture().await;
    let runtime =
        json!({"codex": {"app": "codex", "kind": "codex", "apiUrl": "https://relay.test/v1"}});
    // Stored bodies already hide full URLs. A bare host still gets through.
    let text = json!({"error": "no route to relay.test, see other.test"}).to_string();
    let conn = state.store.conn.lock().await;
    conn.execute(
        "UPDATE shares SET app_runtimes_json=?1 WHERE share_id='s'",
        params![runtime.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO share_request_error_snapshots(id,share_id,history_scope,captured_at,status_code,body_text,body_capture_reason)
          SELECT 'e',share_id,error_history_scope,?1,502,?2,'buffered' FROM shares WHERE share_id='s'",
        params![Utc::now().to_rfc3339(), text],
    ).unwrap();
    drop(conn);
    let app = crate::api::router(state);
    for (actor, ..) in VIEWERS {
        let body = get(&app, "/v1/shares/s/recent-errors", actor).await;
        let shown = body["errors"][0]["bodyText"].as_str().unwrap();
        assert_eq!(shown.contains("relay.test"), actor == Some("owner"));
        assert!(shown.ends_with(r#", see other.test"}"#));
    }
}
