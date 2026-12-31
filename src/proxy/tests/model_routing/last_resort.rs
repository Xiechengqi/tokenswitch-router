use super::*;
use crate::route_breaker::BreakerOutcome;
use serde_json::json;

const ID: &str = "queue-0";
const OWNER: &str = "owner@example.com";

impl QueueFixture {
    pub(super) async fn rate_limit(&self, i: usize, seconds: u64) {
        self.state.store.route_breakers.record(
            &self.target_scope().await,
            &format!("queue-{i}"),
            None,
            BreakerOutcome::RateLimited {
                retry_after: Some(Duration::from_secs(seconds)),
                shared: None,
            },
        );
    }

    pub(super) async fn save_rules(&self, revision: u64, rules: Vec<UserModelRouteInput>) {
        self.state
            .store
            .replace_user_model_routing(&self.config, OWNER, revision, rules, &HashSet::new())
            .await
            .unwrap();
    }

    async fn preview(&self, headers: &HeaderMap) -> Value {
        let response = crate::api::resolve_my_model_routing(
            State(self.state.clone()),
            headers.clone(),
            axum::Json(crate::models::UserModelRoutingResolveRequest {
                app_type: "codex".into(),
                agent_key: None,
                model: "fixture-model".into(),
            }),
        )
        .await
        .unwrap()
        .into_response();
        read(response).await
    }
}

async fn read(r: Response) -> Value {
    serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 16384).await.unwrap()).unwrap()
}

#[tokio::test]
async fn lone_share_keeps_the_original_deadline_until_it_recovers() {
    let f = QueueFixture::new([true; 6], [StatusCode::BAD_GATEWAY; 6]).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    let breakers = &f.state.store.route_breakers;
    for _ in 0..3 {
        assert_eq!(f.request().await.status(), 502);
    }
    let remaining = || breakers.cooldown_remaining(&f.route_id, ID).unwrap();
    let before = remaining();
    let latest = Instant::now() + before;
    for n in 4..=10 {
        assert_eq!(f.request().await.status(), 502);
        assert_eq!(f.counts()[0], n);
        assert!(Instant::now() + remaining() <= latest);
    }
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), [11, 0, 0, 0, 0, 0]);
    assert!(!breakers.needs_record(&f.route_id, ID, BreakerOutcome::Success));
}

#[tokio::test]
async fn sign_in_recovers_for_every_rule_and_clears_both_observed_waits() {
    let f = QueueFixture::new([true; 6], [StatusCode::UNAUTHORIZED; 6]).await;
    f.save_rules(
        1,
        vec![quota::rule("*", false), quota::rule("other", false)],
    )
    .await;
    for n in 1..=2 {
        assert_eq!(f.request().await.status(), 401);
        assert_eq!(f.counts()[0], n);
        let held = f.quota_profile().await.route_cooldowns;
        assert_eq!(held.len(), 2);
        assert!(
            held.iter()
                .all(|c| c.scope == "account" && c.reason == "unauthorized")
        );
    }
    f.open(0);
    f.primary_status.store(502, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 502);
    assert!(
        f.state
            .store
            .route_breakers
            .is_open(&f.target_scope().await, ID)
    );
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 200);
    assert!(f.quota_profile().await.route_cooldowns.is_empty());
    assert_eq!(f.counts()[0], 4);
}

#[tokio::test]
async fn a_real_answer_wins_over_a_retryable_last_resort_failure() {
    for (status, expected) in [(200, 200), (502, 429), (400, 400)] {
        let mut headers = HeaderMap::new();
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("17"));
        let mut statuses = [StatusCode::OK; 6];
        statuses[1] = StatusCode::from_u16(status).unwrap();
        let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
        f.save_rules(1, vec![quota::rule("*", true)]).await;
        f.open(1);
        assert_eq!(f.request().await.status(), 200);
        assert_eq!(f.counts()[1], 0);
        f.primary_status.store(429, AtomicOrdering::SeqCst);
        let answer = f.request().await;
        assert_eq!(answer.status().as_u16(), expected);
        if expected == 429 {
            assert_eq!(answer.headers()[header::RETRY_AFTER], "17");
        }
        assert_eq!(f.counts(), [2, 1, 0, 0, 0, 0]);
        assert_eq!(
            f.state.store.route_breakers.is_open(&f.route_id, "queue-1"),
            status != 200
        );
    }
}

#[tokio::test]
async fn an_explicit_wait_stops_dispatch_even_under_a_longer_route_failure() {
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("15"));
    let f =
        QueueFixture::with_primary_headers([true; 6], [StatusCode::TOO_MANY_REQUESTS; 6], headers)
            .await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.open(0);
    assert_eq!(f.request().await.status(), 429);
    let held = f.quota_profile().await.route_cooldowns;
    assert_eq!((held[0].scope, held[0].reason), ("account", "rate_limited"));
    let response = f.request().await;
    assert_eq!(response.status(), 503);
    let wait = response.headers()[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!((50..=60).contains(&wait));
    let body = read(response).await;
    assert_eq!(body["code"], "user_model_route_target_unavailable");
    assert_eq!(body["details"]["retryAfterSeconds"], wait);
    assert_eq!(body["details"]["reason"], "breaker_open");
    assert_eq!(body["details"]["cause"], "failure");
    assert_eq!(body["details"]["scope"], "route");
    assert_eq!(f.counts()[0], 1);
}

