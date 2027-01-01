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
    assert!(
        text.contains(ID)
            && text.contains("queue-5")
            && text.ends_with("/gateway/?protocol=codex&add=queue-5")
    );
    let url = format!(
        "{}/gateway/?protocol=codex&add=queue-5",
        f.config.web_origin()
    );
    assert!(text.ends_with(&format!(
        "Your Share queue-5 is available now. Add it to the rule: {url}"
    )));
    let body = payload(r).await;
    assert_eq!(body["details"]["url"], url);
    let e = &body["error"];
    assert_eq!(e["code"], "rate_limit_exceeded");
    assert_eq!(e["type"], "usage_limit_reached");
    assert!(e.get("resets_at").is_none());
    assert_eq!(body["details"]["upstreamMessage"], "slow down");
    let message = e["message"].as_str().unwrap();
    assert!(message.contains("上游没说什么时候恢复") && message.contains("你的 queue-5 现在可用"));
    assert!(message.ends_with(&format!("你的 queue-5 现在可用，打开链接加到规则里：{url}")));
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
async fn gateway_limit_and_cooldown_share_one_timeout_then_recover_after_a_second() {
    let f = fixture(RAW, HeaderMap::new()).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.quota_profile().await;
    let store = &f.state.store;
    store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET subdomain='east' WHERE share_id='queue-0';
             UPDATE shares SET enabled_codex=0 WHERE share_id NOT IN ('queue-0','queue-1');",
        )
        .unwrap();
    let buyer = store.ensure_user_by_email(OWNER).await.unwrap();
    let route = store
        .resolve_user_model_route(&buyer.id, OWNER, "codex", "fixture-model")
        .await
        .unwrap()
        .unwrap();
    let (parts, _) = Request::post(PATH)
        .body(Body::empty())
        .unwrap()
        .into_parts();
    let at = Utc::now().timestamp() + 7200;
    let request = async |cooldown: bool| {
        let mut r = if cooldown {
            refusals::tag(
                (StatusCode::SERVICE_UNAVAILABLE, wait(45)).into_response(),
                &parts,
                (ID, &buyer.id, OWNER),
                refusals::Cause::Upstream(None),
            )
        } else {
            let r = (
                StatusCode::TOO_MANY_REQUESTS,
                axum::Json(json!({
                    "message":"private top-level message",
                    "error":{"message":"slow down","code":"provider_limit","resets_at":at},
                    "details":{"upstreamMessage":"private account","kept":42}
                })),
            )
                .into_response();
            refusals::client(r, &parts, Some(ID), Some(&buyer.id), Some(OWNER))
        };
        refusals::summarize(&mut r, &[], &HashMap::new(), Some(&route));
        let r = refusals::finish(&f.state, "127.0.0.1:12345".parse().unwrap(), r).await;
        limit_reply::finish(r, PATH, None).await
    };

    tokio::time::pause();
    let held = store.conn.lock().await;
    let start = tokio::time::Instant::now();
    let (actual, cooldown) = tokio::time::timeout(Duration::from_millis(150), async {
        tokio::join!(request(false), request(true))
    })
    .await
    .expect("concurrent refusals must share the 100 ms wait");
    assert!(start.elapsed() >= Duration::from_millis(100));
    drop(held);
    assert!(promo(&actual).contains("east"));
    assert_eq!(cooldown.status(), 503);
    let actual = payload(actual).await;
    let cooldown = payload(cooldown).await;
    assert_eq!(actual["error"]["resets_at"], at);
    assert_eq!(actual["error"]["code"], "provider_limit");
    assert_eq!(actual["details"]["kept"], 42);
    assert!(actual["message"].as_str().unwrap().contains("UTC 恢复"));
    assert!(
        cooldown["message"]
            .as_str()
            .unwrap()
            .contains("上游没说什么时候恢复")
    );
    for v in [actual, cooldown] {
        assert_eq!(v["message"], v["error"]["message"]);
        let msg = v["message"].as_str().unwrap();
        assert!(msg.contains("east 已达到上游限额"), "{msg}");
        assert_eq!(
            v["details"]["url"],
            format!("{}/share-market/?view=mine", f.config.web_origin())
        );
        assert!(v["details"].get("upstreamMessage").is_none());
        for text in ["slow down", "private", "现在可用"] {
            assert!(!v.to_string().contains(text), "{v}");
        }
    }

    // The same cached miss must leave a direct Share response untouched.
    let reads = &store.model_route_runtime.limit_hints.reads;
    tokio::time::advance(Duration::from_millis(999)).await;
    let direct = (StatusCode::TOO_MANY_REQUESTS, RAW).into_response();
    let direct = finish(&f, PATH, &buyer.id, direct).await;
    assert_eq!(
        axum::body::to_bytes(direct.into_body(), 8192)
            .await
            .unwrap(),
        RAW
    );
    assert_eq!(reads.load(AtomicOrdering::Relaxed), 0);
    tokio::time::advance(Duration::from_millis(1)).await;
    for cooldown in [false, true] {
        if cooldown {
            tokio::time::advance(Duration::from_secs(29)).await;
        }
        let v = payload(request(cooldown).await).await;
        let msg = v["message"].as_str().unwrap();
        assert!(msg.contains("你的 queue-1 现在可用"), "{msg}");
        if !cooldown {
            assert_eq!(v["details"]["upstreamMessage"], "slow down");
        }
        assert_eq!(reads.load(AtomicOrdering::Relaxed), 1);
    }
}

