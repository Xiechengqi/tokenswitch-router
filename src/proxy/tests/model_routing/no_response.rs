use super::*;
use futures_util::future::BoxFuture;

const A: &str = "queue-0";
const B: &str = "queue-1";
const OWNER: &str = "owner@example.com";
const MIB: usize = 1024 * 1024;
// Leave the existing 10-second minimum for a failover. Only the clock
// waiting for A's headers is advanced, never the loopback I/O to B.
const WAIT: u64 = 12;

async fn fixture() -> QueueFixture {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state.config.proxy_stream.response_header_timeout_secs = WAIT;
    f
}

impl QueueFixture {
    pub(super) fn stream_call(
        &self,
        bytes: usize,
        turn: Option<responses_ws::Turn>,
    ) -> impl Future<Output = Response> {
        let mut body = br#"{"model":"fixture-model","input":"test","stream":true}"#.to_vec();
        if bytes > 0 {
            body.resize(bytes, b' ');
        }
        let mut request = Request::builder()
            .method("POST")
            .uri("/v1/responses")
            .header("host", format!("api.{}", self.config.tunnel_domain))
            .header("authorization", format!("Bearer {}", self.token))
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        if let Some(turn) = turn {
            // As the socket handler sends every turn.
            request
                .headers_mut()
                .insert("accept-encoding", HeaderValue::from_static("identity"));
            request.extensions_mut().insert(turn);
        }
        user_model_proxy_handler(
            State(self.state.clone()),
            ConnectInfo("127.0.0.1:12345".parse().unwrap()),
            request,
        )
    }

    pub(super) fn stream_in(&self, session: &str) -> BoxFuture<'static, Response> {
        self.post_json(
            "/v1/responses",
            Some(session),
            Body::from(r#"{"model":"fixture-model","input":"test","stream":true}"#),
        )
    }

    /// Conversations that remember a stop.
    pub(super) fn stops(&self) -> usize {
        self.state
            .store
            .model_route_runtime
            .answers
            .remembered_stops()
    }

    fn silence(&self, i: usize) {
        self.state
            .store
            .model_route_runtime
            .answers
            .no_response_for_test(&self.route_id, &format!("queue-{i}"));
    }

    pub(super) fn held(&self) -> Option<u64> {
        self.state
            .store
            .model_route_runtime
            .answers
            .deferred(&self.route_id, [A, B].into_iter())
            .get(A)
            .filter(|s| s.reason == "no_response")
            .map(|s| s.remaining_secs)
    }

    async fn at_primary<'a>(
        &self,
        request: impl Future<Output = Response> + 'a,
    ) -> std::pin::Pin<Box<dyn Future<Output = Response> + 'a>> {
        self.at_target(0, request).await
    }

    pub(super) async fn at_target<'a>(
        &self,
        target: usize,
        request: impl Future<Output = Response> + 'a,
    ) -> std::pin::Pin<Box<dyn Future<Output = Response> + 'a>> {
        let before = self.counts()[target];
        let mut call = Box::pin(request);
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.hits[target].load(AtomicOrdering::SeqCst) == before {
                assert!(futures_util::poll!(&mut call).is_pending());
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("target never received the request");
        call
    }

    async fn time_out(&self, request: impl Future<Output = Response>) -> Response {
        let _hold = self.primary_headers_gate.write().await;
        let call = self.at_primary(request).await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(
            self.state.config.proxy_stream.response_header_timeout_secs + 1,
        ))
        .await;
        tokio::time::resume();
        call.await
    }
}

