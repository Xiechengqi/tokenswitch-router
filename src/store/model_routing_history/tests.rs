use super::*;
use crate::market_finance_auth::test_session;
use crate::models::{ClientWebVerifyEmailCodeRequest, ModelRouteStrategy};
use crate::proxy::tests::{proxy_test_config, proxy_test_state};
use crate::store::tests::{insert_installation, insert_share, insert_test_login_challenge};
use crate::store::{hash_token, move_targets};
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::net::SocketAddr;
use tower::ServiceExt;

const AT: &str = "2026-12-26T00:00:00Z";
const LEGACY: &str = r#"[{"appType":"codex","requestedModel":"*","targetShareId":"first","candidates":["second","third"]}]"#;

fn insert(c: &Connection, user: &str, revision: i64, raw: &str) {
    c.execute(
        "INSERT INTO user_model_route_events(id,user_id,revision,action,routes_json,created_at)
         VALUES(?1,?2,?3,'replace',?4,?5)",
        params![format!("{user}-{revision}"), user, revision, raw, AT],
    )
    .unwrap();
}

#[test]
fn skips_corrupt_rows_and_pages_by_bytes_even_if_one_snapshot_exceeds_the_budget() {
    let c = crate::test_support::database().unwrap();
    test_session(&c, "me");
    let large = " ".repeat(PAGE_BYTES as usize);
    insert(&c, "me", 1, LEGACY);
    insert(&c, "me", 2, "{broken");
    insert(&c, "me", 3, "[]");
    insert(&c, "me", 4, &format!("{large}[]"));
    insert(&c, "me", 5, &format!("{large}bad"));
    // Two individually valid half-page snapshots no longer fit together
    // once the (UTF-8) model name is included.
    let rules = LEGACY.replace('*', "模型");
    let pad = PAGE_BYTES as usize / 2 - rules.chars().count();
    let half = rules + &" ".repeat(pad);
    insert(&c, "me", 6, &half);
    insert(&c, "me", 7, &half);
    let page = read_page(&c, "me", None).unwrap();
    assert_eq!(page.versions.len(), 1);
    assert_eq!(page.next, Some(7));
    let page = read_page(&c, "me", page.next).unwrap();
    assert_eq!(page.versions.len(), 1);
    assert_eq!(page.next, Some(6));
    let page = read_page(&c, "me", page.next).unwrap();
    assert_eq!(page.versions.len(), 1);
    assert_eq!(page.next, Some(4));
    let page = read_page(&c, "me", page.next).unwrap();
    assert_eq!(
        page.versions.iter().map(|v| v.revision).collect::<Vec<_>>(),
        [3, 1]
    );
    assert_eq!(page.next, None);
    assert!(page.versions[1].rules.agent_layers.is_empty());
    assert_eq!(
        page.versions[1].rules.routes[0].candidates,
        ["second", "third"]
    );
    assert!(read_page(&c, "me", Some(1)).unwrap().versions.is_empty());
}

