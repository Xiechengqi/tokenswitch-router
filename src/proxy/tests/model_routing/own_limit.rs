use super::*;
use crate::db::params;
use serde_json::json;

const CODE: &str = "user_model_route_target_unavailable";
const INVITED: &str = r#"{"owner@example.com":{"email":"owner@example.com","role":"shareto"}}"#;
const BUYER: &str = r#"{"owner@example.com":{"email":"owner@example.com","role":"shareto",
    "manager":"routerShareMarket","entitlementId":"ent"}}"#;

async fn run(f: &QueueFixture, sql: &str) {
    let c = f.state.store.conn.lock().await;
    c.execute_batch(sql).unwrap();
}

/// What the Client reports once the account's official limit is used up.
async fn report(f: &QueueFixture, index: usize, blocked: bool, seconds: Option<i64>) {
    let until = seconds.map(|s| (Utc::now() + chrono::Duration::seconds(s)).to_rfc3339());
    let runtime = json!({"codex":{"app":"codex","kind":"official","quotaBlocked":blocked,
        "quota":{"status":"ok","blockedUntil":until}}});
    let c = f.state.store.conn.lock().await;
    c.execute(
        "UPDATE shares SET bindings_json='{\"codex\":\"fixture-provider\"}',app_runtimes_json=?1
        WHERE share_id=?2",
        params![runtime.to_string(), format!("queue-{index}")],
    )
    .unwrap();
}

/// `queue-0` answers 429 with its real wait. The caller owns every Share.
async fn fixture(backup: bool) -> QueueFixture {
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("10800"));
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::TOO_MANY_REQUESTS;
    let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
    f.save_rules(1, vec![quota::rule("*", backup)]).await;
    f
}

struct Told {
    status: u16,
    stop: bool,
    after: i64,
    message: String,
    body: Value,
}

async fn told(r: Response) -> Told {
    let text = |name: &str| {
        r.headers()
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
    };
    let (stop, after) = (text("x-should-retry"), text("retry-after"));
    let status = r.status().as_u16();
    if status == 429 {
        limit_replies::promo(&r);
    }
    let raw = axum::body::to_bytes(r.into_body(), 16384).await.unwrap();
    let body: Value = serde_json::from_slice(&raw).unwrap_or_default();
    if status == 429 {
        assert_eq!(body["error"]["type"], "usage_limit_reached");
        if let Some(ms) = body["details"]["resumesAt"].as_i64() {
            assert_eq!(body["error"]["resets_at"], ms / 1000);
        }
    }
    Told {
        status,
        stop: stop.as_deref() == Some("false"),
        after: after.map_or(-1, |v| v.parse().unwrap()),
        message: body["message"].as_str().unwrap_or_default().to_owned(),
        body,
    }
}

fn caller_limit(t: &Told, wait: i64) {
    assert_eq!((t.status, &t.body["code"]), (429, &json!(CODE)));
    assert!(
        t.message.contains("queue-0 已达到上游限额"),
        "{}",
        t.message
    );
    for private in ["卖家", "官方限额", "seller", "official limit", "暂时不可用"] {
        assert!(!t.message.contains(private), "{}", t.message);
    }
    assert!(t.stop && t.after == -1);
    let details = &t.body["details"];
    let at = details["resumesAt"].as_i64().unwrap();
    assert!((at - Utc::now().timestamp_millis() - wait * 1000).abs() < 60_000);
    assert!((wait - 60..=wait).contains(&details["retryAfterSeconds"].as_i64().unwrap()));
    let time = DateTime::from_timestamp_millis(at)
        .unwrap()
        .format("%Y-%m-%d %H:%M UTC");
    assert!(t.message.contains(&format!("预计 {time} 恢复")));
    assert!(!t.message.replace(&time.to_string(), "").contains("UTC"));
}

