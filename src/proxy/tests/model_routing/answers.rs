use super::*;
use crate::model_route_traffic::{ModelRouteTrafficHeaders, ModelRouteTrafficStart};
use crate::route_answers::AnswerEnd;

const OWNER: &str = "owner@example.com";
const FAILED: &str = "event: response.failed\ndata: {\"response\":{\"status\":\"failed\"}}\n\n";

impl QueueFixture {
    async fn cooldowns(&self) -> Vec<crate::models::ModelRouteCooldown> {
        self.state
            .store
            .get_user_model_routing(&self.config, OWNER, &HashSet::new())
            .await
            .unwrap()
            .route_cooldowns
    }

    fn defer_answer(&self, i: usize) {
        self.state
            .store
            .model_route_runtime
            .answers
            .defer_for_test(&self.route_id, &format!("queue-{i}"));
    }
}

#[tokio::test]
async fn failure_before_immediate_drop_counts_once_and_the_session_moves_on_request_three() {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, "text/event-stream".parse().unwrap());
    let f =
        QueueFixture::with_responses([true; 6], [StatusCode::OK; 6], headers, FAILED, Some("{}"))
            .await;
    let store = &f.state.store;
    let send = || f.request_in_session(Some("retry"));
    let mut first = send().await.into_body().into_data_stream();
    assert_eq!(first.next().await.unwrap().unwrap(), FAILED);
    drop(first);
    assert!(f.cooldowns().await.is_empty());
    assert_eq!(
        axum::body::to_bytes(send().await.into_body(), 4096)
            .await
            .unwrap(),
        FAILED
    );
    assert_eq!(f.counts(), [2, 0, 0, 0, 0, 0]);
    let held = f.cooldowns().await;
    assert_eq!(held.len(), 1);
    assert_eq!((held[0].scope, held[0].reason), ("route", "unfinished"));
    assert!((1..=300).contains(&held[0].remaining_secs));
    for scope in [&f.route_id, &f.target_scope().await] {
        assert!(!store.route_breakers.needs_record(
            scope,
            "queue-0",
            crate::route_breaker::BreakerOutcome::Success
        ));
    }
    assert_eq!(
        axum::body::to_bytes(send().await.into_body(), 4096)
            .await
            .unwrap(),
        "{}"
    );
    let events = store
        .get_user_model_routing_traffic(OWNER, None, None)
        .await
        .unwrap()
        .events;
    assert_eq!(events.len(), 3);
    for event in &events[..2] {
        assert_eq!(event.answer_end, Some(AnswerEnd::UpstreamError));
        assert_eq!(event.status_code, Some(200));
        assert_eq!(event.attempts.len(), 1);
    }
    assert_eq!(events[2].answer_end, None);
    store
        .model_route_runtime
        .answers
        .end_wait(&f.route_id, "queue-0");
    assert!(f.cooldowns().await.is_empty());
    assert_eq!(send().await.status(), StatusCode::OK);
    assert_eq!(f.counts(), [2, 2, 0, 0, 0, 0]);
}

#[tokio::test]
async fn demotion_never_excludes_the_only_or_last_working_share() {
    let mut statuses = [StatusCode::BAD_GATEWAY; 6];
    statuses[0] = StatusCode::OK;
    let mut f = QueueFixture::new([true, true, true, false, false, false], statuses).await;
    f.defer_answer(0);
    f.open(2);
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(
        f.seen
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.0)
            .collect::<Vec<_>>(),
        [1, 0]
    );
    f.defer_answer(2);
    assert_eq!(
        f.cooldowns()
            .await
            .iter()
            .filter(|c| c.target_share_id == "queue-2")
            .map(|c| c.reason)
            .collect::<Vec<_>>(),
        ["failure"]
    );
    for i in 0..6 {
        f.defer_answer(i);
    }
    assert!(f.cooldowns().await.iter().all(|c| c.reason != "unfinished"));
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(f.counts(), [2, 1, 0, 0, 0, 0]);

    let profile = f
        .state
        .store
        .replace_user_model_routing(
            &f.config,
            OWNER,
            1,
            vec![UserModelRouteInput {
                strategy: Default::default(),
                app_type: "codex".into(),
                requested_model: "*".into(),
                target_share_id: "queue-0".into(),
                candidates: vec![],
            }],
            &HashSet::new(),
        )
        .await
        .unwrap();
    f.route_id = profile.routes[0].id.clone();
    f.defer_answer(0);
    assert!(f.cooldowns().await.is_empty());
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(f.counts()[0], 3);
}

