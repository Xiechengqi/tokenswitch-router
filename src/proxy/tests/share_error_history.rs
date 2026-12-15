use super::*;
use crate::db::params;
use serde_json::json;
use tower::ServiceExt;

async fn get(app: &axum::Router, actor: &str, path: &str, expected: StatusCode) -> Value {
    let req = Request::builder()
        .uri(format!("/v1/shares/{path}"))
        .header("host", "router.test")
        .header("authorization", format!("Bearer test-{actor}"))
        .extension(ConnectInfo(SocketAddr::from((Ipv4Addr::LOCALHOST, 12999))))
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), expected, "{actor} {path}");
    if !expected.is_success() {
        return Value::Null;
    }
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn share_error_history_roles_pagination_and_tenant_revocation() {
    let mut config = proxy_test_config("share-errors");
    config.router_owner_email = Some("router@example.test".into());
    config.admin_emails.insert("admin@example.test".into());
    let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
    let app = crate::api::router(state.clone());
    {
        let conn = state.store.conn.lock().await;
        for user in ["router", "admin", "owner", "buyer", "other"] {
            let session = crate::market_finance_auth::test_session(&conn, user);
            let hash = base64::engine::general_purpose::STANDARD
                .encode(Sha256::digest(format!("test-{user}")));
            conn.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                params![hash, session.session_id],
            )
            .unwrap();
        }
        let now = Utc::now().to_rfc3339();
        for id in ["one", "two"] {
            conn.execute("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,subdomain,app_type,token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
                VALUES(?1,'pool','install',?1,'owner@example.test',?1,'codex',-1,0,0,'active',?2,'2099-01-01T00:00:00Z',?2)",params![id,now]).unwrap();
        }
        conn.execute("INSERT INTO share_market_listings(id,share_id,installation_id,owner_user_id,owner_email,status,created_at,updated_at)
            VALUES('listing','one','install','owner','owner@example.test','active',?1,?1)",params![now]).unwrap();
        conn.execute("INSERT INTO share_market_seats(id,listing_id,position,status,token_limit,token_period_json,current_subscription_id,created_at,updated_at)
            VALUES('seat','listing',1,'occupied',100,'\"lifetime\"','sub',?1,?1)",params![now]).unwrap();
        conn.execute("INSERT INTO share_market_subscriptions(id,seat_id,listing_id,share_id,installation_id,entitlement_id,owner_user_id,owner_email,renter_user_id,renter_email,status,token_limit,token_period_json,offer_revision,created_at,updated_at,activated_at,service_started_at,required_app)
            VALUES('sub','seat','listing','one','install','ent','owner','owner@example.test','buyer','buyer@example.test','active_free',100,'\"lifetime\"',1,?1,?1,?1,?1,'codex')",params![now]).unwrap();
        // Tied timestamps, other callers, rare status only on a later page.
        for i in 0..24 {
            conn.execute("INSERT INTO share_request_error_snapshots(id,share_id,history_scope,captured_at,status_code,caller_email,body_text,body_capture_reason,path)
                SELECT ?1,share_id,error_history_scope,?2,?3,'alice@example.test','token=private','buffered','/v1/messages?key=private'
                FROM shares WHERE share_id='one'", params![format!("e{i:02}"),now,if i==0{529}else if i%2==0{429}else{503}]).unwrap();
        }
    }
    let legacy = get(&app, "router", "one/recent-errors", StatusCode::OK).await;
    assert_eq!(legacy["errors"].as_array().unwrap().len(), 3);
    for user in ["router", "admin", "owner", "buyer", "other", "anonymous"] {
        let page = get(&app, user, "one/recent-errors?view=auto", StatusCode::OK).await;
        let history = !matches!(user, "other" | "anonymous");
        assert_eq!(page["canViewErrorHistory"], history, "{user}");
        assert_eq!(
            page["errors"].as_array().unwrap().len(),
            if history { 10 } else { 3 }
        );
        assert_eq!(page["errors"][0]["id"], "e23");
        assert_eq!(
            page["errors"][0]["callerEmail"],
            if history && user != "buyer" {
                "alice@example.test"
            } else {
                "a***e@example.test"
            }
        );
        assert!(!page.to_string().contains("private"));
        if history {
            assert_eq!(page["availableStatusCodes"], json!([429, 503, 529]));
            assert_eq!(page["retentionDays"], 3);
        } else {
            for key in [
                "availableStatusCodes",
                "hasMore",
                "pageCursor",
                "nextCursor",
                "retentionDays",
            ] {
                assert!(page.get(key).is_none());
            }
            for query in [
                "view=history",
                "statusCode=503",
                "limit=1",
                "cursor=x",
                "view=auto&limit=50",
            ] {
                get(
                    &app,
                    user,
                    &format!("one/recent-errors?{query}"),
                    if user == "anonymous" {
                        StatusCode::UNAUTHORIZED
                    } else {
                        StatusCode::FORBIDDEN
                    },
                )
                .await;
            }
        }
    }
    let filtered = "one/recent-errors?view=history&statusCode=503&limit=5";
    let page = get(&app, "buyer", filtered, StatusCode::OK).await;
    let cursor = page["nextCursor"].as_str().unwrap();
    let next = format!("{filtered}&cursor={cursor}");
    let head = page["pageCursor"].as_str().unwrap();
    let old_scope: i64 = {
        let conn = state.store.conn.lock().await;
        conn.execute("INSERT INTO share_request_error_snapshots(id,share_id,history_scope,captured_at,status_code,body_text,body_capture_reason)
            SELECT 'new',share_id,error_history_scope,?1,503,'','empty_body' FROM shares WHERE share_id='one'",params![Utc::now().to_rfc3339()]).unwrap();
        conn.query_row(
            "SELECT error_history_scope FROM shares WHERE share_id='one'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let previous = get(
        &app,
        "buyer",
        &format!("{filtered}&cursor={head}"),
        StatusCode::OK,
    )
    .await;
    assert_eq!(previous["errors"], page["errors"]);
    let second = get(&app, "buyer", &next, StatusCode::OK).await;
    assert!(second.get("availableStatusCodes").is_none());
    let third = get(
        &app,
        "buyer",
        &format!(
            "{filtered}&cursor={}",
            second["nextCursor"].as_str().unwrap()
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(third["hasMore"], false);
    let ids = [&page, &second, &third]
        .into_iter()
        .flat_map(|p| p["errors"].as_array().unwrap())
        .map(|e| {
            assert_eq!(e["statusCode"], 503);
            e["id"].as_str().unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        (1..24)
            .rev()
            .step_by(2)
            .map(|i| format!("e{i:02}"))
            .collect::<Vec<_>>()
    );
    for query in [
        "cursor=oops",
        "statusCode=200",
        "statusCode=99",
        "limit=0",
        "limit=51",
    ] {
        get(
            &app,
            "owner",
            &format!("one/recent-errors?{query}"),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    get(
        &app,
        "owner",
        &next.replace("503", "429"),
        StatusCode::BAD_REQUEST,
    )
    .await;
    get(
        &app,
        "owner",
        &next.replace("one/", "two/"),
        StatusCode::BAD_REQUEST,
    )
    .await;
    get(
        &app,
        "buyer",
        "two/recent-errors?view=history",
        StatusCode::FORBIDDEN,
    )
    .await;
    get(
        &app,
        "admin",
        "missing/recent-errors",
        StatusCode::NOT_FOUND,
    )
    .await;
    for status in [
        "active_prepaid",
        "active_postpaid",
        "grant_pending",
        "billing_suspended",
        "revoke_pending",
        "released",
    ] {
        state
            .store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE share_market_subscriptions SET status=?1",
                params![status],
            )
            .unwrap();
        get(
            &app,
            "buyer",
            &next,
            if status.starts_with("active_") {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            },
        )
        .await;
    }
    {
        let conn = state.store.conn.lock().await;
        conn.execute("UPDATE share_market_subscriptions SET status='active_free',expires_at='2001-01-01T00:00:00Z'",[]).unwrap();
        conn.execute("UPDATE shares SET free_access=1 WHERE share_id='two'", [])
            .unwrap();
    }
    get(&app, "buyer", &next, StatusCode::FORBIDDEN).await;
    get(
        &app,
        "other",
        "two/recent-errors?view=history",
        StatusCode::FORBIDDEN,
    )
    .await;
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET owner_email='other@example.test' WHERE share_id='one'",
            [],
        )
        .unwrap();
    get(&app, "owner", &next, StatusCode::FORBIDDEN).await;
    get(&app, "other", &next, StatusCode::BAD_REQUEST).await;
    for actor in ["other", "anonymous"] {
        let clean = get(&app, actor, "one/recent-errors?view=auto", StatusCode::OK).await;
        assert_eq!(clean["errors"], json!([]));
    }
    let operator = get(
        &app,
        "admin",
        "one/recent-errors?view=history&limit=50",
        StatusCode::OK,
    )
    .await;
    assert_eq!(operator["errors"].as_array().unwrap().len(), 25);
    let conn = state.store.conn.lock().await;
    let new_scope: i64 = conn
        .query_row(
            "SELECT error_history_scope FROM shares WHERE share_id='one'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(old_scope, new_scope);
    drop(conn);
    let _ = std::fs::remove_file(config.database.path);
    let _ = std::fs::remove_file(config.metrics.db_path);
}