#[tokio::test]
async fn limit_summary_uses_only_safe_resolved_names_without_waiting_for_a_second_lookup() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let store = &f.state.store;
    let buyer = store.ensure_user_by_email(OWNER).await.unwrap();
    let mut route = store
        .resolve_user_model_route(&buyer.id, OWNER, "codex", "fixture-model")
        .await
        .unwrap()
        .unwrap();
    route.subdomain = "private@example.org".into();
    route.candidates[0].subdomain = "west".into();
    let (parts, _) = Request::post(PATH)
        .body(Body::empty())
        .unwrap()
        .into_parts();
    let r = (StatusCode::TOO_MANY_REQUESTS, wait(7200), RAW).into_response();
    let mut r = refusals::client(r, &parts, Some("queue-1"), Some(&buyer.id), Some(OWNER));
    let mut reasons = HashMap::new();
    let trace = [ID, "queue-1"].map(|id| {
        refusals::note(&mut reasons, id, &r);
        crate::models::ModelRouteAttempt {
            target_share_id: id.into(),
            answer_model: None,
            position: 0,
            outcome: "response",
            reason: None,
            status_code: Some(429),
            retries: None,
            duration_ms: 0,
        }
    });
    refusals::summarize(&mut r, &trace, &reasons, Some(&route));
    tokio::time::pause();
    let _held = store.conn.lock().await;
    let r = tokio::time::timeout(
        Duration::from_millis(150),
        refusals::finish(&f.state, "127.0.0.1:12345".parse().unwrap(), r),
    )
    .await
    .unwrap();
    let v = payload(r).await;
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("Share 达到上游限额；west 达到上游限额。west 预计"),
        "{msg}"
    );
    assert!(!msg.contains('@') && !v.to_string().contains("slow down"));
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

fn wait(seconds: u64) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    headers
}

#[tokio::test]
async fn ten_requests_explain_one_limit_but_only_three_reach_the_share() {
    let f = fixture(RAW, HeaderMap::new()).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.quota_profile().await; // Install the bindings needed to suggest another Share.
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET enabled_codex=0 WHERE share_id NOT IN ('queue-0','queue-1');",
        )
        .unwrap();
    for n in 1..=10 {
        let r = f.request().await;
        assert!(!r.headers().contains_key("x-should-retry"));
        if n <= 3 {
            assert!(promo(&r).ends_with("/gateway/?protocol=codex&add=queue-1"));
        } else {
            assert_eq!(r.status(), 503);
            assert!(retry_after_duration(r.headers()).unwrap() <= Duration::from_secs(60));
        }
        let v = payload(r).await;
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(
            msg.ends_with("/gateway/?protocol=codex&add=queue-1"),
            "{msg}"
        );
        for text in [
            "queue-0 已达到上游限额",
            "上游没说什么时候恢复",
            "你的 queue-1 现在可用",
            "/gateway/?protocol=codex",
        ] {
            assert!(msg.contains(text), "{msg}");
        }
        assert!(!msg.contains("暂时不可用") && !msg.contains("UTC"));
        assert_eq!(f.counts(), [n.min(3), 0, 0, 0, 0, 0]);
        if n > 3 {
            assert_eq!(v["code"], "user_model_route_target_unavailable");
            assert_eq!(v["details"]["cause"], "rate_limited");
            assert!(v["details"].get("resumesAt").is_none());
        }
    }
    let a = &f.quota_attempts().await[0];
    assert_eq!(
        (a.outcome, a.reason, a.status_code),
        ("breaker_open", Some("rate_limited"), None)
    );
    assert_eq!(
        f.state
            .store
            .model_route_runtime
            .limit_hints
            .reads
            .load(AtomicOrdering::Relaxed),
        1
    );
    assert_eq!(account::orders(&f).await, 0);
    let scope = f.target_scope().await;
    let breakers = &f.state.store.route_breakers;
    let wait = breakers.scoped_cooldown(&f.route_id, &scope, ID).unwrap();
    assert!(wait.resets_at_ms.is_none() && wait.remaining_secs <= 60);
    breakers.end_cooldown(&scope, ID);
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts()[0], 4);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts.len(), 1);
    assert_eq!(
        (attempts[0].outcome, attempts[0].reason),
        ("response", None)
    );
    assert!(breakers.scoped_cooldown(&f.route_id, &scope, ID).is_none());
}

