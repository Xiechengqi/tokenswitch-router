use super::*;

const COUNT: &str = "/v1/messages/count_tokens?beta=true";
const TALK: &str = "/v1/messages?beta=true";
const OWNER: &str = "owner@example.com";

/// `queue-0` first, `queue-1` as the backup, for Claude requests.
pub(super) async fn fixture(primary: u16) -> QueueFixture {
    let mut headers = HeaderMap::new();
    if primary == 429 {
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
    }
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::from_u16(primary).unwrap();
    let mut f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET enabled_claude=1 WHERE share_id IN ('queue-0','queue-1');
            INSERT INTO share_bindings(share_id,app_type,provider_id)
            VALUES('queue-0','claude','fixture-provider'),('queue-1','claude','fixture-provider');",
        )
        .unwrap();
    let route = UserModelRouteInput {
        strategy: Default::default(),
        app_type: "claude".into(),
        requested_model: "*".into(),
        target_share_id: "queue-0".into(),
        candidates: vec!["queue-1".into()],
    };
    let profile = f
        .state
        .store
        .replace_user_model_routing(&f.config, OWNER, 1, vec![route], &HashSet::new())
        .await
        .unwrap();
    f.route_id = profile.routes[0].id.clone();
    f
}

impl QueueFixture {
    /// Sends one request and returns the Shares it reached, in order.
    pub(super) async fn reached(&self, path: &str, session: &str) -> Vec<usize> {
        self.seen.lock().unwrap().clear();
        let response = self
            .send_with_headers(path, &[("x-claude-code-session-id", session)])
            .await;
        axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let seen = self.seen.lock().unwrap();
        seen.iter().map(|(index, ..)| *index).collect()
    }
}

#[tokio::test]
async fn a_failed_token_count_does_not_move_the_conversation() {
    let f = fixture(200).await;
    assert_eq!(f.reached(TALK, "s").await, [0]);
    f.primary_status.store(500, AtomicOrdering::SeqCst);
    assert_eq!(f.reached(COUNT, "s").await, [0, 1]);
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.reached(TALK, "s").await, [0], "same conversation");
    assert_eq!(f.reached(TALK, "new").await, [0], "new conversation");
}

#[tokio::test]
async fn failed_token_counts_do_not_pause_the_share_for_conversations() {
    let mut moved = Vec::new();
    for (status, counts) in [(429, 1), (500, 3), (403, 3)] {
        let f = fixture(status).await;
        for n in 0..counts {
            assert_eq!(f.reached(COUNT, &format!("c{n}")).await, [0, 1]);
        }
        f.primary_status.store(200, AtomicOrdering::SeqCst);
        if f.reached(TALK, "new").await != [0] {
            moved.push(status);
        }
    }
    assert!(moved.is_empty(), "moved after {moved:?}");
}

#[tokio::test]
async fn an_answered_token_count_does_not_hide_failing_answers() {
    let f = fixture(500).await;
    for n in 0..3 {
        // Counts go between the failures. The third one pauses the Share.
        if n > 0 {
            f.primary_status.store(200, AtomicOrdering::SeqCst);
            assert_eq!(f.reached(COUNT, "count").await, [0]);
            f.primary_status.store(500, AtomicOrdering::SeqCst);
        }
        assert_eq!(f.reached(TALK, &format!("t{n}")).await, [0, 1]);
    }
    assert_eq!(
        f.reached(TALK, "after").await,
        [1],
        "three failures pause it"
    );
}

const PRIMARY: &str = "queue-0";

async fn claude_scope(f: &QueueFixture) -> String {
    let user = f.state.store.ensure_user_by_email(OWNER).await.unwrap();
    crate::route_breaker::target_scope(&user.id, "claude")
}

#[tokio::test]
async fn a_count_leaves_the_due_probe_for_the_next_conversation() {
    let f = fixture(200).await;
    let breakers = &f.state.store.route_breakers;
    f.open(0);
    f.end_cooldown(0);
    for (path, probing) in [(COUNT, false), (TALK, true)] {
        let hold = f.primary_headers_gate.write().await;
        let call = f.at_target(0, f.send_with_headers(path, &[])).await;
        assert_eq!(breakers.rejects(&f.route_id, PRIMARY), probing, "{path}");
        drop(hold);
        assert_eq!(call.await.status(), 200);
        assert_eq!(breakers.is_open(&f.route_id, PRIMARY), !probing, "{path}");
    }
}

