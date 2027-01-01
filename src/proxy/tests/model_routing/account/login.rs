use super::*;
use crate::share_daily::outage;

const PRIVATE: &str = r#"{"error":{"code":"invalid_api_key","message":"provider private-account-id requires login"}}"#;
const PATH: &str = "/v1/responses";

async fn login_fixture(
    status: StatusCode,
    headers: &[(&'static str, &'static str)],
    body: &'static str,
) -> QueueFixture {
    let mut h = HeaderMap::new();
    for (name, value) in [
        ("content-type", "application/json"),
        ("www-authenticate", RAW),
        ("x-tokenswitch-upstream-sent", "1"),
        ("x-private-provider", RAW),
        ("retry-after", "300"),
        ("x-should-retry", "true"),
    ]
    .into_iter()
    .chain(headers.iter().copied())
    {
        h.insert(name, HeaderValue::from_static(value));
    }
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = status;
    let f = QueueFixture::with_responses([true; 6], statuses, h, body, Some("{}")).await;
    enable_outage(&f).await;
    run(
        &f,
        "UPDATE share_daily_subscriptions SET overflow_account=1;
        INSERT INTO share_daily_outages VALUES('queue-0',1,NULL,'requests_failing')",
    )
    .await;
    f
}

async fn unauthorized() -> QueueFixture {
    login_fixture(StatusCode::UNAUTHORIZED, &[], PRIVATE).await
}

async fn client_report(f: &QueueFixture) {
    run(
        f,
        r#"UPDATE shares SET bindings_json='{"codex":"fixture-provider"}',
        app_runtimes_json='{"codex":{"app":"codex","kind":"official","health":{
        "healthy":false,"requests":1,"successes":0,"failures":1,"lastStatusCode":401}}}'
        WHERE share_id='queue-0'"#,
    )
    .await;
}

#[tokio::test]
async fn one_purchase_for_a_401_then_the_next_request_uses_the_recovered_share() {
    let f = unauthorized().await;
    // The seller came back online with a signed-out account.
    run(&f, "UPDATE share_daily_outages SET reason='share_offline'").await;
    fund(&f).await;
    let r = direct_attempt(&f, &f.token).await;
    assert_eq!(r.status(), 401);
    // Recovery after the refusal does not cancel this one purchase.
    run(&f, "UPDATE share_daily_outages SET ended_ms=2").await;
    let r = finish(&f, r).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-tokenswitch-billing"], "token-market");
    assert_eq!(overflow::finish(&f.state, PEER, r).await.status(), 200);
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
    assert_eq!(r.status(), 200);
    assert!(!r.headers().contains_key("x-tokenswitch-billing"));
    assert_eq!(f.counts()[0], 2);
    assert_eq!(orders(&f).await, 1);
}

#[tokio::test]
async fn a_login_purchase_rechecks_the_consent_and_key_under_the_order_lock() {
    for sql in [
        "UPDATE share_daily_subscriptions SET overflow_account=0",
        "UPDATE token_market_keys SET paused=1",
    ] {
        let f = unauthorized().await;
        fund(&f).await;
        let r = direct_attempt(&f, &f.token).await;
        run(&f, sql).await;
        assert!(!finish(&f, r).await.status().is_success());
        assert_eq!(orders(&f).await, 0);
    }
}

#[tokio::test]
async fn gateway_tries_the_backup_and_does_not_trip_the_breaker_for_a_purchase() {
    let f = unauthorized().await;
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    assert_eq!(orders(&f).await, 0);
    assert!(
        !f.state
            .store
            .route_breakers
            .is_open(&f.target_scope().await, ID)
    );
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    let r = f.request().await;
    assert_eq!(r.status(), 503);
    assert!(
        !f.state
            .store
            .route_breakers
            .is_open(&f.target_scope().await, ID)
    );
}

