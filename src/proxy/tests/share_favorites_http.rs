use super::*;
use serde_json::Value;

#[tokio::test]
async fn share_favorites_http_requires_a_session_and_round_trips() {
    let cfg = proxy_test_config("share-favorites-http");
    let state = proxy_test_state(&cfg, Arc::new(ProxyRegistry::default()));
    {
        let c = state.store.conn.lock().await;
        let actor = crate::market_finance_auth::test_session(&c, "fan");
        c.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            crate::db::params![
                base64::engine::general_purpose::STANDARD
                    .encode(Sha256::digest("fan-access-token")),
                actor.session_id
            ],
        )
        .unwrap();
        c.execute(
            "INSERT INTO shares (
                share_id, capacity_pool_id, installation_id, share_name, app_type, token_limit,
                tokens_used, requests_count, share_status, created_at, expires_at, updated_at
             ) VALUES ('fav-1', 'fav-1', 'inst', 'fav', 'proxy', 1000, 0, 0, 'active',
                       '2026-01-01T00:00:00Z', '2099-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
    }
    let app = crate::api::router(state.clone());
    let call = |method: &str, path: &str, auth: bool| {
        let mut req = Request::builder()
            .uri(path)
            .method(method)
            .header("host", "router.test")
            .extension(ConnectInfo("127.0.0.1:2323".parse::<SocketAddr>().unwrap()));
        if auth {
            req = req.header("authorization", "Bearer fan-access-token");
        }
        tower::ServiceExt::oneshot(app.clone(), req.body(Body::empty()).unwrap())
    };
    async fn ids(response: Response) -> Vec<String> {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        serde_json::from_value(body["shareIds"].clone()).unwrap()
    }

    let anonymous = call("GET", "/v1/me/share-favorites", false).await.unwrap();
    // Same answer as every other /v1/me route without a session.
    assert!(anonymous.status().is_client_error());
    assert!(
        ids(call("GET", "/v1/me/share-favorites", true).await.unwrap())
            .await
            .is_empty()
    );
    assert_eq!(
        ids(call("PUT", "/v1/me/share-favorites/fav-1", true)
            .await
            .unwrap())
        .await,
        vec!["fav-1"]
    );
    assert_eq!(
        call("PUT", "/v1/me/share-favorites/missing", true)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        ids(call("DELETE", "/v1/me/share-favorites/fav-1", true)
            .await
            .unwrap())
        .await
        .is_empty()
    );
}