// Real time also passes while a test runs, so none of the waits below ends
// close to the 30 and 60 second limits. The unit tests cover those exactly.
#[tokio::test]
async fn stopping_moves_only_that_conversation_and_counts_a_batch_once() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let hold = f.primary_headers_gate.write().await;
    let short = f.at_primary(f.stream_in("ours")).await;
    long_answers::advance(5).await;
    drop(short);
    assert_eq!(f.stops(), 0);
    let mut batch = Vec::new();
    for _ in 0..5 {
        batch.push(f.at_primary(f.stream_in("ours")).await);
    }
    long_answers::advance(35).await;
    drop(batch);
    let again = f.at_primary(f.stream_in("ours")).await;
    long_answers::advance(35).await;
    drop(again);
    assert_eq!(f.stream_in("ours").await.status(), 200);
    assert_eq!(f.counts(), [7, 1, 0, 0, 0, 0]);

    // However often it is stopped, the Share stays first for everyone else.
    for id in ["second", "third", "fourth"] {
        let call = f.at_primary(f.stream_in(id)).await;
        long_answers::advance(70).await;
        drop(call);
    }
    let theirs = f.at_primary(f.stream_in("theirs")).await;
    let nameless = f.at_primary(f.stream_call(0, None)).await;
    assert!(f.quota_profile().await.route_cooldowns.is_empty());
    for scope in [&f.route_id, &f.target_scope().await] {
        assert!(!f.state.store.route_breakers.needs_record(
            scope,
            A,
            crate::route_breaker::BreakerOutcome::Success
        ));
    }
    drop(hold);
    assert_eq!(theirs.await.status(), 200);
    assert_eq!(nameless.await.status(), 200);
    // The backup that answered keeps the conversation.
    assert_eq!(f.stream_in("ours").await.status(), 200);
    assert_eq!(f.counts(), [12, 2, 0, 0, 0, 0]);
}

#[tokio::test]
async fn waiting_and_client_left_keep_the_forwarded_path_and_only_the_last_wait() {
    for target in [0, 1] {
        let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
        let hold = if target == 0 {
            f.primary_headers_gate.write().await
        } else {
            f.primary_status.store(504, AtomicOrdering::SeqCst);
            f.backup_headers_gate.write().await
        };
        let call = f.at_target(target, f.stream_in("ours")).await;
        let store = &f.state.store;
        let snapshot = store
            .get_user_model_routing_traffic(OWNER, None, None)
            .await
            .unwrap();
        let live = &snapshot.events[0];
        assert_eq!(
            live.phase,
            crate::model_route_traffic::ModelRouteTrafficPhase::Routing
        );
        assert_eq!(live.attempts.len(), target + 1);
        let waiting = &live.attempts[target];
        assert_eq!(waiting.target_share_id, [A, B][target]);
        assert_eq!((waiting.outcome, waiting.status_code), ("waiting", None));
        long_answers::advance(70).await;
        drop(call);
        let update = store
            .get_user_model_routing_traffic(
                OWNER,
                Some(&snapshot.cursor),
                Some(&snapshot.instance_id),
            )
            .await
            .unwrap();
        let done = &update.events[0];
        assert_eq!(done.sequence, live.sequence);
        assert_eq!(
            done.answer_end,
            Some(crate::route_answers::AnswerEnd::ClientLeft)
        );
        assert_eq!(
            done.phase,
            crate::model_route_traffic::ModelRouteTrafficPhase::Interrupted
        );
        assert!(done.status_code.is_none() && done.headers_ms.is_none());
        assert_eq!(done.attempts.len(), target + 1);
        let last = &done.attempts[target];
        assert_eq!(last.target_share_id, waiting.target_share_id);
        assert_eq!((last.outcome, last.reason), ("response", None));
        assert!(
            serde_json::to_value(last)
                .unwrap()
                .get("statusCode")
                .is_none()
        );
        assert!(last.duration_ms >= 70_000);
        if target == 1 {
            for event in [live, done] {
                assert_eq!(event.attempts[0].target_share_id, A);
                assert_eq!(event.attempts[0].status_code, Some(504));
            }
        }
        drop(hold);
        // The next request skips just the Share that was stopped.
        assert_eq!(f.stream_in("ours").await.status(), 200);
        let expected = [[1, 1, 0], [2, 1, 1]][target];
        assert_eq!(f.counts()[..3], expected);
    }
}

#[tokio::test]
async fn one_share_still_sends_and_a_saved_rule_ignores_an_old_stop() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let hold = f.primary_headers_gate.write().await;
    let old = f.at_primary(f.stream_in("ours")).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    long_answers::advance(70).await;
    drop(old);
    assert_eq!(f.stops(), 0);
    let current = f.at_primary(f.stream_in("ours")).await;
    long_answers::advance(70).await;
    drop(current);
    assert_eq!(f.stops(), 1);
    drop(hold);
    assert_eq!(f.stream_in("ours").await.status(), 200);
    assert_eq!(f.counts(), [3, 0, 0, 0, 0, 0]);
    assert_eq!(f.stops(), 0);
}

