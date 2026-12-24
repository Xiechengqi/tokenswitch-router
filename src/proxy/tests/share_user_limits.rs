use super::*;
use crate::db::params;
use serde_json::{Value, json};
use tower::ServiceExt;

#[tokio::test]
async fn share_value_public_quota_matches_before_masking_and_hides_private_details() {
    let config = proxy_test_config("share-public-quota");
    let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
    let now = Utc::now().timestamp_millis();
    let (start, end) = (now - 60_000, now + 3_600_000);
    let usd_grant = |email: &str| {
        json!({
            "email":email,
            "policy":{"tokenPeriod":"accountReset","valueQuota":{
                "limitUsdMicros":"2000000","tariffPolicyId":"api-equivalent-v1"
            }},
            "valueMetering":{"quotaPolicyEpoch":"new","valueMeteredFromMs":0,
                "effectiveFromMs":0,"pricingRevision":"private-revision"},
            "accountQuotaCycle":{"streamIncarnation":"stream","sourceRef":"ref","sourceEpoch":1,
                "bucketId":"weekly","cycleId":"current","cycleSequence":2,"cycleRevision":1,
                "startsAtMs":start,"endsAtMs":end,"basis":"publicAnnouncement",
                "observedAtMs":now,"eventId":"event"}
        })
    };
    let grants = json!({
        "alice@example.test":usd_grant("alice@example.test"),
        "anne@example.test":usd_grant("anne@example.test"),
        "other@example.test":{"email":"other@example.test","policy":{"tokenLimit":500}},
        "zero@example.test":usd_grant("zero@example.test"),
    });
    {
        let conn = state.store.conn.lock().await;
        let actor = crate::market_finance_auth::test_session(&conn, "alice");
        conn.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            params![crate::store::hash_token("alice-token"), actor.session_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO installations(id,public_key,platform,app_version,owner_email,owner_verified_at,
             created_at,last_seen_at,client_activated_at,control_secret_b64)
             VALUES('inst','public','linux','1','owner@example.test',?1,?1,?1,?1,'test-secret')",
            params![Utc::now().to_rfc3339()],
        ).unwrap();
        conn.execute(
            "INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,
             app_type,token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at,user_grants_json)
             VALUES('usd','pool','inst','usd','owner@example.test','codex',-1,0,0,'active',?1,'2099-01-01T00:00:00Z',?1,?2)",
            params![Utc::now().to_rfc3339(), grants.to_string()],
        ).unwrap();
        for (email, cycle, observed, offset, synced) in [
            (
                "alice@example.test",
                "current",
                1_000_000_000_000_u64,
                250_000_000_000_u64,
                now,
            ),
            ("anne@example.test", "previous", 250_000_000_000, 0, now),
            ("zero@example.test", "current", 0, 0, now - 300_000),
        ] {
            let window = format!("account:ref:1:weekly:{cycle}");
            let report = json!({
                "email":email,"policyEpoch":"new","windowId":window,
                "windowStartsAtMs":start,"resetsAtMs":end,"meteredFromMs":0,
                "activePricingRevision":"private-revision","usagePricingRevisionsDigest":"digest",
                "usageWatermark":3,"limitUsdMicros":"2000000","usedPicos":(observed + offset).to_string(),
                "observedPicos":observed.to_string(),"manualOffsetPicos":offset.to_string(),"pendingRiskPicos":"5",
                "meteringStatus":"observed","syncedAtMs":synced,"unpricedModels":["private-model"]
            });
            conn.execute(
                "INSERT INTO share_value_quota_projections VALUES('inst','usd',?1,'new',?2,3,?3,?4)",
                params![email, window, report.to_string(), synced],
            ).unwrap();
        }
    }
    let app = crate::api::router(state);
    let get = |path: &str, token: Option<&str>| {
        let mut req = Request::builder()
            .uri(format!("/v1/shares/usd/{path}"))
            .header("host", "router.test")
            .extension(ConnectInfo(SocketAddr::from((Ipv4Addr::LOCALHOST, 12999))));
        if let Some(token) = token {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        app.clone().oneshot(req.body(Body::empty()).unwrap())
    };
    for token in [None, Some("alice-token")] {
        let response = get("user-limit-status", token).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let rows = body["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[0]["email"],
            if token.is_some() {
                "alice@example.test"
            } else {
                "a***e@example.test"
            }
        );
        assert_eq!(rows[1]["email"], "a***e@example.test");
        assert_eq!(rows[0]["tokenPeriod"], "accountReset");
        assert_eq!(
            rows[0]["resetsAt"],
            chrono::DateTime::from_timestamp_millis(end)
                .unwrap()
                .to_rfc3339()
        );
        assert_eq!(
            rows[0]["valueQuota"],
            json!({
                "limitUsdMicros":"2000000","usedPicos":"1250000000000","stale":false
            })
        );
        assert_eq!(
            rows[1]["valueQuota"],
            json!({"limitUsdMicros":"2000000","stale":false})
        );
        assert_eq!(rows[2]["tokenLimit"], 500);
        assert!(rows[2].get("valueQuota").is_none());
        assert_eq!(
            rows[3]["valueQuota"],
            json!({"limitUsdMicros":"2000000","usedPicos":"0","stale":true})
        );
        assert!(!body.to_string().contains("private-"));
        assert!(!body.to_string().contains("anne@example.test"));
    }
    // An unknown token bypasses the debug build's implicit dev session.
    for path in [
        "user-usage-breakdown",
        "value-quota-status",
        "value-quota-breakdown?email=alice%40example.test",
    ] {
        assert_eq!(
            get(path, Some("no-session")).await.unwrap().status(),
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
    assert_eq!(
        get(
            "user-usage-breakdown?email=anne%40example.test",
            Some("alice-token")
        )
        .await
        .unwrap()
        .status(),
        StatusCode::FORBIDDEN
    );
}