#[tokio::test]
async fn upstream_deadline_is_separate_from_the_next_probe_and_survives_a_failed_probe() {
    let f = fixture(RAW, wait(14_400)).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    let scope = f.target_scope().await;
    for round in 1..=2 {
        let r = f.request().await;
        promo(&r);
        let first = payload(r).await;
        let at = first["error"]["resets_at"].as_i64().unwrap();
        let held = &f.quota_profile().await.route_cooldowns[0];
        assert!((1790..=1800).contains(&held.remaining_secs));
        let reset = json!(held)["resetsAtMs"].as_i64().unwrap();
        assert!((reset / 1000 - at).abs() <= 60);
        for _ in 0..2 {
            let r = f.request().await;
            promo(&r);
            assert_eq!(r.headers()["x-should-retry"], "false");
            let v = payload(r).await;
            assert_eq!(v["code"], "user_model_route_target_unavailable");
            assert_eq!(v["details"]["resumesAt"], reset);
            assert_eq!(v["error"]["resets_at"], reset / 1000);
            assert!(
                (14_340..=14_400).contains(&v["details"]["retryAfterSeconds"].as_i64().unwrap())
            );
            let msg = v["message"].as_str().unwrap();
            assert!(msg.contains("queue-0 已达到上游限额。预计") && msg.contains("UTC 恢复"));
        }
        assert_eq!(f.counts(), [round, 0, 0, 0, 0, 0]);
        f.state.store.route_breakers.end_cooldown(&scope, ID);
    }
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 200);
    assert!(f.quota_profile().await.route_cooldowns.is_empty());
    assert_eq!(f.counts()[0], 3);
}

#[tokio::test]
async fn a_probe_without_a_new_wait_keeps_the_callers_previous_reset() {
    let f = fixture(RAW, HeaderMap::new()).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.rate_limit(0, 14_400).await;
    let scope = f.target_scope().await;
    let breakers = &f.state.store.route_breakers;
    let at = breakers
        .scoped_cooldown(&f.route_id, &scope, ID)
        .unwrap()
        .resets_at_ms
        .unwrap();
    breakers.end_cooldown(&scope, ID);
    for _ in 0..2 {
        let r = f.request().await;
        promo(&r);
        let v = payload(r).await;
        assert_eq!(v["error"]["resets_at"], at / 1000);
        assert!(v["error"]["message"].as_str().unwrap().contains("UTC 恢复"));
    }
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    let held = breakers.scoped_cooldown(&f.route_id, &scope, ID).unwrap();
    assert!((110..=120).contains(&held.remaining_secs));
    assert_eq!(held.resets_at_ms, Some(at));
}

#[tokio::test]
async fn two_unknown_limits_keep_their_names_and_a_deferred_probe_keeps_only_its_result() {
    let f = QueueFixture::with_replies(
        [true; 6],
        [StatusCode::TOO_MANY_REQUESTS; 6],
        (HeaderMap::new(), RAW),
        (HeaderMap::new(), RAW),
    )
    .await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    for n in 1..=4 {
        let r = f.request().await;
        assert_eq!(r.status(), if n <= 3 { 429 } else { 503 });
        let v = payload(r).await;
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains("queue-0 达到上游限额；queue-1 达到上游限额"),
            "{msg}"
        );
        assert!(!msg.contains("UTC"));
        if n <= 3 {
            assert_eq!(v["details"]["upstreamMessage"], "slow down");
        }
        assert_eq!(f.counts(), [n.min(3), n.min(3), 0, 0, 0, 0]);
    }
    let scope = f.target_scope().await;
    for id in [ID, "queue-1"] {
        f.state.store.route_breakers.end_cooldown(&scope, id);
    }
    let r = f.request().await;
    promo(&r);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts.len(), 2);
    for a in attempts {
        assert_eq!(
            (a.outcome, a.status_code, a.reason),
            ("response", Some(429), None)
        );
    }
    assert_eq!(f.counts(), [4, 4, 0, 0, 0, 0]);
}

