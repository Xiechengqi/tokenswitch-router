use super::*;
use serde_json::json;

const PATH: &str = "/v1/responses";
const RAW: &str = r#" { "error": {"code":"rate_limit_exceeded","message":"slow down"} } "#;
const ID: &str = "queue-0";
const OWNER: &str = "owner@example.com";

pub(super) fn promo(r: &Response) -> &str {
    assert_eq!(r.status(), 429);
    assert!(!r.headers().contains_key(header::RETRY_AFTER));
    let text = r.headers()[limit_reply::PROMO].to_str().unwrap();
    assert!(text.bytes().all(|c| (32..127).contains(&c)));
    assert!(
        text.len() <= 300 && !text.ends_with('.') && text.contains("://"),
        "{text}"
    );
    text
}

pub(super) async fn payload(r: Response) -> Value {
    serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 16384).await.unwrap()).unwrap()
}

async fn fixture(raw: impl Into<Bytes>, headers: HeaderMap) -> QueueFixture {
    QueueFixture::with_replies(
        [true; 6],
        [StatusCode::TOO_MANY_REQUESTS; 6],
        (headers, raw),
        (HeaderMap::new(), ""),
    )
    .await
}

#[tokio::test]
async fn paid_share_unknown_reset_links_to_the_only_usable_personal_alternative() {
    let f = fixture(RAW, HeaderMap::new()).await;
    enable_outage(&f).await;
    f.state.store.conn.lock().await.execute_batch(r#"
        UPDATE shares SET bindings_json='{"codex":"fixture-provider"}';
        UPDATE shares SET owner_email='someone@example.org',free_access=1 WHERE share_id='queue-1';
        UPDATE shares SET enabled_codex=0 WHERE share_id='queue-2';
        UPDATE shares SET app_runtimes_json='{"codex":{"app":"codex","kind":"official","quotaBlocked":true}}' WHERE share_id='queue-3';
        UPDATE shares SET app_runtimes_json='{"codex":{"app":"codex","kind":"official",
            "health":{"healthy":false,"requests":1,"successes":0,"failures":1,"lastStatusCode":401}}}' WHERE share_id='queue-4';
    "#).unwrap();
    let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
    let text = promo(&r);
    assert!(text.contains(ID) && text.contains("queue-5") && text.ends_with("/gateway/"));
    let body = payload(r).await;
    let e = &body["error"];
    assert_eq!(e["code"], "rate_limit_exceeded");
    assert_eq!(e["type"], "usage_limit_reached");
    assert!(e.get("resets_at").is_none());
    assert_eq!(body["details"]["upstreamMessage"], "slow down");
    let message = e["message"].as_str().unwrap();
    assert!(message.contains("上游没说什么时候恢复") && message.contains("你的 queue-5 现在可用"));
    assert_eq!(message.matches("://").count(), 1);
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    assert_eq!(account::orders(&f).await, 0);
}

#[tokio::test]
async fn another_supplier_is_never_offered_as_the_alternative() {
    let f = fixture(RAW, HeaderMap::new()).await;
    f.state.store.conn.lock().await.execute_batch(r#"
        UPDATE shares SET bindings_json='{"codex":"fixture-provider"}';
        UPDATE shares SET app_providers_json='{"codex":[{"id":"fixture-provider","app":"codex","name":"Grok","enabled":true,"providerType":"grok_oauth",
            "providerIdentity":{"schemaVersion":1,"familyId":"family.grok_oauth","category":"xai",
            "displayName":"Grok","catalogVersion":"1","revision":1}}]}' WHERE share_id!='queue-0';
    "#).unwrap();
    let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
    assert!(promo(&r).contains("focusId=queue-0"));
    assert!(!payload(r).await.to_string().contains("queue-1"));
}