#[test]
fn token_counts_are_not_answers() {
    for path in [
        "/v1/messages/count_tokens?beta=true",
        "/v1/responses/input_tokens",
        "/v1beta/models/gemini:countTokens",
    ] {
        assert!(is_token_count_path(path), "{path}");
    }
    for path in ["/v1/messages", "/v1/responses", "/v1/responses/compact"] {
        assert!(!is_token_count_path(path), "{path}");
    }
}

#[tokio::test]
async fn balanced_first_pick_is_also_deferred() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.set_strategy(crate::models::ModelRouteStrategy::Balanced)
        .await;
    f.defer_answer(0);
    assert_eq!(
        f.request_in_session(Some("balanced")).await.status(),
        StatusCode::OK
    );
    assert_eq!(f.counts(), [0, 1, 0, 0, 0, 0]);
}

#[tokio::test]
async fn a_request_error_or_unmarked_chat_end_leaves_the_unfinished_streak_alone() {
    let rejected = "event: response.failed\ndata: {\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"context_length_exceeded\"}}}\n\n";
    for (path, body, end) in [
        ("/v1/responses", rejected, Some(AnswerEnd::Rejected)),
        ("/v1/chat/completions", "data: {}\n\n", None),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, "text/event-stream".parse().unwrap());
        let f =
            QueueFixture::with_responses([true; 6], [StatusCode::OK; 6], headers, body, None).await;
        let store = &f.state.store;
        let user = store.ensure_user_by_email(OWNER).await.unwrap();
        let route = store
            .resolve_user_model_route(&user.id, OWNER, "codex", "test")
            .await
            .unwrap()
            .unwrap();
        let miss = || RouteAnswer::new(store, &route, None).record("upstream_error");
        miss();
        let response = call_with_key(&f, "api", path, Some(&f.token)).await;
        assert_eq!(response.status(), 200);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap(),
            body
        );
        let traffic = store
            .get_user_model_routing_traffic(OWNER, None, None)
            .await
            .unwrap();
        assert_eq!(traffic.events[0].answer_end, end);
        assert!(f.cooldowns().await.is_empty());
        miss();
        assert_eq!(f.cooldowns().await[0].reason, "unfinished");
    }
}

