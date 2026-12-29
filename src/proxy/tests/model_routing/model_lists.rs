use super::*;
use crate::db::params;
use serde_json::json;

async fn get(f: &QueueFixture, host: &str, key: &str, path: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .uri(path)
        .header(header::HOST, format!("{host}.{}", f.config.tunnel_domain))
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .body(Body::empty())
        .unwrap();
    let peer = ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345)));
    let state = State(f.state.clone());
    let response = if host == "api" {
        user_model_proxy_handler(state, peer, req).await
    } else {
        proxy_handler(state, peer, req).await
    };
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body))),
    )
}

#[tokio::test]
async fn model_list_requires_live_access_before_forwarding_or_disclosing_names() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let store = &f.state.store;
    let outsider = store
        .legacy_api_token("buyer@example.com")
        .await
        .unwrap()
        .api_token
        .unwrap();
    let buyer = store
        .ensure_user_by_email("buyer@example.com")
        .await
        .unwrap();
    let restricted = crate::store::share_keys::create(
        &*store.conn.lock().await,
        &buyer.id,
        crate::store::share_keys::Rules {
            name: "Other Share".into(),
            share_ids: vec!["queue-1".into()],
            daily_limit_picos: None,
            expires_ms: None,
        },
        Utc::now(),
        None,
    )
    .unwrap();
    for (i, token) in [&outsider, &outsider, &restricted, &outsider]
        .into_iter()
        .enumerate()
    {
        {
            let c = store.conn.lock().await;
            if i == 1 || i == 2 {
                let grants = json!({"buyer@example.com":{"email":"buyer@example.com",
                    "role":"shareto", "active":true, "policy":{"expiresAt":if i==1 {1i64} else {4102444800000i64}}}});
                c.execute(
                    "UPDATE shares SET user_grants_json=?1 WHERE share_id='queue-0'",
                    params![grants.to_string()],
                )
                .unwrap();
            } else if i == 3 {
                c.execute(
                    "UPDATE shares SET free_access=1 WHERE share_id='queue-0'",
                    [],
                )
                .unwrap();
                c.execute("INSERT INTO share_user_blocks(id,share_id,user_id,reason,created_ms) VALUES ('block','queue-0',?1,'test',1)",params![buyer.id]).unwrap();
            }
        }
        for path in ["/v1/models?limit=1000", "/v1/models/private-id"] {
            let (status, doc) = get(&f, "queue-0", token, path).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{i} {doc}");
            assert!(!doc.to_string().contains("fixture-only"));
            assert!(doc.get("data").is_none());
        }
    }
    assert!(f.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn gateway_uses_configured_apis_and_carries_the_choice_into_a_multibinding_share() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let store = &f.state.store;
    store.conn.lock().await.execute_batch(
        "UPDATE shares SET enabled_claude=1 WHERE share_id='queue-0';
         INSERT INTO share_bindings (share_id,app_type,provider_id) VALUES ('queue-0','claude','messages');"
    ).unwrap();
    let rule = |app: &str, id: &str| UserModelRouteInput {
        app_type: app.into(),
        requested_model: id.into(),
        target_share_id: "queue-0".into(),
        candidates: vec![],
        strategy: Default::default(),
    };
    for (revision, rules, name, claude) in [
        (
            1,
            vec![rule("claude", "messages-model")],
            "messages-model",
            true,
        ),
        (
            2,
            vec![
                rule("claude", "messages-model"),
                rule("codex", "responses-model"),
            ],
            "responses-model",
            false,
        ),
        (3, vec![rule("claude", "*")], "fixture-only", true),
    ] {
        store
            .replace_user_model_routing(
                &f.config,
                "owner@example.com",
                revision,
                rules,
                &HashSet::new(),
            )
            .await
            .unwrap();
        let (status, doc) = get(&f, "api", &f.token, "/v1/models?limit=1000").await;
        assert_eq!(status, StatusCode::OK, "{doc}");
        assert_eq!(doc["data"][0]["id"], name);
        assert_eq!(doc["has_more"] == false, claude);
        let (status, item) = get(&f, "api", &f.token, &format!("/v1/models/{name}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(item["id"], name);
    }
    assert_eq!(
        f.seen.lock().unwrap().as_slice(),
        &[
            (0, "/v1/models?app=claude".into(), false),
            (0, "/v1/models?app=claude".into(), false)
        ]
    );
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET enabled_codex=0 WHERE share_id='queue-0'",
            [],
        )
        .unwrap();
    let (status, doc) = get(&f, "queue-0", &f.token, "/v1/models?limit=1000").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(doc["data"][0]["type"], "model");
    let (status, doc) = get(&f, "queue-0", &f.token, "/v1/models?app=codex").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(doc["code"], "share_app_mismatch");
    assert!(f.state.proxy.inflight_by_share().await.is_empty());
}
