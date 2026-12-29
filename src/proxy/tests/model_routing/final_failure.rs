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