#[tokio::test]
async fn only_an_unauthorized_cooldown_with_a_remembered_401_can_replace_the_refusal() {
    let f = unauthorized().await;
    fund(&f).await;
    let ip = "127.0.0.1";
    let raw = Bytes::from_static(br#"{"input":"fixture","model":"fixture-model"}"#);
    let mut req = Request::builder()
        .method("POST")
        .uri(PATH)
        .header("x-api-key", &f.token)
        .header("content-type", "application/json")
        .body(Body::empty())
        .unwrap();
    BodyContext::attach(&mut req, PEER);
    let actor = authenticate_user_model_request(&f.state, req.headers(), ip, PATH, false)
        .await
        .unwrap();
    req.extensions_mut().insert(actor);
    let (parts, _) = req.into_parts();
    outage::watch_test_buyer(ID, "cooldown");
    for (status, reason) in [
        (502, "unauthorized"),
        (401, "failure"),
        (401, "unauthorized"),
    ] {
        outage::observe(ID, Some("cooldown"), status, None, None, false);
        let binding = overflow::binding(&f.state, ID).await.unwrap();
        let r =
            overflow::unavailable(&f.state, &parts, raw.clone(), ip, binding, Some(reason)).await;
        if status == 401 && reason == "unauthorized" {
            assert_eq!(finish(&f, r.unwrap()).await.status(), 200);
        } else {
            assert!(r.is_none());
        }
    }
    assert_eq!(orders(&f).await, 1);
    assert_eq!(f.counts()[0], 0);
}

#[tokio::test]
async fn buyer_key_identity_abuse_and_ingress_failures_keep_their_own_responses() {
    let f = unauthorized().await;
    let r = call_with_key(&f, ID, PATH, Some("ccrt_unknown")).await;
    assert_eq!(r.status(), 401);
    assert_eq!(r.headers()["x-tokenswitch-error-code"], "api_key_invalid");
    let raw = axum::body::to_bytes(r.into_body(), 8192).await.unwrap();
    assert!(
        std::str::from_utf8(&raw)
            .unwrap()
            .contains("This API key is not valid.")
    );
    assert_eq!(f.counts()[0], 0);
    for (headers, status) in [
        (
            vec![(
                "x-tokenswitch-error-code",
                "tokenswitch_user_identity_required",
            )],
            401,
        ),
        (
            vec![
                ("x-tokenswitch-error-code", "tokenswitch_share_client_abuse"),
                ("x-tokenswitch-error-scope", "share"),
                ("x-tokenswitch-abuse-reason", "share_policy_abuse"),
            ],
            401,
        ),
        (
            vec![(
                crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER,
                "invalid_signature",
            )],
            502,
        ),
    ] {
        let f = login_fixture(StatusCode::UNAUTHORIZED, &headers, PRIVATE).await;
        let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
        assert_eq!(r.status(), status);
        if status == 401 {
            assert_eq!(r.headers()["x-tokenswitch-error-code"], headers[0].1);
            assert_eq!(
                axum::body::to_bytes(r.into_body(), 8192).await.unwrap(),
                PRIVATE
            );
        }
        assert_eq!(orders(&f).await, 0);
    }
}

#[tokio::test]
async fn forbidden_needs_a_current_client_report_even_when_an_outage_is_open() {
    let f = login_fixture(StatusCode::FORBIDDEN, &[], PRIVATE).await;
    let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
    assert_eq!(r.status(), 403);
    assert_eq!(
        axum::body::to_bytes(r.into_body(), 8192).await.unwrap(),
        PRIVATE
    );
    client_report(&f).await;
    fund(&f).await;
    assert_eq!(
        finish(&f, direct_attempt(&f, &f.token).await)
            .await
            .status(),
        200
    );
    assert_eq!(orders(&f).await, 1);
}

#[tokio::test]
async fn forbidden_model_moderation_tools_and_buyer_quota_never_become_account_failures() {
    for (code, body) in [
        (None, r#"{"error":{"code":"model_not_found"}}"#),
        (None, r#"{"error":{"code":"content_policy_violation"}}"#),
        (Some("SHARE_CAPABILITY_DISABLED"), PRIVATE),
        (Some("value_quota_exhausted"), PRIVATE),
        (Some("tokenswitch_user_quota_exceeded"), PRIVATE),
    ] {
        let headers = code.map(|v| ("x-tokenswitch-error-code", v));
        let f = login_fixture(StatusCode::FORBIDDEN, headers.as_slice(), body).await;
        client_report(&f).await;
        let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
        assert_eq!(r.status(), 403);
        if let Some(code) = code {
            assert_eq!(r.headers()["x-tokenswitch-error-code"], code);
        } else {
            assert_eq!(
                axum::body::to_bytes(r.into_body(), 8192).await.unwrap(),
                body
            );
        }
        assert_eq!(orders(&f).await, 0);
    }
}

async fn unavailable_message(r: Response, interrupted: bool) -> Value {
    assert_eq!(r.status(), 503);
    let h = r.headers();
    assert_eq!(h["x-tokenswitch-error-code"], "share_account_unavailable");
    assert!(!h.contains_key(header::WWW_AUTHENTICATE));
    assert!(!format!("{h:?}").contains(RAW));
    if interrupted {
        assert_eq!(h["x-should-retry"], "false");
        assert!(!h.contains_key(header::RETRY_AFTER));
    } else {
        assert_eq!(h[header::RETRY_AFTER], "5");
        assert!(!h.contains_key("x-should-retry"));
    }
    let raw = axum::body::to_bytes(r.into_body(), 8192).await.unwrap();
    let v: Value = serde_json::from_slice(&raw).unwrap();
    for s in [
        RAW,
        "fixture-provider",
        "invalid_api_key",
        "requires login",
        "登录失效",
    ] {
        assert!(!v.to_string().contains(s));
    }
    assert_eq!(v["code"], "share_account_unavailable");
    assert!(
        v["details"]["url"]
            .as_str()
            .unwrap()
            .contains("/share-market/?view=mine")
    );
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("卖家账号暂时不可用，你的 Key 和设置没问题"));
    assert!(msg.contains("Your key and settings are fine."));
    v
}

#[tokio::test]
async fn before_confirmation_a_subscriber_gets_short_retry_advice_without_an_order() {
    let f = unauthorized().await;
    run(&f, "DELETE FROM share_daily_outages").await;
    let v = unavailable_message(call_with_key(&f, ID, PATH, Some(&f.token)).await, false).await;
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("停用期间按时长退款")
    );
    assert!(!v["message"].as_str().unwrap().contains("打开"));
    assert_eq!(orders(&f).await, 0);
}

async fn protocol_attempt(f: &QueueFixture, path: &str, socket: bool) -> Response {
    let mut req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"model":"fixture-model","input":"fixture"}"#))
        .unwrap();
    let ctx = BodyContext::attach(&mut req, PEER);
    if socket {
        req.extensions_mut().insert(responses_ws::Turn::first());
    }
    let (parts, body) = req.into_parts();
    assert!(
        read_proxy_request_body(&f.state, &ctx, &parts.headers, body, path, "direct")
            .await
            .is_ok()
    );
    let buyer: String = f
        .state
        .store
        .conn
        .lock()
        .await
        .query_row(
            "SELECT buyer_user_id FROM share_daily_subscriptions",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let r = (
        StatusCode::UNAUTHORIZED,
        [
            ("x-tokenswitch-error-code", "tokenswitch_auth_error"),
            ("www-authenticate", RAW),
        ],
        PRIVATE,
    )
        .into_response();
    overflow::client(
        &f.state,
        &parts,
        r,
        (Some(ID), Some(&buyer), Some("owner@example.com")),
        true,
    )
    .await
}

#[tokio::test]
async fn account_errors_and_purchase_failures_keep_each_protocol_and_the_settings_link() {
    for path in [
        PATH,
        "/v1/messages",
        "/v1beta/models/gemini:generateContent",
    ] {
        let f = unauthorized().await;
        for (sql, why) in [
            ("UPDATE share_daily_subscriptions SET overflow_account=0","打开「按量继续」，程序就不会停"),
            ("UPDATE share_daily_subscriptions SET overflow_account=1","钱包余额不足"),
            ("INSERT INTO token_market_daily SELECT 'key',id,'source','test',unixepoch()/86400,unixepoch()/86400,
                1,1,0,0,0,1,0,0,0,limit_units,0,0,0,0 FROM token_market_keys","每日上限"),
        ] {
            run(&f,sql).await;
            if why == "每日上限" { fund(&f).await; }
            let r = protocol_attempt(&f,path,false).await;
            let r = if why.starts_with("打开") {
                assert!(r.extensions().get::<overflow::Pending>().is_none());
                refusals::finish(&f.state,PEER,r).await
            } else { finish(&f,r).await };
            let v = unavailable_message(r,true).await;
            let msg = v["message"].as_str().unwrap();
            assert!(msg.contains(why) && msg.contains("?view=mine&daily=sub&adjust=overflow"),"{msg}");
            assert_eq!(msg.contains("Turn on pay-as-you-go"),why.starts_with("打开"));
            match path {
                PATH => assert_eq!(v["error"]["code"],"share_account_unavailable"),
                "/v1/messages" => assert_eq!(v["error"]["type"],"overloaded_error"),
                _ => assert_eq!(v["error"]["status"],"UNAVAILABLE"),
            }
        }
        assert_eq!(orders(&f).await, 0);
    }
    let f = unauthorized().await;
    run(&f, r#"INSERT INTO token_market_products VALUES('fixture-model','gpt-6.3-astra',1,'{"codex_oauth":100000}',1)"#).await;
    // The fixture product speaks Responses. Replay its actual market
    // refusal through the final formatter for each buyer protocol.
    let mut declined = overflow::finish(&f.state, PEER, direct_attempt(&f, &f.token).await).await;
    let stopped = declined
        .extensions_mut()
        .remove::<overflow::Stopped>()
        .unwrap();
    for path in [
        PATH,
        "/v1/messages",
        "/v1beta/models/gemini:generateContent",
    ] {
        let mut r = protocol_attempt(&f, path, false).await;
        assert!(r.extensions_mut().remove::<overflow::Pending>().is_some());
        r.extensions_mut().insert(stopped);
        let v = unavailable_message(refusals::finish(&f.state, PEER, r).await, true).await;
        let message = v["message"].as_str().unwrap();
        assert!(message.contains("没有可用的供应") && message.contains("adjust=overflow"));
    }
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn excluded_buyers_and_endpoints_get_an_explanation_without_paying() {
    let f = unauthorized().await;
    let capped = subscription_key(&f, true).await;
    unavailable_message(call_with_key(&f, ID, PATH, Some(&capped)).await, true).await;
    for (path, socket) in [
        ("/v1/images/generations", false),
        ("/v1/messages/count_tokens", false),
        (PATH, true),
    ] {
        let r = protocol_attempt(&f, path, socket).await;
        assert!(r.extensions().get::<overflow::Pending>().is_none());
        unavailable_message(refusals::finish(&f.state, PEER, r).await, true).await;
    }
    for update in [
        "whole=1",
        "whole=0,kind='trial',trial_ends_ms=unixepoch()*1000+60000",
    ] {
        run(
            &f,
            &format!("UPDATE share_daily_subscriptions SET {update}"),
        )
        .await;
        let v = unavailable_message(call_with_key(&f, ID, PATH, Some(&f.token)).await, true).await;
        assert!(!v["message"].as_str().unwrap().contains("退款"));
        assert!(!v["message"].as_str().unwrap().contains("refunded"));
    }
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn owner_and_invited_caller_keep_the_original_diagnostics() {
    let f = unauthorized().await;
    run(&f, "UPDATE share_daily_subscriptions SET status='ended'").await;
    for owner in [true, false] {
        if !owner {
            run(
                &f,
                r#"UPDATE shares SET owner_email='seller@example.org',
                user_grants_json='{"owner@example.com":{"email":"owner@example.com","role":"shareto"}}'"#,
            )
            .await;
        }
        let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
        assert_eq!(r.status(), 401);
        assert_eq!(r.headers()["x-private-provider"], RAW);
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 8192).await.unwrap(),
            PRIVATE
        );
    }
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn gateway_summary_names_the_seller_failure_without_a_401() {
    let f = unauthorized().await;
    run(
        &f,
        "UPDATE share_daily_subscriptions SET overflow_account=0",
    )
    .await;
    let mut r = direct_attempt(&f, &f.token).await;
    let mut reasons = HashMap::new();
    refusals::note(&mut reasons, ID, &r);
    let actor = f
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    let (parts, _) = Request::builder()
        .uri(PATH)
        .method("POST")
        .body(Body::empty())
        .unwrap()
        .into_parts();
    r = refusals::tag(
        StatusCode::SERVICE_UNAVAILABLE.into_response(),
        &parts,
        ("queue-1", &actor.id, "owner@example.com"),
        refusals::Cause::Offline(false),
    );
    let trace =
        [(ID, 401), ("queue-1", 503)].map(|(id, status)| crate::models::ModelRouteAttempt {
            target_share_id: id.into(),
            answer_model: None,
            position: 0,
            outcome: "response",
            reason: None,
            status_code: Some(status),
            retries: None,
            duration_ms: 0,
        });
    refusals::summarize(&mut r, &trace, &reasons, None);
    let r = refusals::finish(&f.state, PEER, r).await;
    let raw = axum::body::to_bytes(r.into_body(), 8192).await.unwrap();
    let msg = std::str::from_utf8(&raw).unwrap();
    assert!(msg.contains("queue-0 卖家账号不可用") && !msg.contains("401"));
}

#[tokio::test]
async fn public_503_preserves_the_original_attempt_metrics_log_and_snapshot() {
    for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
        let mut f = login_fixture(status, &[], PRIVATE).await;
        if status == StatusCode::FORBIDDEN {
            client_report(&f).await;
        }
        run(
            &f,
            "UPDATE share_daily_subscriptions SET overflow_account=0",
        )
        .await;
        let mut config = f.config.metrics.clone();
        config.enabled = true;
        let metrics = crate::metrics::MetricsRegistry::new(config);
        f.state.metrics = metrics.clone();
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        unavailable_message(f.request().await, true).await;
        assert_eq!(
            f.quota_attempts().await[0].status_code,
            Some(status.as_u16())
        );
        let store = &f.state.store;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let original: bool = store
                    .conn
                    .lock()
                    .await
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM share_request_error_snapshots
                     WHERE share_id=?1 AND status_code=?2 AND body_text=?3)",
                        params![ID, status.as_u16(), PRIVATE],
                        |r| r.get(0),
                    )
                    .unwrap();
                if original
                    && f.state
                        .recent_traffic
                        .snapshot()
                        .await
                        .events
                        .iter()
                        .any(|e| e.status_code == Some(status.as_u16()))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        // The attempt's metric is written after its response is dropped.
        tokio::time::timeout(Duration::from_secs(3), async {
            while metrics.llm_inflight() > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        metrics.project_once(store, &mut None).await.unwrap();
        let counts = metrics.store().llm_snapshot(300).await.unwrap().service;
        // The original 401/403 without a cause counts as unknown; the buyer's
        // 503 would have counted as a failure.
        assert_eq!((counts.succeeded, counts.failed, counts.unknown), (0, 0, 1));
    }
}