#[test]
fn page_limit_and_move_snapshot_after_pruning_to_the_last_hundred() {
    let c = crate::test_support::database().unwrap();
    test_session(&c, "me");
    for revision in 1..=101 {
        insert(&c, "me", revision, "[]");
    }
    let page = read_page(&c, "me", None).unwrap();
    assert_eq!(page.versions.len(), 100);
    assert_eq!(page.next, Some(2));
    assert_eq!(
        read_page(&c, "me", page.next).unwrap().versions[0].revision,
        1
    );

    c.execute(
        "INSERT INTO user_model_routing_profiles VALUES('me',101,?1,?1)",
        params![AT],
    )
    .unwrap();
    c.execute("INSERT INTO user_model_routes(id,user_id,agent_key,app_type,requested_model,target_share_id,strategy,created_at,updated_at)
        VALUES('rule','me','codex','codex','model','old','balanced',?1,?1)", params![AT]).unwrap();
    c.execute(
        "INSERT INTO user_model_route_candidates VALUES('backup','rule','other',1,?1,?1)",
        params![AT],
    )
    .unwrap();
    c.execute(
        "UPDATE user_model_route_events SET routes_json=?1 WHERE revision=101",
        params![format!("[]{}", " ".repeat(PAGE_BYTES as usize))],
    )
    .unwrap();
    let changes = move_targets::redirect(&c, "me", &[("old".into(), "new".into())].into()).unwrap();
    assert_eq!(changes.routes, 1);
    let page = read_page(&c, "me", None).unwrap();
    assert_eq!(page.next, Some(102));
    let rules = &page.versions[0].rules;
    assert!(rules.routes.is_empty());
    let codex = rules
        .agent_layers
        .iter()
        .find(|l| l.agent_key == "codex")
        .unwrap();
    assert_eq!(
        serde_json::to_value(&codex.routes).unwrap(),
        json!([{
            "appType":"codex","requestedModel":"model","targetShareId":"new","candidates":["other"],"strategy":"balanced"
        }])
    );
    let page = read_page(&c, "me", page.next).unwrap();
    assert_eq!(page.next, Some(101));
    let page = read_page(&c, "me", page.next).unwrap();
    assert_eq!(page.versions.len(), 98);
    assert_eq!(page.versions.last().unwrap().revision, 3);
    assert_eq!(page.next, None);
}

#[tokio::test]
async fn priority_and_expiring_round_trip_through_saved_history() {
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = proxy_test_config("routing-history-strategy");
    config.database.path = dir.path().join("router.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    let state = proxy_test_state(&config, Default::default());
    let store = &state.store;
    let email = "owner@example.com";
    insert_installation(store, "inst").await;
    for id in ["first", "second", "third"] {
        insert_share(store, "inst", id, id, "active").await;
    }
    insert_test_login_challenge(store, &config, email, "inst", "123456", chrono::Utc::now()).await;
    let session = store
        .verify_client_web_email_code(
            &config,
            ClientWebVerifyEmailCodeRequest {
                email: email.into(),
                installation_id: "inst".into(),
                code: "123456".into(),
            },
        )
        .await
        .unwrap();
    let app = crate::api::router(state.clone());
    let history = async || {
        let request = Request::get("/v1/me/model-routing/history")
            .header(header::HOST, &config.tunnel_domain)
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", session.access_token),
            )
            .extension(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 8192).await.unwrap();
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    let save = async |revision, rules: &Value| {
        store
            .replace_user_model_routing_layers(
                &config,
                email,
                revision,
                serde_json::from_value(rules["routes"].clone()).unwrap(),
                serde_json::from_value(rules["agentLayers"].clone()).unwrap(),
                &Default::default(),
            )
            .await
            .unwrap()
    };
    let priority = json!({"routes": [{
        "appType":"codex", "requestedModel":"*", "targetShareId":"first", "candidates":["third","second"]
    }], "agentLayers":[]});
    let mut expiring = priority.clone();
    expiring["routes"][0]["strategy"] = json!("expiring");
    let reordered = json!({"routes": [{
        "appType":"codex", "requestedModel":"*", "targetShareId":"second", "candidates":["first","third"]
    }], "agentLayers":[]});
    let inputs = [priority, expiring, reordered];
    for (i, input) in inputs.iter().enumerate() {
        assert_eq!(save(i as u64, input).await.revision, i as u64 + 1);
    }
    let page = history().await;
    let versions = page["versions"].as_array().unwrap();
    assert_eq!(versions.len(), inputs.len());
    for (i, (version, input)) in versions.iter().rev().zip(&inputs).enumerate() {
        assert_eq!(version["revision"], i + 1);
        assert_eq!(version["routes"], input["routes"]);
        assert_eq!(version["agentLayers"], input["agentLayers"]);
    }

    let restored = save(3, &versions[1]).await;
    assert_eq!(restored.revision, 4);
    assert_eq!(restored.routes[0].strategy, ModelRouteStrategy::Expiring);
    let page = history().await;
    let latest = &page["versions"][0];
    assert_eq!(latest["revision"], 4);
    assert_eq!(latest["routes"], versions[1]["routes"]);
    assert_eq!(latest["agentLayers"], versions[1]["agentLayers"]);
}

#[tokio::test]
async fn only_the_session_owner_can_read_even_for_admins_without_taking_the_writer() {
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = proxy_test_config("routing-history");
    config.database.path = dir.path().join("router.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.admin_emails.insert("admin@example.test".into());
    let state = proxy_test_state(&config, Default::default());
    {
        let c = state.store.conn.lock().await;
        for actor in ["admin", "other"] {
            let session = test_session(&c, actor);
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                params![hash_token(actor), session.session_id],
            )
            .unwrap();
        }
        insert(&c, "admin", 1, LEGACY);
        insert(
            &c,
            "admin",
            2,
            r#"[{"shareName":"private","email":"admin@example.test"}]"#,
        );
        insert(&c, "other", 1, "[]");
    }
    let api_key = state
        .store
        .reset_default_api_token("admin@example.test")
        .await
        .unwrap()
        .api_token;
    let app = crate::api::router(state.clone());
    let fetch = async |token: &str, query: &str| {
        let mut req = Request::get(format!("/v1/me/model-routing/history{query}"))
            .header(header::HOST, &config.tunnel_domain)
            .extension(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()));
        if !token.is_empty() {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        app.clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
    };
    for token in ["", "invalid", &api_key] {
        assert_eq!(fetch(token, "").await.status(), StatusCode::UNAUTHORIZED);
    }
    for query in [
        "?userId=other",
        "?email=other",
        "?limit=1",
        "?before=0",
        "?before=-1",
        "?before=",
        "?before=x",
        "?before=1&before=2",
        "?before=9223372036854775808",
    ] {
        assert_eq!(
            fetch("admin", query).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    let _writer = state.store.conn.lock().await;
    for (token, expected) in [("admin", LEGACY), ("other", "[]")] {
        let response =
            tokio::time::timeout(std::time::Duration::from_secs(5), fetch(token, "?before=3"))
                .await
                .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = to_bytes(response.into_body(), 8192).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "versions":[{"revision":1,"createdAt":AT,"routes":serde_json::from_str::<Value>(expected).unwrap(),"agentLayers":[]}],
                "next":null
            })
        );
    }
}