#[tokio::test]
async fn both_limited_shares_are_named_before_and_during_cooldown() {
    let f = QueueFixture::with_replies(
        [true; 6], [StatusCode::TOO_MANY_REQUESTS; 6],
        (wait(7200), RAW),
        (wait(900), r#"{"error":{"message":"slow down secret-label","code":"provider_limit","type":"rate_limit_error"},"details":{"kept":42}}"#),
    ).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f.state.store.conn.lock().await.execute_batch(r#"
        UPDATE shares SET bindings_json='{"codex":"fixture-provider"}',
            app_runtimes_json='{"codex":{"app":"codex","kind":"official","accountLabel":"secret-label"}}'
            WHERE share_id='queue-1';"#).unwrap();
    for turn in 1..=2 {
        let r = f.request().await;
        let text = promo(&r);
        assert!(text.contains("queue-0") && text.contains("queue-1"));
        let v = payload(r).await;
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains("queue-0 达到上游限额；queue-1 达到上游限额"),
            "{msg}"
        );
        assert!(msg.contains("queue-1 预计") && !msg.contains("queue-0 预计"));
        assert!(!msg.contains("返回 429") && !v.to_string().contains("secret-label"));
        assert_eq!(v["error"]["type"], "usage_limit_reached");
        if turn == 1 {
            assert_eq!(v["error"]["code"], "provider_limit");
            assert_eq!(v["details"]["kept"], 42);
            assert!(
                v["details"]["upstreamMessage"]
                    .as_str()
                    .unwrap()
                    .contains("slow down")
            );
        } else {
            assert_eq!(v["details"]["targetShareId"], "queue-1");
            assert!(v["details"].get("upstreamMessage").is_none());
        }
    }
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    assert!(
        f.quota_attempts()
            .await
            .iter()
            .all(|a| a.outcome == "breaker_open" && a.reason == Some("rate_limited"))
    );
}

#[tokio::test]
async fn mixed_limit_and_offline_cooldowns_have_distinct_reasons() {
    let f = fixture(RAW, wait(7200)).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f.state.proxy.remove_route("queue-1").await;
    for _ in 0..3 {
        f.state.store.route_breakers.record(
            &f.target_scope().await,
            "queue-1",
            None,
            crate::route_breaker::BreakerOutcome::Offline,
        );
    }
    for _ in 0..2 {
        let v = payload(f.request().await).await;
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.contains("queue-0 达到上游限额；queue-1 断线"), "{msg}");
        assert!(!msg.contains("暂时不可用"));
    }
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn gateway_limits_keep_each_protocol_and_counts_never_open_a_wait() {
    for (app, path, count) in [
        ("claude", "/v1/messages", Some("/v1/messages/count_tokens")),
        (
            "gemini",
            "/v1beta/models/fixture-model:generateContent",
            Some("/v1beta/models/fixture-model:countTokens"),
        ),
        ("codex", "/v1/chat/completions", None),
        ("codex", PATH, None),
    ] {
        let f = fixture(RAW, wait(14_400)).await;
        long_answers::protocols(&f).await;
        f.save_rules(
            1,
            vec![UserModelRouteInput {
                app_type: app.into(),
                ..quota::rule("*", false)
            }],
        )
        .await;
        let send = async |path: &str| {
            f.send_with_headers(path, &[("accept-language", "zh-CN")])
                .await
        };
        if let Some(count) = count {
            let first = payload(send(count).await).await;
            assert!(
                first["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("已达到上游限额")
            );
            let user = f.state.store.ensure_user_by_email(OWNER).await.unwrap();
            assert!(
                !f.state
                    .store
                    .route_breakers
                    .has_cooldowns_for(&user.id, Some(ID))
            );
        }
        let first = send(path).await;
        assert_eq!(first.status(), 429);
        let body = payload(first).await;
        assert_eq!(body["details"]["upstreamMessage"], "slow down");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("queue-0 已达到上游限额")
        );
        for entry in [Some(path), count].into_iter().flatten() {
            let r = send(entry).await;
            assert_eq!(r.headers()["x-should-retry"], "false");
            if entry == PATH {
                promo(&r);
            } else {
                assert_eq!(r.status(), 503);
                assert!(
                    (14_340..=14_400)
                        .contains(&retry_after_duration(r.headers()).unwrap().as_secs())
                );
            }
            let v = payload(r).await;
            assert_eq!(v["code"], "user_model_route_target_unavailable");
            assert_eq!(v["message"], v["error"]["message"]);
            assert!(
                v["message"]
                    .as_str()
                    .unwrap()
                    .contains("queue-0 已达到上游限额。预计")
            );
            match app {
                "claude" => assert_eq!(v["error"]["type"], "overloaded_error"),
                "gemini" => assert_eq!(v["error"]["status"], "UNAVAILABLE"),
                _ if entry == PATH => assert_eq!(v["error"]["type"], "usage_limit_reached"),
                _ => assert_eq!(v["error"]["type"], "api_error"),
            }
        }
        assert_eq!(f.counts()[0], 1 + usize::from(count.is_some()));
    }
}

#[tokio::test]
async fn multi_share_short_busy_non_json_and_streaming_errors_stay_byte_identical() {
    for (raw, name, value) in [
        (RAW, "retry-after", "60"),
        (
            r#" {"error":{"resets_in_seconds":20}} "#,
            "content-type",
            "application/json",
        ),
        (RAW, "x-tokenswitch-error-code", "value_quota_busy"),
        (
            r#" {"error":{"type":"timeout_error","message":"late"}} "#,
            "content-type",
            "application/json",
        ),
        (
            r#" {"error":{"code":"model_at_capacity"}} "#,
            "content-type",
            "application/json",
        ),
        ("  Not JSON\n", "content-type", "text/plain"),
        (
            "data: {\"error\":{\"message\":\"slow down\"}}\n\n",
            "content-type",
            "text/event-stream",
        ),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(name, HeaderValue::from_static(value));
        let f = QueueFixture::with_replies(
            [true; 6],
            [StatusCode::TOO_MANY_REQUESTS; 6],
            (wait(300), RAW),
            (headers, raw),
        )
        .await;
        f.save_rules(1, vec![quota::rule("*", true)]).await;
        let r = f.request().await;
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers()[name], value);
        assert!(!r.headers().contains_key(limit_reply::PROMO));
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 8192).await.unwrap(),
            raw
        );
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn a_busy_first_share_is_not_called_rate_limited_in_the_summary() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static("value_quota_busy"),
    );
    let f = QueueFixture::with_replies(
        [true; 6],
        [StatusCode::TOO_MANY_REQUESTS; 6],
        (headers, RAW),
        (HeaderMap::new(), RAW),
    )
    .await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    let v = payload(f.request().await).await;
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("queue-0 繁忙；queue-1 达到上游限额"), "{msg}");
    assert_eq!(f.quota_attempts().await[0].reason, Some("busy"));
}