#[tokio::test]
async fn owner_and_invited_caller_learn_when_the_official_limit_ends() {
    for sql in [
        "UPDATE shares SET owner_email='owner@example.com'".to_owned(),
        format!("UPDATE shares SET owner_email='seller@example.org',user_grants_json='{INVITED}'"),
    ] {
        let f = fixture(false).await;
        f.quota_profile().await;
        run(&f, &sql).await;
        // Keep the upstream wait as an absolute reset, without a long retry.
        let first = told(f.request().await).await;
        assert_eq!((first.status, first.stop, first.after), (429, false, -1));
        assert!(
            first.body["error"]["resets_at"].as_i64().unwrap() > Utc::now().timestamp() + 10_000
        );
        caller_limit(&told(f.request().await).await, 10_800);
        report(&f, 0, true, Some(10_800)).await;
        for turn in [None, Some(responses_ws::Turn::first())] {
            let r = f.stream_call(0, turn).await;
            let promo = limit_replies::promo(&r).to_owned();
            let t = told(r).await;
            let other = t.body["details"]["alternative"].as_str().unwrap();
            let url = format!(
                "{}/gateway/?protocol=codex&add={other}",
                f.config.web_origin()
            );
            assert_eq!(t.body["details"]["url"], url);
            assert!(t.body["details"].get("alternativeUrl").is_none());
            assert!(promo.ends_with(&format!(
                "Your Share {other} is available now. Add it to the rule: {url}"
            )));
            assert!(
                t.message
                    .ends_with(&format!("你的 {other} 现在可用，打开链接加到规则里：{url}"))
            );
            assert!(!t.message.contains("查看状态"));
            assert_eq!((t.status, &t.body["code"]), (429, &json!(CODE)));
            assert!(
                t.stop && t.after == -1,
                "told to wait {} s, stop {}: {}",
                t.after,
                t.stop,
                t.message
            );
            let at = t.body["details"]["resumesAt"].as_i64().unwrap();
            let time = chrono::DateTime::from_timestamp_millis(at)
                .unwrap()
                .format("%Y-%m-%d %H:%M UTC")
                .to_string();
            for text in ["queue-0", "official limit", "官方限额用完", &time] {
                assert!(t.message.contains(text), "{text}: {}", t.message);
            }
            assert!(!t.message.contains("卖家") && !t.message.contains("seller"));
            assert!(
                (10_000..=10_800)
                    .contains(&t.body["details"]["retryAfterSeconds"].as_i64().unwrap())
            );
            assert_eq!(t.body["details"]["reason"], "breaker_open");
        }
        assert_eq!(f.counts()[0], 1);
    }
}

#[tokio::test]
async fn a_buyer_and_a_stranger_keep_the_same_words() {
    for sql in [
        format!("UPDATE shares SET owner_email='seller@example.org',user_grants_json='{BUYER}'"),
        "UPDATE shares SET owner_email='seller@example.org',free_access=1".to_owned(),
    ] {
        let f = fixture(false).await;
        run(&f, &sql).await;
        f.rate_limit(0, 10_800).await;
        report(&f, 0, true, Some(18_000)).await;
        caller_limit(&told(f.request().await).await, 10_800);
        assert_eq!(f.counts()[0], 0);
    }
}

#[tokio::test]
async fn only_a_reported_limit_that_still_runs_is_named() {
    // Not limited, over already, or another API's account.
    for (blocked, seconds, sql) in [
        (false, Some(10_800), ""),
        (true, Some(-5), ""),
        (true, Some(10_800), "UPDATE shares SET app_type='claude'"),
    ] {
        let f = fixture(false).await;
        f.rate_limit(0, 600).await;
        report(&f, 0, blocked, seconds).await;
        run(&f, sql).await;
        caller_limit(&told(f.request().await).await, 600);
    }
    // Signed out or offline: the limit is not what holds the Share back.
    let f = fixture(false).await;
    f.primary_status.store(401, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 401);
    report(&f, 0, true, Some(10_800)).await;
    assert_eq!(f.request().await.status(), 401);
    let f = fixture(false).await;
    f.rate_limit(0, 600).await;
    report(&f, 0, true, Some(10_800)).await;
    f.state.proxy.remove_route("queue-0").await;
    let t = told(f.request().await).await;
    assert!(!t.message.contains("限额"), "{}", t.message);

    // A gateway pause is not an official reset time.
    let f = fixture(false).await;
    f.rate_limit(0, 600).await;
    report(&f, 0, true, None).await;
    let t = told(f.request().await).await;
    assert!(t.message.contains("官方限额用完") && !t.message.contains("UTC"));
    assert_eq!((t.status, t.stop, t.after), (429, false, -1));
    assert!(t.body["error"].get("resets_at").is_none());
}

#[tokio::test]
async fn a_short_limit_can_be_retried_and_never_before_the_gateway_tries_again() {
    for (limit, wait) in [(40, 20), (20, 40)] {
        let f = fixture(false).await;
        f.rate_limit(0, wait).await;
        report(&f, 0, true, Some(limit)).await;
        let t = told(f.request().await).await;
        assert!(t.message.contains("官方限额用完"), "{}", t.message);
        assert!(!t.stop && (21..=40).contains(&t.after), "{}", t.after);
    }
}