#[tokio::test]
async fn a_due_account_does_not_bypass_a_cooling_rule_or_clear_it_on_the_last_pass() {
    let f = fixture(200).await;
    let breakers = &f.state.store.route_breakers;
    let account = claude_scope(&f).await;
    breakers.record(
        &account,
        PRIMARY,
        None,
        crate::route_breaker::BreakerOutcome::RateLimited {
            retry_after: Some(Duration::from_secs(60)),
            shared: None,
        },
    );
    breakers.end_cooldown(&account, PRIMARY);
    f.open(0);
    assert_eq!(f.reached(COUNT, "first").await, [1]);
    f.open(1);
    assert_eq!(f.reached(COUNT, "last").await, [0]);
    assert!(breakers.is_open(&account, PRIMARY));
    for id in [PRIMARY, "queue-1"] {
        assert!(breakers.rejects(&f.route_id, id));
    }
}

#[tokio::test]
async fn counts_still_record_an_offline_tunnel() {
    let f = fixture(200).await;
    f.state.proxy.remove_route(PRIMARY).await;
    for _ in 0..3 {
        assert_eq!(f.reached(COUNT, "s").await, [1]);
    }
    let wait = f
        .state
        .store
        .route_breakers
        .scoped_cooldown(&f.route_id, &claude_scope(&f).await, PRIMARY)
        .unwrap();
    assert_eq!((wait.scope, wait.reason), ("account", "offline"));
}

#[tokio::test]
async fn a_count_with_a_stream_flag_cannot_mark_the_share_silent() {
    let mut f = fixture(200).await;
    f.state.config.proxy_stream.response_header_timeout_secs = 12;
    let hold = f.primary_headers_gate.write().await;
    let body = Body::from(r#"{"model":"fixture-model","stream":true}"#);
    let call = f.at_target(0, f.post_json(COUNT, None, body)).await;
    long_answers::advance(13).await;
    assert_eq!(call.await.status(), 200);
    drop(hold);
    assert_eq!(f.send_with_headers(TALK, &[]).await.status(), 200);
    assert_eq!(&f.counts()[..2], &[2, 1]);
}

#[tokio::test]
async fn balanced_counts_do_not_add_sessions_to_either_share() {
    let f = fixture(200).await;
    let rule = UserModelRouteInput {
        app_type: "claude".into(),
        strategy: crate::models::ModelRouteStrategy::Balanced,
        ..quota::rule("*", true)
    };
    let store = &f.state.store;
    let profile = store
        .replace_user_model_routing(&f.config, OWNER, 2, vec![rule], &HashSet::new())
        .await
        .unwrap();
    let counts = || store.route_affinity.session_counts(&profile.routes[0].id);
    for session in ["one", "two"] {
        assert_eq!(f.reached(COUNT, session).await.len(), 1);
    }
    assert!(counts().is_empty());
    let pinned = f.reached(TALK, "one").await;
    let before = counts();
    assert_eq!(before.values().sum::<usize>(), 1);
    assert_eq!(f.reached(COUNT, "one").await, pinned);
    assert_eq!(counts(), before);
}

#[tokio::test]
async fn gemini_count_tokens_can_switch_without_moving_the_next_turn() {
    let f = fixture(429).await;
    f.state.store.conn.lock().await.execute_batch(
        "UPDATE shares SET enabled_gemini=1 WHERE share_id IN ('queue-0','queue-1');
         INSERT INTO share_bindings(share_id,app_type,provider_id,gemini_profile_id,gemini_driver_id)
         SELECT share_id,'gemini','fixture-provider','gemini.google_api_key','http.gemini_native'
         FROM shares WHERE share_id IN ('queue-0','queue-1');"
    ).unwrap();
    let rule = UserModelRouteInput {
        app_type: "gemini".into(),
        ..quota::rule("*", true)
    };
    f.save_rules(2, vec![rule]).await;
    assert_eq!(f.reached("/v1beta/models/m:countTokens", "s").await, [0, 1]);
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(
        f.reached("/v1beta/models/m:generateContent", "s").await,
        [0]
    );
}

#[tokio::test]
async fn only_the_conversation_switch_counts_but_both_paths_are_visible() {
    let f = fixture(500).await;
    let switches = || f.state.metrics.model_route_failover_total_for_tests();
    assert_eq!(f.reached(COUNT, "s").await, [0, 1]);
    assert_eq!(switches(), 0);
    assert_eq!(f.reached(TALK, "s").await, [0, 1]);
    assert_eq!(switches(), 1);
    let events = f
        .state
        .store
        .get_user_model_routing_traffic(OWNER, None, None)
        .await
        .unwrap()
        .events;
    assert_eq!(events.len(), 2);
    for event in &events {
        assert!(event.continued_search);
        assert_eq!(event.attempts.len(), 2);
    }
    let wire = serde_json::to_value(events).unwrap();
    assert_eq!(wire[0]["tokenCount"], true);
    assert!(wire[1].get("tokenCount").is_none());
    assert_eq!(f.reached(COUNT, "s").await, [1], "use the existing pin");
}