#[tokio::test]
async fn pump_distinguishes_explicit_limits_missing_terminals_and_neutral_stops() {
    use ProxyStreamProtocol::{AnthropicMessages, OpenAiChat, OpenAiResponses};
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let store = &f.state.store;
    let user = store.ensure_user_by_email(OWNER).await.unwrap();
    let route = store
        .resolve_user_model_route(&user.id, OWNER, "codex", "fixture-model")
        .await
        .unwrap()
        .unwrap();
    let answer = || RouteAnswer::new(store, &route, None);
    let deferred = || {
        !store
            .model_route_runtime
            .answers
            .deferred(&route.route_id, ["queue-0", "queue-1"].into_iter())
            .is_empty()
    };
    let pump = |protocol: Option<ProxyStreamProtocol>,
                frames: Vec<Result<Bytes, std::io::Error>>,
                pending: bool,
                hard: bool| {
        let a = answer();
        let stream = proxy_response_body_stream(
            futures_util::stream::iter(frames)
                .chain(futures_util::stream::pending().take(usize::from(pending))),
            protocol,
            protocol.is_some(),
            StreamOutput::default(),
            ProxyResponseTimeouts {
                first_event: if pending && !hard {
                    Duration::from_millis(20)
                } else {
                    Duration::from_secs(1)
                },
                idle: Duration::from_secs(1),
                downstream_stall: Duration::from_secs(1),
                max_lifetime: if hard {
                    Duration::ZERO
                } else {
                    Duration::from_secs(3)
                },
            },
            f.state.metrics.clone(),
            ProxyResponseLifecycle {
                answer: Some(a.clone()),
                ..Default::default()
            },
        );
        let mut response = Response::new(Body::from_stream(stream));
        response.extensions_mut().insert(a);
        let sequence = store.model_route_runtime.next_sequence().unwrap();
        let traffic = store
            .model_route_traffic
            .begin(
                "pump",
                sequence,
                ModelRouteTrafficStart {
                    app_type: "codex".into(),
                    requested_model: "fixture-model".into(),
                    token_count: false,
                    route_id: Some(route.route_id.clone()),
                    revision: Some(route.revision),
                    matched_wildcard: true,
                    agent: Default::default(),
                },
            )
            .unwrap();
        traffic.headers(ModelRouteTrafficHeaders {
            status_code: 200,
            target_share_id: Some("queue-0".into()),
            position: Some(0),
            continued_search: false,
            attempts: vec![],
        });
        traffic.attach(response).into_body()
    };
    let last = || {
        let snapshot = store.model_route_traffic.snapshot("pump", None, None);
        serde_json::to_value(snapshot.events.last().unwrap()).unwrap()
    };
    let frame = |protocol, s: &'static str| {
        pump(
            Some(protocol),
            vec![Ok(Bytes::from_static(s.as_bytes()))],
            false,
            false,
        )
    };
    let drain = |body| async move {
        let _ = axum::body::to_bytes(body, 4096).await;
    };

    drain(frame(OpenAiResponses, FAILED)).await;
    assert_eq!(last()["answerEnd"], "upstream_error");
    drop(pump(Some(OpenAiResponses), vec![], true, false));
    assert_eq!(last()["answerEnd"], "client_left");
    for s in [
        "event: error\ndata: {\"error\":{\"type\":\"invalid_request_error\"}}\n\n",
        "event: response.failed\ndata: {\"response\":{\"error\":{\"code\":\"content_policy_violation\"}}}\n\n",
        "event: response.cancelled\ndata: {}\n\n",
    ] {
        drain(frame(OpenAiResponses, s)).await;
        if s.starts_with("event: response.cancelled") {
            assert!(last().get("answerEnd").is_none());
        } else {
            assert_eq!(last()["answerEnd"], "rejected");
        }
    }
    drain(pump(Some(OpenAiResponses), vec![], true, true)).await;
    assert_eq!(last()["answerEnd"], "too_long");
    drain(frame(OpenAiChat, "data: {}\n\n")).await;
    assert!(!deferred());
    drain(frame(AnthropicMessages, "data: {}\n\n")).await;
    assert_eq!(last()["answerEnd"], "ended_early");
    assert!(deferred(), "neutral outcomes kept the first failure");
    drain(frame(
        OpenAiResponses,
        "event: response.incomplete\ndata: {}\n\n",
    ))
    .await;
    assert!(last().get("answerEnd").is_none());
    assert!(!deferred());

    let text = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n";
    let raw = axum::body::to_bytes(frame(OpenAiResponses, text), 4096)
        .await
        .unwrap();
    let failure = raw.strip_prefix(text.as_bytes()).unwrap();
    assert!(failure.starts_with(b"event: response.failed\n"));
    assert!(String::from_utf8_lossy(failure).contains("router_upstream_stream_failed"));
    assert_eq!(last()["answerEnd"], "ended_early");
    assert!(!deferred());
    drain(pump(
        None,
        vec![
            Ok(Bytes::from_static(b"{")),
            Err(std::io::Error::other("reset")),
        ],
        false,
        false,
    ))
    .await;
    assert_eq!(last()["answerEnd"], "connection_lost");
    assert!(deferred());
    drain(frame(
        OpenAiResponses,
        "event: response.completed\ndata: {}\n\n",
    ))
    .await;
    assert!(!deferred());
    // Closing right after the last event is still a finished answer.
    let mut done =
        frame(OpenAiResponses, "event: response.completed\ndata: {}\n\n").into_data_stream();
    done.next().await.unwrap().unwrap();
    drop(done);
    assert_eq!(last()["phase"], "complete");
    assert!(last().get("answerEnd").is_none());
    drain(pump(Some(OpenAiResponses), vec![], true, false)).await;
    assert_eq!(last()["answerEnd"], "timeout");
    assert!(!deferred());
    answer().record("protocol_error");
    assert!(deferred());
    let late = answer();
    store
        .replace_user_model_routing(&f.config, OWNER, 1, vec![], &HashSet::new())
        .await
        .unwrap();
    late.record("upstream_error");
    assert!(!deferred());
}
