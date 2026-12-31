use super::*;
use crate::models::ModelRouteStrategy;
use crate::route_affinity::SessionKey;

const A: &str = "queue-0";
const B: &str = "queue-1";
const OWNER: &str = "owner@example.com";
const SESSION: &str = "warm";

async fn pin(f: &QueueFixture, target: &str) {
    let store = &f.state.store;
    let user = store.ensure_user_by_email(OWNER).await.unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("session_id", HeaderValue::from_static(SESSION));
    let session = SessionKey::from_request(&user.id, &headers, b"").unwrap();
    store
        .route_affinity
        .assign(&f.route_id, &user.id, session, target);
}

async fn pair(f: &mut QueueFixture, backup: bool) {
    let profile = f
        .state
        .store
        .replace_user_model_routing(
            &f.config,
            OWNER,
            1,
            vec![quota::rule("*", backup)],
            &HashSet::new(),
        )
        .await
        .unwrap();
    f.route_id = profile.routes[0].id.clone();
}

async fn fixture(balanced: bool) -> QueueFixture {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::from_u16(529).unwrap();
    let mut f = QueueFixture::new([true; 6], statuses).await;
    if balanced {
        f.set_strategy(ModelRouteStrategy::Balanced).await;
    }
    pin(&f, A).await;
    f
}

async fn after_first(f: &QueueFixture, next: u16) -> Response {
    let call = waiting(f).await;
    f.primary_status.store(next, AtomicOrdering::SeqCst);
    call.await
}

