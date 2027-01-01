use super::*;

const MISSING: &str = r#"{"error":{"code":"model_not_found","param":null}}"#;

/// What the tool is told: status, `x-should-retry` and `Retry-After`.
async fn told(f: &QueueFixture) -> (u16, bool, Option<u64>) {
    let r = f.request().await;
    let text = |name: &str| {
        r.headers()
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
    };
    (
        r.status().as_u16(),
        text("x-should-retry").as_deref() != Some("false"),
        text("retry-after").map(|v| v.parse().unwrap()),
    )
}

fn wait(seconds: &'static str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static(seconds));
    headers
}

/// `queue-0` then `queue-1`, both online.
async fn pair(first: (u16, HeaderMap), second: (u16, HeaderMap, &'static str)) -> QueueFixture {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::from_u16(first.0).unwrap();
    statuses[1] = StatusCode::from_u16(second.0).unwrap();
    let mut headers = second.1;
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let f =
        QueueFixture::with_replies([true; 6], statuses, (first.1, ""), (headers, second.2)).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f
}

#[tokio::test]
async fn a_used_up_share_does_not_hide_a_backup_that_failed_for_a_moment() {
    let mut seen = Vec::new();
    for status in [502, 503, 529, 429] {
        let f = quota::fixture(StatusCode::from_u16(status).unwrap(), false).await;
        f.save_rules(1, vec![quota::rule("*", true)]).await;
        // The first request learns that queue-0 is used up. Later ones try it last.
        for _ in 0..2 {
            let (told, retry, _) = told(&f).await;
            seen.push((status, told, retry));
        }
        assert_eq!(&f.counts()[..2], &[2, 2]);
    }
    let wrong: Vec<_> = seen.iter().filter(|s| s.0 != s.1 || !s.2).collect();
    assert!(wrong.is_empty(), "(backup, told, may retry): {wrong:?}");
}

#[tokio::test]
async fn a_used_up_share_does_not_hide_a_backup_that_is_back_in_seconds() {
    let f = quota::fixture(StatusCode::OK, false).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f.rate_limit(1, 20).await;
    let (status, retry, after) = told(&f).await;
    assert!(
        retry && after.is_some_and(|s| s <= 20),
        "told {status}, may retry {retry}, after {after:?}"
    );
}

#[tokio::test]
async fn a_backup_without_the_model_does_not_hide_a_momentary_failure() {
    let f = pair((502, HeaderMap::new()), (404, HeaderMap::new(), MISSING)).await;
    assert_eq!(told(&f).await, (502, true, None));
    assert_eq!(&f.counts()[..2], &[1, 1]);
}

#[tokio::test]
async fn the_shortest_wait_wins_when_both_shares_are_rate_limited() {
    let f = pair((429, wait("20")), (429, wait("3600"), "")).await;
    let (status, retry, after) = told(&f).await;
    assert_eq!((status, retry), (429, true));
    assert!(after.is_some_and(|s| s <= 20), "told to wait {after:?}");
}

#[tokio::test]
async fn used_up_everywhere_still_says_stop() {
    let f = quota::fixture(StatusCode::OK, false).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    assert_eq!(told(&f).await, (403, false, None));
}

#[test]
fn retry_advice_requires_an_upstream_answer_and_a_short_known_account_wait() {
    use crate::share_daily::usage::{Account, AccountReason};
    let mut r = StatusCode::TOO_MANY_REQUESTS.into_response();
    let cause = |reason, reset| {
        refusals::Cause::Account(Account {
            reason,
            reset,
            interrupted: false,
            offer: false,
        })
    };
    let now = Utc::now().timestamp_millis();
    for (reason, reset, expected) in [
        (AccountReason::Limit, None, false),
        (AccountReason::Limit, Some(now + 18_000_000), false),
        (AccountReason::Limit, Some(now + 30_000), true),
        (AccountReason::Login, Some(now + 30_000), false),
    ] {
        assert_eq!(
            refusals::retry_soon(&r, None, Some(&cause(reason, reset))),
            expected
        );
    }
    assert!(refusals::retry_soon(
        &r,
        Some(Duration::from_secs(60)),
        None
    ));
    assert!(!refusals::retry_soon(
        &r,
        Some(Duration::from_secs(61)),
        None
    ));
    for (name, value) in [
        ("x-should-retry", "false"),
        ("x-tokenswitch-upstream-sent", "0"),
    ] {
        r.headers_mut()
            .insert(name, HeaderValue::from_static(value));
        assert!(!refusals::retry_soon(&r, None, None));
        r.headers_mut().remove(name);
    }
}

#[tokio::test]
async fn a_signed_out_or_offline_backup_does_not_displace_an_exhausted_share() {
    for offline in [false, true] {
        let f = quota::fixture(StatusCode::UNAUTHORIZED, false).await;
        f.save_rules(1, vec![quota::rule("*", true)]).await;
        f.exhaust_share(0).await;
        if offline {
            f.state.proxy.remove_route("queue-1").await;
            f.rate_limit(1, 20).await;
        }
        assert_eq!(told(&f).await, (403, false, None));
        assert_eq!(&f.counts()[..2], &[1, usize::from(!offline)]);
    }
}

#[tokio::test]
async fn a_long_wait_keeps_the_original_answer_and_a_bad_request_still_stops() {
    let mut quota = HeaderMap::new();
    quota.insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static(overflow::CODE),
    );
    let f = pair((403, quota), (429, wait("3600"), "")).await;
    let r = f.request().await;
    assert_eq!(r.status(), 429);
    limit_replies::promo(&r);
    let body = limit_replies::payload(r).await;
    assert!(body["error"]["resets_at"].as_i64().unwrap() > Utc::now().timestamp() + 3500);
    // Now the backup is cooling down, so the original answer is the quota refusal.
    assert_eq!(told(&f).await, (403, false, None));
    let f = pair(
        (502, HeaderMap::new()),
        (400, HeaderMap::new(), r#"{"error":{"code":"bad_input"}}"#),
    )
    .await;
    assert_eq!(f.request().await.status(), 400);
}

#[tokio::test]
async fn a_cooling_backup_can_replace_quota_but_a_full_share_still_wins() {
    let f = quota::fixture(StatusCode::BAD_GATEWAY, false).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f.open(1);
    assert_eq!(told(&f).await, (502, true, None));
    assert_eq!(&f.counts()[..2], &[1, 1]);

    let f = pair((502, HeaderMap::new()), (200, HeaderMap::new(), "")).await;
    let _running = f.occupy_share("queue-1", "other@example.com").await;
    let r = f.request().await;
    assert_eq!(r.status(), 409);
    assert_eq!(
        r.headers()["x-tokenswitch-error-code"],
        "tokenswitch_share_concurrency_limit_exceeded"
    );
    assert_eq!(&f.counts()[..2], &[1, 0]);
}

#[tokio::test]
async fn the_latest_retryable_reply_keeps_its_body_headers_and_traffic_position() {
    let mut statuses = [StatusCode::UNAUTHORIZED; 6];
    statuses[0] = StatusCode::BAD_GATEWAY;
    statuses[1] = StatusCode::SERVICE_UNAVAILABLE;
    let f = QueueFixture::with_replies(
        [true; 6],
        statuses,
        (HeaderMap::new(), "first"),
        (wait("17"), "second"),
    )
    .await;
    let mut rule = quota::rule("*", true);
    rule.candidates.push("queue-2".into());
    f.save_rules(1, vec![rule]).await;
    let r = f.request().await;
    assert_eq!(r.status(), 503);
    assert_eq!(r.headers()[header::RETRY_AFTER], "17");
    assert_eq!(
        axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
        "second"
    );
    let event = f
        .state
        .store
        .get_user_model_routing_traffic("owner@example.com", None, None)
        .await
        .unwrap()
        .events
        .pop()
        .unwrap();
    assert_eq!(
        (event.target_share_id.as_deref(), event.position),
        (Some("queue-1"), Some(1))
    );
    assert_eq!(
        event
            .attempts
            .iter()
            .map(|a| (a.position, a.status_code))
            .collect::<Vec<_>>(),
        [(0, Some(502)), (1, Some(503)), (2, Some(401))]
    );
}