#[tokio::test]
async fn a_router_cancellation_or_a_drop_after_headers_is_not_a_stop() {
    for cancel in [false, true] {
        let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
        let hold = f.primary_headers_gate.write().await;
        let call = f.at_primary(f.stream_in("ours")).await;
        long_answers::advance(70).await;
        if cancel {
            assert_eq!(
                f.state
                    .proxy
                    .force_release_share_requests(None, Some(A), "test")
                    .len(),
                1
            );
        }
        drop(hold);
        let response = call.await;
        assert_eq!(response.status(), 200);
        drop(response);
        assert_eq!(f.stops(), 0);
        assert_eq!(
            f.quota_attempts().await[0].status_code,
            Some(if cancel { 503 } else { 200 })
        );
    }
}

#[tokio::test]
async fn excluded_requests_still_show_the_share_when_stopped() {
    for (app, path, bytes) in [
        ("codex", "/v1/responses", 0),
        ("codex", "/v1/responses", MIB),
        ("claude", "/v1/messages/count_tokens", 1),
        (
            "gemini",
            "/v1beta/models/fixture-model:streamGenerateContent",
            1,
        ),
    ] {
        let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
        if app != "codex" {
            long_answers::protocols(&f).await;
            let rule = UserModelRouteInput {
                app_type: app.into(),
                ..quota::rule("*", false)
            };
            let profile = f
                .state
                .store
                .replace_user_model_routing(&f.config, OWNER, 1, vec![rule], &HashSet::new())
                .await
                .unwrap();
            f.route_id = profile.routes[0].id.clone();
        }
        let mut body = format!(
            r#"{{"model":"fixture-model","input":"test","stream":{}}}"#,
            bytes != 0
        );
        body.extend(std::iter::repeat_n(' ', bytes.saturating_sub(body.len())));
        let _hold = f.primary_headers_gate.write().await;
        let call = f
            .at_primary(f.post_json(path, Some("ours"), Body::from(body)))
            .await;
        assert_eq!(f.quota_attempts().await[0].outcome, "waiting");
        long_answers::advance(70).await;
        drop(call);
        assert_eq!(f.stops(), 0, "{path}");
        let attempt = &f.quota_attempts().await[0];
        assert_eq!(attempt.target_share_id, A);
        assert_eq!((attempt.outcome, attempt.status_code), ("response", None));
    }
}

#[tokio::test]
async fn one_small_stream_timeout_moves_new_sessions_without_opening_either_breaker() {
    let f = fixture().await;
    assert_eq!(f.time_out(f.stream_call(MIB - 1, None)).await.status(), 200);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        (attempts[0].reason, attempts[0].status_code),
        (Some("no_response"), Some(504))
    );
    assert_eq!(attempts[1].target_share_id, B);
    let profile = f.quota_profile().await;
    let [item] = profile.route_cooldowns.as_slice() else {
        panic!("expected one deferred Share")
    };
    assert_eq!(
        (item.scope, item.reason, item.target_share_id.as_str()),
        ("route", "no_response", A)
    );
    assert!((1..=300).contains(&item.remaining_secs));
    for scope in [&f.route_id, &f.target_scope().await] {
        assert!(!f.state.store.route_breakers.needs_record(
            scope,
            A,
            crate::route_breaker::BreakerOutcome::Success
        ));
    }
    assert_eq!(f.request_in_session(Some("fresh")).await.status(), 200);
    assert_eq!(f.counts(), [1, 2, 0, 0, 0, 0]);
    f.open(0);
    assert_eq!(f.quota_profile().await.route_cooldowns[0].reason, "failure");
}