#[tokio::test]
async fn a_finished_rate_limit_no_longer_blocks_a_share_in_a_failure_wait() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.open(0);
    f.rate_limit(0, 60).await;
    let scope = f.target_scope().await;
    let headers = f.session_headers().await;
    let seen = async || {
        let held = f.quota_profile().await.route_cooldowns;
        let status = f.preview(&headers).await["candidates"][0]["status"].clone();
        (held[0].scope, held[0].reason, status)
    };
    let blocked = ("account", "rate_limited", json!("circuit_open"));
    assert_eq!(seen().await, blocked);
    assert_eq!(f.request().await.status(), 503);
    f.state.store.route_breakers.end_cooldown(&scope, ID);
    assert_eq!(seen().await, ("route", "failure", json!("last_resort")));
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts()[0], 1);
    assert!(f.quota_profile().await.route_cooldowns.is_empty());
}

#[tokio::test]
async fn a_finished_wait_says_whether_a_request_is_testing_the_share() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.rate_limit(0, 60).await;
    let scope = f.target_scope().await;
    let headers = f.session_headers().await;
    let seen = async || {
        let held = f.quota_profile().await.route_cooldowns;
        let status = f.preview(&headers).await["candidates"][0]["status"].clone();
        (held[0].remaining_secs > 0, held[0].probing, status)
    };
    let breakers = &f.state.store.route_breakers;
    assert_eq!(seen().await, (true, false, json!("circuit_open")));
    breakers.end_cooldown(&scope, ID);
    assert_eq!(seen().await, (false, false, json!("eligible")));
    let probe = breakers.acquire_scoped(&f.route_id, &scope, ID, true);
    assert_eq!(seen().await, (false, true, json!("circuit_open")));
    drop(probe);
    assert_eq!(seen().await, (false, false, json!("eligible")));
}

#[tokio::test]
async fn offline_wait_keeps_its_retry_advice_without_a_forward() {
    let f = QueueFixture::new([false; 6], [StatusCode::OK; 6]).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    for _ in 0..3 {
        assert_eq!(f.request().await.status(), 503);
    }
    let scope = f.target_scope().await;
    assert!(f.state.store.route_breakers.is_open(&scope, ID));
    // With its tunnel gone, the Share's own offline answer comes first.
    let r = f.request().await;
    assert_eq!(r.status(), 503);
    assert_eq!(r.headers()["x-tokenswitch-error-code"], "share_offline");
    assert!(r.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(f.quota_attempts().await[0].outcome, "breaker_open");
    assert_eq!(f.counts(), [0; 6]);
}

#[tokio::test]
async fn preview_names_only_reachable_last_resorts_when_nothing_is_eligible() {
    let f = QueueFixture::new(
        [true, true, false, false, false, false],
        [StatusCode::OK; 6],
    )
    .await;
    f.open(0);
    let headers = f.session_headers().await;
    let first = f.preview(&headers).await;
    assert_eq!(first["candidates"][0]["status"], "circuit_open");
    assert_eq!(first["candidates"][1]["status"], "eligible");
    f.rate_limit(1, 30).await;
    let next = f.preview(&headers).await;
    assert_eq!(next["candidates"][0]["status"], "last_resort");
    assert_eq!(next["candidates"][1]["status"], "circuit_open");
    assert_eq!(next["candidates"][2]["status"], "offline");
    f.rate_limit(0, 30).await;
    assert_eq!(
        f.preview(&headers).await["candidates"][0]["status"],
        "circuit_open"
    );
    assert_eq!(f.counts(), [0; 6]);
}

#[tokio::test]
async fn the_remaining_header_budget_applies_to_every_last_resort() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::BAD_GATEWAY; 6]).await;
    f.state.config.proxy_stream.response_header_timeout_secs = 9;
    // Leave enough to send the first request, then less than 10s for failover.
    let lifetime = f.state.config.proxy_stream.max_request_lifetime_secs;
    f.state.config.proxy_stream.max_request_lifetime_secs = 15;
    for i in 0..6 {
        f.open(i);
    }
    let first = f.primary_headers_gate.write().await;
    let call = f.at_target(0, f.stream_call(0, None)).await;
    long_answers::advance(7).await;
    drop(first);
    assert_eq!(call.await.status(), 502);
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts.len(), 6);
    assert_eq!(attempts[0].status_code, Some(502));
    assert!(
        attempts[1..]
            .iter()
            .all(|a| a.outcome == "budget_exhausted")
    );
    f.state.config.proxy_stream.max_request_lifetime_secs = lifetime;
    // Non-streaming requests have the extended failover clock.
    assert_eq!(f.request().await.status(), 502);
    assert_eq!(f.counts(), [2, 1, 1, 1, 1, 1]);
}