#[tokio::test]
async fn alternative_link_uses_only_the_layer_that_served_the_request() {
    let f = fixture(RAW, wait(3600)).await;
    f.quota_profile().await;
    f.state
        .store
        .replace_user_model_routing_layers(
            &f.config,
            OWNER,
            1,
            vec![quota::rule("*", false)],
            Some(vec![crate::models::UserModelRoutingAgentLayerInput {
                agent_key: "codex".into(),
                routes: vec![quota::rule("*", false)],
            }]),
            &HashSet::new(),
        )
        .await
        .unwrap();
    let fingerprint = tool_refusal::tests::codex();
    let headers: Vec<_> = fingerprint
        .iter()
        .filter(|(k, _)| *k != header::CONTENT_TYPE)
        .map(|(k, v)| (k.as_str(), v.to_str().unwrap()))
        .collect();
    let check = |r: &Response, tool: &str| {
        let text = promo(r);
        let (page, name) = text.rsplit_once("&add=").unwrap();
        assert!(
            page.ends_with(&format!("/gateway/?protocol=codex{tool}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("Your Share {name} is available now.")),
            "{text}"
        );
    };
    for _ in 0..2 {
        let r = f.send_with_headers(PATH, &headers).await;
        check(&r, "&tool=codex");
    }
    let r = f.request().await;
    check(&r, "");
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
}