#[tokio::test]
async fn only_full_stream_timeouts_count_and_large_bodies_need_two() {
    let f = fixture().await;
    {
        let _hold = f.primary_headers_gate.write().await;
        let call = f.at_primary(f.request()).await;
        long_answers::advance(91).await;
        let response = call.await;
        assert_eq!(response.status(), 200);
        long_answers::advance(510).await;
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["code"],
            "share_response_timeout"
        );
        assert_eq!(f.quota_attempts().await[0].reason, Some("no_response"));
        assert_eq!(f.held(), None);
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    }
    for held in [false, true] {
        assert_eq!(f.time_out(f.stream_call(MIB, None)).await.status(), 200);
        assert_eq!(f.held().is_some(), held);
    }
    let mut f = fixture().await;
    f.state.config.proxy_stream.response_header_timeout_secs = 35;
    f.open(0);
    f.end_cooldown(0);
    assert_eq!(f.time_out(f.stream_call(0, None)).await.status(), 200);
    assert_eq!(f.quota_attempts().await[0].reason, Some("no_response"));
    assert_eq!(f.held(), None, "the half-open probe was cut short");
}

#[tokio::test]
async fn disconnect_upload_errors_and_a_real_504_are_not_missing_headers() {
    for (code, error) in [
        (408, "request_body_idle_timeout"),
        (400, "request_body_read_error"),
        (504, ""),
        (503, "disconnect"),
    ] {
        let mut statuses = [StatusCode::OK; 6];
        statuses[0] = StatusCode::from_u16(code).unwrap();
        let mut headers = HeaderMap::new();
        if !error.is_empty() {
            headers.insert(
                crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER,
                HeaderValue::from_static(error),
            );
        }
        let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
        if error == "disconnect" {
            f.servers[0].abort();
            while !f.servers[0].is_finished() {
                tokio::task::yield_now().await;
            }
        }
        assert_eq!(f.stream_call(0, None).await.status(), 200);
        assert_eq!(f.quota_attempts().await[0].reason, None);
        assert_eq!(f.held(), None);
    }
}

#[tokio::test]
async fn a_parallel_request_can_recover_a_share_while_its_probe_is_in_flight() {
    let f = fixture().await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.open(0);
    f.end_cooldown(0);
    let hold = f.primary_headers_gate.write().await;
    let probe = f.at_primary(f.request()).await;
    let parallel = f.at_primary(f.request()).await;
    assert!(f.state.store.route_breakers.rejects(&f.route_id, A));
    drop(hold);
    assert_eq!(parallel.await.status(), 200);
    assert!(!f.state.store.route_breakers.rejects(&f.route_id, A));
    assert_eq!(probe.await.status(), 200);
    assert_eq!(f.counts(), [2, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn a_failure_counts_again_once_another_request_cleared_the_wait() {
    use crate::route_breaker::{BreakerOutcome, BreakerPermit};
    let mut statuses = [StatusCode::BAD_GATEWAY; 6];
    statuses[0] = StatusCode::TOO_MANY_REQUESTS;
    let f = QueueFixture::new([true; 6], statuses).await;
    let mut rule = quota::rule("*", false);
    (rule.target_share_id, rule.candidates) = (B.into(), vec![A.into()]);
    f.save_rules(1, vec![rule]).await;
    f.open(1);
    let hold = f.primary_headers_gate.write().await;
    let call = f.at_primary(f.request()).await;
    let breakers = &f.state.store.route_breakers;
    f.end_cooldown(1);
    let BreakerPermit::Allowed { guard: Some(guard) } = breakers.acquire(&f.route_id, B, true)
    else {
        panic!("probe unavailable")
    };
    breakers.record(&f.route_id, B, Some(guard), BreakerOutcome::Success);
    assert!(!breakers.needs_record(&f.route_id, B, BreakerOutcome::Success));
    drop(hold);
    assert_eq!(call.await.status(), 429);
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    assert!(breakers.needs_record(&f.route_id, B, BreakerOutcome::Success));
}

#[tokio::test]
async fn a_late_success_cannot_clear_a_revised_rule_or_a_new_opening() {
    use crate::route_breaker::{BreakerOutcome, BreakerPermit};
    for save in [true, false] {
        let f = fixture().await;
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        f.open(0);
        let hold = f.primary_headers_gate.write().await;
        let call = f.at_primary(f.request()).await;
        let breakers = &f.state.store.route_breakers;
        if save {
            f.save_rules(2, vec![quota::rule("*", true)]).await;
        } else {
            f.end_cooldown(0);
            let BreakerPermit::Allowed { guard: Some(guard) } =
                breakers.acquire(&f.route_id, A, true)
            else {
                panic!("probe unavailable")
            };
            breakers.record(
                &f.route_id,
                A,
                Some(guard),
                BreakerOutcome::Failure { retry_after: None },
            );
        }
        drop(hold);
        assert_eq!(call.await.status(), 200);
        assert!(breakers.is_open(&f.route_id, A));
    }
}

#[tokio::test]
async fn last_resort_streams_keep_the_full_header_wait_and_timeout_is_neutral() {
    let mut f = fixture().await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.state.config.proxy_stream.response_header_timeout_secs = 35;
    f.open(0);
    let _hold = f.primary_headers_gate.write().await;
    let call = f.at_primary(f.stream_call(0, None)).await;
    long_answers::advance(91).await;
    let response = call.await;
    assert_eq!(response.status(), 200);
    long_answers::advance(240).await;
    let bytes = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("response.failed"));
    assert_eq!(f.quota_attempts().await[0].status_code, Some(504));
    assert!(f.held().is_some(), "only a full wait counts as no response");
    assert!(f.state.store.route_breakers.is_open(&f.route_id, A));
    assert_eq!(f.counts()[0], 1);
}

#[tokio::test]
async fn one_concurrent_trial_then_any_headers_restore_the_saved_order() {
    let f = fixture().await;
    f.silence(0);
    f.state
        .store
        .model_route_runtime
        .answers
        .end_wait(&f.route_id, A);
    let hold = f.primary_headers_gate.write().await;
    let first = f.at_primary(f.stream_call(0, None)).await;
    assert!((1..=WAIT).contains(&f.held().unwrap()));
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    f.primary_status.store(400, AtomicOrdering::SeqCst);
    drop(hold);
    assert_eq!(first.await.status(), 400);
    assert_eq!(f.held(), None);
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), [2, 1, 0, 0, 0, 0]);
}