#[tokio::test]
async fn one_overload_keeps_the_conversation_on_the_warm_share() {
    for balanced in [false, true] {
        let f = fixture(balanced).await;
        assert_eq!(after_first(&f, 200).await.status(), 200);
        assert_eq!(f.counts(), [2, 0, 0, 0, 0, 0]);
        assert_eq!(f.state.metrics.model_route_failover_total_for_tests(), 0);
        assert_eq!(f.stream_in(SESSION).await.status(), 200);
        assert_eq!(f.counts(), [3, 0, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn persistent_overload_moves_the_conversation_after_two_retries() {
    for balanced in [false, true] {
        let f = fixture(balanced).await;
        assert_eq!(f.stream_in(SESSION).await.status(), 200);
        assert_eq!(f.counts(), [3, 1, 0, 0, 0, 0]);
        f.primary_status.store(200, AtomicOrdering::SeqCst);
        assert_eq!(f.stream_in(SESSION).await.status(), 200);
        assert_eq!(f.counts(), [3, 2, 0, 0, 0, 0]);
    }
}

// The rule opens on the third consecutive failure.
fn assert_one_failure(f: &QueueFixture) {
    let breakers = &f.state.store.route_breakers;
    assert!(!breakers.is_open(&f.route_id, A));
    breakers.record_failure(&f.route_id, A, None);
    assert!(!breakers.is_open(&f.route_id, A));
    breakers.record_failure(&f.route_id, A, None);
    assert!(breakers.is_open(&f.route_id, A));
}

#[tokio::test]
async fn three_overloads_count_as_one_rule_failure_and_one_switch() {
    let f = fixture(false).await;
    assert_eq!(f.stream_in(SESSION).await.status(), 200);
    assert_eq!(f.counts(), [3, 1, 0, 0, 0, 0]);
    assert_one_failure(&f);
    assert_eq!(f.state.metrics.model_route_failover_total_for_tests(), 1);
}

#[tokio::test]
async fn new_and_unidentified_sessions_switch_immediately() {
    for session in [Some("new"), None] {
        let f = fixture(false).await;
        assert_eq!(f.request_in_session(session).await.status(), 200);
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn other_failures_switch_immediately_even_when_pinned() {
    for status in [500, 502, 503, 504, 429] {
        let f = fixture(false).await;
        f.primary_status.store(status, AtomicOrdering::SeqCst);
        assert_eq!(f.stream_in(SESSION).await.status(), 200);
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0], "{status}");
    }
}

#[tokio::test]
async fn a_long_wait_or_explicit_refusal_prevents_a_retry() {
    for (name, value) in [
        ("retry-after", "30"),
        ("retry-after", "6"),
        ("x-should-retry", "false"),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(name, HeaderValue::from_static(value));
        let mut statuses = [StatusCode::OK; 6];
        statuses[0] = StatusCode::from_u16(529).unwrap();
        let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
        pin(&f, A).await;
        assert_eq!(f.stream_in(SESSION).await.status(), 200);
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn no_usable_backup_leaves_the_overload_to_the_tool() {
    for backup in [false, true] {
        let mut f = QueueFixture::with_responses(
            [true, false, false, false, false, false],
            [StatusCode::from_u16(529).unwrap(); 6],
            HeaderMap::new(),
            "overloaded",
            None,
        )
        .await;
        pair(&mut f, backup).await;
        pin(&f, A).await;
        let r = f.stream_in(SESSION).await;
        assert_eq!(r.status(), 529);
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
            "overloaded"
        );
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn token_counts_do_not_retry_the_warm_share() {
    let f = token_counts::fixture(529).await;
    pin(&f, A).await;
    assert_eq!(
        f.reached("/v1/messages/count_tokens?beta=true", SESSION)
            .await,
        [0, 1]
    );
    assert_eq!(f.state.metrics.model_route_failover_total_for_tests(), 0);
}

#[tokio::test]
async fn socket_overload_is_not_replayed() {
    let f = fixture(false).await;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("host", format!("api.{}", f.config.tunnel_domain))
        .header("authorization", format!("Bearer {}", f.token))
        .header("content-type", "application/json")
        .header("accept-encoding", "identity")
        .header("session_id", SESSION)
        .extension(responses_ws::Turn::first())
        .body(Body::from(
            r#"{"model":"fixture-model","input":"test","stream":true}"#,
        ))
        .unwrap();
    let r = user_model_proxy_handler(
        State(f.state.clone()),
        ConnectInfo("127.0.0.1:12345".parse().unwrap()),
        req,
    )
    .await;
    assert_eq!(r.status(), 529);
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn committed_keepalive_stops_on_the_first_overload() {
    let f = fixture(false).await;
    let hold = f.primary_headers_gate.write().await;
    let r = long_answers::commit(&f, 0, f.request_in_session(Some(SESSION))).await;
    drop(hold);
    axum::body::to_bytes(r.into_body(), 8192).await.unwrap();
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    assert_eq!(f.quota_attempts().await[0].status_code, Some(529));
}

#[tokio::test]
async fn a_different_status_ends_retries() {
    let f = fixture(false).await;
    assert_eq!(after_first(&f, 502).await.status(), 200);
    assert_eq!(f.counts(), [2, 1, 0, 0, 0, 0]);
    let attempts = f.quota_attempts().await;
    assert_eq!(
        (attempts[0].status_code, attempts[0].retries),
        (Some(502), Some(1))
    );
    assert_one_failure(&f);
}

// Poll only the caller's future. Freeze the timer after A has received the
// request and wait for its headers to be logged and its slot to be released.
async fn waiting(f: &QueueFixture) -> std::pin::Pin<Box<dyn Future<Output = Response> + '_>> {
    let mut call = f.at_target(0, f.stream_in(SESSION)).await;
    tokio::time::pause();
    for _ in 0..10_000 {
        assert!(futures_util::poll!(&mut call).is_pending());
        if f.quota_attempts()
            .await
            .first()
            .is_some_and(|a| a.status_code == Some(529))
            && f.state
                .proxy
                .share_request_registry_snapshot()
                .await
                .active_requests
                == 0
        {
            tokio::time::resume();
            return call;
        }
        tokio::task::yield_now().await;
    }
    panic!("the first 529 never released its slot");
}

#[tokio::test]
async fn losing_the_tunnel_or_starting_a_cooldown_settles_the_first_overload() {
    for offline in [true, false] {
        let f = fixture(false).await;
        let call = waiting(&f).await;
        if offline {
            f.state.proxy.remove_route(A).await;
        } else {
            f.rate_limit(0, 60).await;
        }
        assert_eq!(call.await.status(), 200);
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
        assert_one_failure(&f);
        let attempts = f.quota_attempts().await;
        assert_eq!(attempts.len(), 2);
        assert_eq!(
            (attempts[0].status_code, attempts[0].retries),
            (Some(529), None)
        );
    }
}

#[tokio::test]
async fn a_new_pin_during_backoff_goes_straight_to_that_share() {
    let f = fixture(false).await;
    let call = waiting(&f).await;
    pin(&f, "queue-2").await;
    assert_eq!(call.await.status(), 200);
    assert_eq!(f.counts(), [1, 0, 1, 0, 0, 0]);
    assert_one_failure(&f);
}

#[tokio::test]
async fn dropping_the_caller_during_backoff_cancels_every_send() {
    let f = fixture(false).await;
    drop(waiting(&f).await);
    long_answers::advance(6).await;
    tokio::task::yield_now().await;
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    assert_eq!(f.state.metrics.model_route_failover_total_for_tests(), 0);
}

#[tokio::test]
async fn the_latest_retryable_answer_still_wins_after_overload() {
    for retryable in [true, false] {
        let mut statuses = [StatusCode::BAD_GATEWAY; 6];
        statuses[0] = StatusCode::from_u16(529).unwrap();
        let mut headers = HeaderMap::new();
        if !retryable {
            headers.insert("x-should-retry", HeaderValue::from_static("false"));
        }
        let mut f = QueueFixture::with_replies(
            [true; 6],
            statuses,
            (HeaderMap::new(), "overloaded"),
            (headers, "bad gateway"),
        )
        .await;
        pair(&mut f, true).await;
        pin(&f, A).await;
        let r = f.stream_in(SESSION).await;
        assert_eq!(r.status(), if retryable { 502 } else { 529 });
        assert_ne!(
            r.headers()
                .get("x-should-retry")
                .and_then(|v| v.to_str().ok()),
            Some("false")
        );
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
            if retryable {
                "bad gateway"
            } else {
                "overloaded"
            }
        );
        assert_eq!(f.counts(), [3, 1, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn traffic_has_one_row_per_share_and_omits_zero_retries() {
    for (next, retries) in [(200, 1), (529, 2)] {
        let f = fixture(false).await;
        assert_eq!(after_first(&f, next).await.status(), 200);
        let event = f
            .state
            .store
            .get_user_model_routing_traffic(OWNER, None, None)
            .await
            .unwrap()
            .events
            .pop()
            .unwrap();
        assert_eq!(event.continued_search, next == 529);
        assert_eq!(event.attempts.len(), if next == 529 { 2 } else { 1 });
        let trace = serde_json::to_value(event.attempts).unwrap();
        assert_eq!(trace[0]["targetShareId"], A);
        assert_eq!(trace[0]["statusCode"], next);
        assert_eq!(trace[0]["retries"], retries);
        if next == 529 {
            assert_eq!(trace[1]["targetShareId"], B);
            assert!(trace[1].get("retries").is_none());
        }
    }
}

#[tokio::test]
async fn a_full_slot_during_backoff_skips_the_retry_without_losing_the_529() {
    let f = fixture(false).await;
    let call = waiting(&f).await;
    let _busy = f.occupy_share(A, "other@example.com").await;
    assert_eq!(call.await.status(), 200);
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    assert_one_failure(&f);
    assert_eq!(f.quota_attempts().await[0].status_code, Some(529));
}

#[tokio::test]
async fn a_late_overload_or_a_probe_switches_without_retry() {
    for probe in [false, true] {
        let f = fixture(false).await;
        if probe {
            f.open(0);
            f.end_cooldown(0);
        }
        let hold = f.primary_headers_gate.write().await;
        let call = f.at_target(0, f.stream_in(SESSION)).await;
        if !probe {
            long_answers::advance(16).await;
        }
        drop(hold);
        assert_eq!(call.await.status(), 200);
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn retries_never_get_a_fresh_failover_budget() {
    let mut f = fixture(false).await;
    f.state.config.proxy_stream.response_header_timeout_secs = 9;
    f.state.config.proxy_stream.max_request_lifetime_secs = 9;
    assert_eq!(f.stream_in(SESSION).await.status(), 529);
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts[0].retries, None);
    assert!(
        attempts[1..]
            .iter()
            .all(|a| a.outcome == "budget_exhausted")
    );
}