#[tokio::test]
async fn the_share_that_returns_first_sets_the_wait_and_others_are_named() {
    let f = fixture(true).await;
    f.rate_limit(0, 600).await;
    f.rate_limit(1, 1200).await;
    report(&f, 0, true, Some(18_000)).await;
    report(&f, 1, true, Some(7_200)).await;
    let t = told(f.request().await).await;
    assert_eq!((t.status, t.stop, t.after), (429, true, -1));
    assert!((7_000..=7_200).contains(&t.body["details"]["retryAfterSeconds"].as_i64().unwrap()));
    assert_eq!(t.body["details"]["targetShareId"], "queue-1");
    assert!(
        t.message
            .contains("queue-0 账号限额用完；queue-1 账号限额用完")
    );
    assert!(t.message.contains("queue-1 预计 ") && t.message.contains("UTC 恢复"));

    // Without an official limit only this caller's own 429 remains.
    report(&f, 1, false, None).await;
    let t = told(f.request().await).await;
    assert_eq!((t.status, t.stop, t.after), (429, true, -1));
    assert!((1_000..=1_200).contains(&t.body["details"]["retryAfterSeconds"].as_i64().unwrap()));
    assert_eq!(t.body["details"]["targetShareId"], "queue-1");
    assert!(
        t.message
            .contains("queue-0 账号限额用完；queue-1 达到上游限额")
    );
    assert_eq!(&f.counts()[..2], &[0, 0]);
}

#[tokio::test]
async fn a_backup_that_can_be_retried_still_wins_over_the_limit() {
    let f = fixture(true).await;
    f.rate_limit(0, 1200).await;
    report(&f, 0, true, Some(10_800)).await;
    f.rate_limit(1, 20).await;
    let t = told(f.request().await).await;
    assert!(!t.stop && (1..=20).contains(&t.after), "{}", t.after);
    assert_eq!(t.body["details"]["targetShareId"], "queue-1");

    let mut statuses = [StatusCode::OK; 6];
    statuses[1] = StatusCode::BAD_GATEWAY;
    let f = QueueFixture::new([true; 6], statuses).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f.rate_limit(0, 1200).await;
    report(&f, 0, true, Some(10_800)).await;
    let r = f.request().await;
    assert_eq!(r.status(), 502);
    assert!(!r.headers().contains_key("x-should-retry"));
}

#[tokio::test]
async fn native_tools_get_the_same_responses_limit_and_keep_gateway_observations() {
    use crate::proxy::tool_refusal::tests::{codex, fixture as fingerprint};
    const RAW: &str = " { \"message\": \"upstream limit\" }\n";
    for (invited, client) in [
        (false, codex()),
        (true, fingerprint("opencode/1.19.6.json", 1)),
    ] {
        let mut upstream = HeaderMap::new();
        for (name, value) in [
            ("content-type", "application/json"),
            ("x-should-retry", "false"),
            ("x-tokenswitch-error-code", "tokenswitch_rate_limited"),
            ("x-tokenswitch-error-scope", "share"),
            ("retry-after", "10800"),
        ] {
            upstream.insert(name, HeaderValue::from_static(value));
        }
        let f = QueueFixture::with_responses(
            [true; 6],
            [StatusCode::TOO_MANY_REQUESTS; 6],
            upstream.clone(),
            RAW,
            None,
        )
        .await;
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        if invited {
            let sql = format!(
                "UPDATE shares SET owner_email='seller@example.org',user_grants_json='{INVITED}'"
            );
            run(&f, &sql).await;
        }
        let headers: Vec<_> = client
            .iter()
            .filter(|(k, _)| *k != header::CONTENT_TYPE)
            .map(|(k, v)| (k.as_str(), v.to_str().unwrap()))
            .collect();
        let first = f.send_with_headers("/v1/responses", &headers).await;
        assert_eq!(first.status(), 429);
        limit_replies::promo(&first);
        for (name, v) in &upstream {
            if name != header::RETRY_AFTER {
                assert_eq!(first.headers()[name], *v);
            }
        }
        let body = limit_replies::payload(first).await;
        assert_eq!(body["details"]["upstreamMessage"], "upstream limit");
        assert_eq!(body["error"]["type"], "usage_limit_reached");
        let scope = f.target_scope().await;
        assert!(f.state.store.route_breakers.is_open(&scope, "queue-0"));
        report(&f, 0, true, Some(10_800)).await;
        let r = f.send_with_headers("/v1/responses", &headers).await;
        assert_eq!(r.status(), 429);
        limit_replies::promo(&r);
        assert!(!r.headers().contains_key(header::RETRY_AFTER));
        assert_eq!(r.headers()["x-tokenswitch-error-code"], CODE);
        let body = limit_replies::payload(r).await;
        assert_eq!(body["details"]["reason"], "breaker_open");
        assert_eq!(body["error"]["type"], "usage_limit_reached");
        assert_eq!(body["error"]["code"], CODE);
        assert_eq!(body["error"]["message"], body["message"]);
        let message = body["message"].as_str().unwrap();
        assert!(message.contains("UTC 恢复"), "{message}");
        assert_eq!(f.counts()[0], 1);
        assert!(f.state.store.route_breakers.is_open(&scope, "queue-0"));
        assert_eq!(
            f.quota_profile().await.route_recent_results[0].status_code,
            503
        );
    }
}