#[tokio::test]
async fn a_second_timeout_doubles_the_wait_but_cancelling_a_request_does_not_count() {
    let f = fixture().await;
    let hold = f.primary_headers_gate.write().await;
    drop(f.at_primary(f.stream_call(0, None)).await);
    drop(hold);
    assert_eq!(f.held(), None);
    f.silence(0);
    f.state
        .store
        .model_route_runtime
        .answers
        .end_wait(&f.route_id, A);
    assert_eq!(f.time_out(f.stream_call(0, None)).await.status(), 200);
    assert!((590..=600).contains(&f.held().unwrap()));
}

#[tokio::test]
async fn timeout_after_saving_cannot_restore_a_removed_share() {
    let f = fixture().await;
    let _hold = f.primary_headers_gate.write().await;
    let call = f.at_primary(f.stream_call(0, None)).await;
    f.state
        .store
        .replace_user_model_routing(
            &f.config,
            OWNER,
            1,
            vec![UserModelRouteInput {
                strategy: Default::default(),
                app_type: "codex".into(),
                requested_model: "*".into(),
                target_share_id: B.into(),
                candidates: vec![],
            }],
            &HashSet::new(),
        )
        .await
        .unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(WAIT + 1)).await;
    tokio::time::resume();
    assert_eq!(call.await.status(), 200);
    assert_eq!(f.held(), None);
}

#[tokio::test]
async fn balanced_and_sticky_picks_yield_but_a_lone_or_fully_deferred_queue_still_sends() {
    let mut f = fixture().await;
    f.set_strategy(crate::models::ModelRouteStrategy::Balanced)
        .await;
    f.silence(0);
    assert_eq!(f.request_in_session(Some("pin")).await.status(), 200);
    f.silence(1);
    assert_eq!(f.request_in_session(Some("pin")).await.status(), 200);
    assert_eq!(f.counts(), [0, 1, 1, 0, 0, 0]);
    for i in 2..6 {
        f.silence(i);
    }
    assert_eq!(f.request_in_session(Some("pin")).await.status(), 200);
    assert_eq!(f.counts(), [0, 1, 2, 0, 0, 0]);
    let profile = f
        .state
        .store
        .replace_user_model_routing(
            &f.config,
            OWNER,
            2,
            vec![UserModelRouteInput {
                strategy: Default::default(),
                app_type: "codex".into(),
                requested_model: "*".into(),
                target_share_id: A.into(),
                candidates: vec![],
            }],
            &HashSet::new(),
        )
        .await
        .unwrap();
    f.route_id = profile.routes[0].id.clone();
    f.silence(0);
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts()[0], 1);
}