#[tokio::test]
async fn upstream_reset_wins_and_the_official_ad_is_replaced() {
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("14400"));
    headers.insert(
        limit_reply::PROMO,
        HeaderValue::from_static("Upgrade your plan"),
    );
    let at = Utc::now().timestamp() + 7200;
    let v = json!({"error":{"code":"original","type":"usage_limit_reached","resets_at":at,
        "resets_in_seconds":10000,"plan_type":"plus","message":format!("secret-label seller@example.org {}", "慢".repeat(400))},
        "details":{"kept":42}});
    let f = fixture(v.to_string(), headers).await;
    f.state.store.conn.lock().await.execute_batch(r#"
        UPDATE shares SET owner_email='seller@example.org' WHERE share_id!='queue-0';
        UPDATE shares SET bindings_json='{"codex":"fixture-provider"}',
            app_runtimes_json='{"codex":{"app":"codex","kind":"official","accountLabel":"secret-label"}}'
            WHERE share_id='queue-0';"#).unwrap();
    let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
    let text = promo(&r);
    assert!(text.contains("focusId=queue-0") && !text.contains("Upgrade"));
    let body = payload(r).await;
    assert_eq!(body["error"]["code"], "original");
    assert_eq!(body["error"]["resets_at"], at);
    assert_eq!(body["error"]["resets_in_seconds"], 10000);
    assert_eq!(body["error"]["plan_type"], "plus");
    assert_eq!(body["details"]["kept"], 42);
    assert_eq!(
        body["details"]["upstreamMessage"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        300
    );
    for forbidden in ["secret-label", "seller@example.org", "queue-1", "现在可用"] {
        assert!(!body.to_string().contains(forbidden), "{body}");
    }
}

async fn finish(f: &QueueFixture, path: &str, buyer: &str, r: Response) -> Response {
    let (parts, _) = Request::builder()
        .method("POST")
        .uri(path)
        .body(Body::empty())
        .unwrap()
        .into_parts();
    let r = refusals::client(r, &parts, Some(ID), Some(buyer), Some(OWNER));
    let r = refusals::finish(&f.state, "127.0.0.1:12345".parse().unwrap(), r).await;
    limit_reply::finish(r, path, None).await
}

#[tokio::test]
async fn messages_chat_and_gemini_keep_upstream_envelopes() {
    let f = fixture(RAW, HeaderMap::new()).await;
    // No other Share of the caller's, so the link stays on this one.
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET owner_email='seller@example.org' WHERE share_id!='queue-0';",
        )
        .unwrap();
    for (path, body) in [
        (
            "/v1/messages",
            json!({"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}),
        ),
        (
            "/v1/chat/completions",
            json!({"error":{"code":"tpm","type":"rate_limit_error","message":"slow down"}}),
        ),
        (
            "/v1beta/models/gemini:generateContent",
            json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"slow down"}}),
        ),
    ] {
        let r = (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "7200")],
            axum::Json(&body),
        )
            .into_response();
        let r = finish(&f, path, "buyer", r).await;
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers()[header::RETRY_AFTER], "7200");
        assert!(!r.headers().contains_key(limit_reply::PROMO));
        let mut actual = payload(r).await;
        assert!(actual["error"]["message"].as_str().unwrap().contains("UTC"));
        assert_eq!(actual["details"]["upstreamMessage"], "slow down");
        assert!(
            actual["details"]["url"]
                .as_str()
                .unwrap()
                .contains("focusId=queue-0")
        );
        actual.as_object_mut().unwrap().remove("details");
        actual["error"]["message"] = body["error"]["message"].clone();
        assert_eq!(actual, body);
    }
}

#[tokio::test]
async fn short_busy_and_unsent_replies_are_byte_identical_even_with_router_headers() {
    let f = fixture(RAW, HeaderMap::new()).await;
    for (name, value) in [
        ("retry-after", "60"),
        ("retry-after", "1"),
        (
            "x-tokenswitch-error-code",
            "tokenswitch_user_concurrency_limit_exceeded",
        ),
        (
            "x-tokenswitch-error-code",
            "tokenswitch_provider_account_concurrency_limit_exceeded",
        ),
        ("x-tokenswitch-error-code", "value_quota_busy"),
        ("x-tokenswitch-upstream-sent", "0"),
    ] {
        let r = (
            StatusCode::TOO_MANY_REQUESTS,
            [(name, value), ("x-should-retry", "true")],
            RAW,
        )
            .into_response();
        let headers = r.headers().clone();
        let r = finish(&f, PATH, "buyer", r).await;
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers(), &headers);
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 8192).await.unwrap(),
            RAW
        );
    }
    assert_eq!(
        f.state
            .store
            .model_route_runtime
            .limit_hints
            .reads
            .load(AtomicOrdering::Relaxed),
        0
    );
}

#[tokio::test]
async fn a_thousand_refusals_share_one_lookup_but_never_the_upstream_body() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let at = Utc::now().timestamp() + 7200;
    let request = |i, path, buyer| {
        finish(
            &f,
            path,
            buyer,
            (
                StatusCode::TOO_MANY_REQUESTS,
                axum::Json(json!({"error":{"message":"slow down","code":i,"resets_at":at+i}})),
            )
                .into_response(),
        )
    };
    tokio::time::pause();
    for i in 0..1000 {
        let r = request(i, PATH, "buyer").await;
        promo(&r);
        let body = payload(r).await;
        assert_eq!(body["error"]["code"], i);
        assert_eq!(body["error"]["resets_at"], at + i);
    }
    let cache = &f.state.store.model_route_runtime.limit_hints;
    assert_eq!(cache.reads.load(AtomicOrdering::Relaxed), 1);
    request(0, PATH, "second").await;
    request(0, "/v1/chat/completions", "buyer").await;
    assert_eq!(cache.reads.load(AtomicOrdering::Relaxed), 3);
    tokio::time::advance(Duration::from_secs(31)).await;
    cache.sweep();
    request(0, PATH, "buyer").await;
    assert_eq!(cache.reads.load(AtomicOrdering::Relaxed), 4);
}

#[tokio::test]
async fn key_daily_limits_are_protocol_specific_and_use_unix_seconds() {
    let config = proxy_test_config("daily-limit");
    let at = (Utc::now().timestamp() + 7200) * 1000;
    for path in [
        PATH,
        "/responses",
        "/v1/responses/compact",
        "/responses/compact",
    ] {
        let r = KeyError::DailyLimit(at).response(&config, KeySite::Gateway, path);
        let r = limit_reply::finish(r, path, None).await;
        assert!(promo(&r).contains("/account/security/"));
        let body = payload(r).await;
        assert_eq!(body["error"]["code"], "api_key_daily_limit");
        assert_eq!(body["error"]["type"], "usage_limit_reached");
        assert_eq!(body["error"]["resets_at"], at / 1000);
        assert_eq!(body["details"]["resetAtMs"], at);
    }
}

#[tokio::test]
async fn seller_limit_keeps_the_providers_more_precise_reset_after_the_account_check() {
    let at = Utc::now().timestamp() + 7200;
    let f = fixture(
        json!({"error":{"code":"account_cap","type":"usage_limit_reached",
        "message":"slow down","resets_at":at,"plan_type":"plus"}})
        .to_string(),
        HeaderMap::new(),
    )
    .await;
    enable_outage(&f).await;
    let later = DateTime::from_timestamp(at + 900, 0).unwrap().to_rfc3339();
    f.state.store.conn.lock().await.execute(
        r#"UPDATE shares SET bindings_json='{"codex":"fixture-provider"}',app_runtimes_json=?1 WHERE share_id='queue-0'"#,
        crate::db::params![json!({"codex":{"app":"codex","kind":"official","quotaBlocked":true,
            "quota":{"status":"ok","blockedUntil":later}}}).to_string()]).unwrap();
    let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
    assert!(promo(&r).contains(ID));
    let body = payload(r).await;
    assert_eq!(body["code"], overflow::ACCOUNT);
    assert_eq!(body["error"]["code"], "account_cap");
    assert_eq!(body["error"]["type"], "usage_limit_reached");
    assert_eq!(body["error"]["plan_type"], "plus");
    assert_eq!(body["error"]["resets_at"], at);
    assert_eq!(body["details"]["resetsAt"], at * 1000);
    assert_eq!(body["details"]["upstreamMessage"], "slow down");
    assert_eq!(account::orders(&f).await, 0);
}

#[test]
fn reset_formats_and_first_socket_event_preserve_short_retries() {
    let config = proxy_test_config("limit-event");
    let now = Utc::now().timestamp() * 1000;
    let at = now + 7_200_000;
    for body in [
        json!({"error":{"resetsAt":at}}),
        json!({"details":{"resetsAt":DateTime::from_timestamp_millis(at).unwrap().to_rfc3339()}}),
        json!({"error":{"resets_in_seconds":7200}}),
    ] {
        assert_eq!(limit_reply::reset_ms(&body, now), Some(at));
    }
    let mut event = json!({"type":"error", "status":429, "error":{"message":"slow down"},
        "headers":{"Retry-After":"60","x-codex-promo-message":"Upgrade now"}});
    assert!(limit_reply::first_event(&event.to_string(), &config).is_none());
    event["headers"]["Retry-After"] = json!("7200");
    let updated = limit_reply::first_event(&event.to_string(), &config).unwrap();
    let v: Value = serde_json::from_str(&updated).unwrap();
    assert_eq!(v["error"]["type"], "usage_limit_reached");
    assert!(v["error"]["resets_at"].as_i64().unwrap() >= at / 1000);
    assert!(
        v["headers"][limit_reply::PROMO]
            .as_str()
            .unwrap()
            .contains("://")
    );
    assert!(!updated.contains("Upgrade now"));
    for at in [
        json!(at),
        json!(DateTime::from_timestamp_millis(at).unwrap().to_rfc3339()),
    ] {
        event["error"]["resets_at"] = at;
        let text = limit_reply::first_event(&event.to_string(), &config).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["error"]["resets_at"], now / 1000 + 7200);
    }
}