#[tokio::test]
async fn a_socket_timeout_is_never_replayed_and_only_a_new_turn_can_move() {
    let f = fixture().await;
    let first = || f.stream_call(0, Some(responses_ws::Turn::first()));
    assert_eq!(f.time_out(first()).await.status(), 504);
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    assert_eq!(first().await.status(), 200);
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    let mut delta = responses_ws::Turn::first();
    delta.parent = true;
    let route = f.state.proxy.route_by_share_id(A).await.unwrap();
    delta.expected = responses_ws::DirectBinding::from_route(&route);
    assert_eq!(delta.pinned(), Some(A));
    assert_eq!(f.stream_call(0, Some(delta)).await.status(), 200);
    assert_eq!(f.counts(), [2, 1, 0, 0, 0, 0]);
}

#[tokio::test]
async fn maintenance_still_goes_behind_a_silent_alternative() {
    use crate::share_daily::maintenance;
    let f = fixture().await;
    let c = f.state.store.conn.lock().await;
    // Read an isolated historical window. None of the fixture's live requests
    // are inside it, and the alternative belongs to a different installation.
    c.execute("INSERT INTO market_maintenance(id,installation_id,seller,request_key,start_ms,end_ms,reason,status,created_ms,updated_ms)
        SELECT 'work', installation_id, 's','request-0001',1,900001,'move','open',1,1 FROM shares WHERE share_id='queue-0'", []).unwrap();
    maintenance::refresh(&c, 1).unwrap();
    let plan = maintenance::snapshot();
    maintenance::refresh(&c, 900001).unwrap();
    let ids = [A, "other"];
    let answers = &f.state.store.model_route_runtime.answers;
    answers.no_response_for_test(&f.route_id, ids[1]);
    let mut queue = VecDeque::from([1, 0]);
    let mut sticky = Some(1);
    answers.defer(
        &f.route_id,
        None,
        &mut queue,
        &mut sticky,
        &HashSet::new(),
        |i| ids[i],
    );
    assert_eq!(queue, [0, 1]);
    plan.defer(&mut queue, &mut sticky, |i| ids[i], 1);
    assert_eq!(queue, [1, 0]);
}

#[tokio::test]
async fn a_token_count_neither_claims_the_trial_nor_clears_a_silent_share() {
    let mut f = fixture().await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            r#"UPDATE shares SET enabled_claude=1,
                bindings_json='{"claude":"fixture-provider","codex":"fixture-provider"}' WHERE share_id='queue-0';
            INSERT INTO share_bindings(share_id,app_type,provider_id) VALUES('queue-0','claude','fixture-provider');"#,
        )
        .unwrap();
    let route = UserModelRouteInput {
        strategy: Default::default(),
        app_type: "claude".into(),
        requested_model: "*".into(),
        target_share_id: A.into(),
        candidates: vec![],
    };
    let profile = f
        .state
        .store
        .replace_user_model_routing(&f.config, OWNER, 1, vec![route], &HashSet::new())
        .await
        .unwrap();
    f.route_id = profile.routes[0].id.clone();
    let count = || f.send_with_headers("/v1/messages/count_tokens", &[]);
    f.silence(0);
    assert_eq!(count().await.status(), 200);
    assert!(f.held().is_some(), "a token count is not an answer");
    f.state
        .store
        .model_route_runtime
        .answers
        .end_wait(&f.route_id, A);
    let hold = f.primary_headers_gate.write().await;
    let call = f.at_primary(count()).await;
    assert_eq!(f.held(), None, "the trial is left for a real request");
    drop(hold);
    assert_eq!(call.await.status(), 200);
    let hold = f.primary_headers_gate.write().await;
    let call = f.at_primary(f.send_with_headers("/v1/messages", &[])).await;
    assert!(f.held().is_some(), "a real request claims it");
    drop(hold);
    assert_eq!(call.await.status(), 200);
    assert_eq!(f.held(), None);
}
