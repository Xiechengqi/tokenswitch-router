use super::*;
use long_answers::advance;
use tokio::time::Instant as Clock;

const PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 17777);
const PATH: &str = "/v1/responses";
const PING: &str = ": keepalive\n\n";
const DONE: &str = "data: {\"type\":\"response.completed\"}\r\n\r\n";

const STREAMS: [(ProxyStreamProtocol, &str, &str, &str); 3] = [
    (
        ProxyStreamProtocol::OpenAiResponses,
        "event: response.created\r\ndata: {\"type\":\"response.created\"}\r\n\r\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n",
        "data: {\"type\":\"response.completed\"}\n\n",
    ),
    (
        ProxyStreamProtocol::AnthropicMessages,
        "event: message_start\ndata: {\"type\":\"message_start\"}\n\n",
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"hello\"}}\n\n",
        "event: message_stop\ndata: {}\n\n",
    ),
    (
        ProxyStreamProtocol::OpenAiChat,
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
        "data: [DONE]\n\n",
    ),
];

async fn timed_stream(protocol: ProxyStreamProtocol, input: &[(u64, &'static str)]) -> Vec<u64> {
    let start = Clock::now();
    let schedule = input.to_vec();
    let upstream = async_stream::stream! {
        for (at, chunk) in schedule {
            tokio::time::sleep_until(start + Duration::from_secs(at)).await;
            yield Ok::<_, std::io::Error>(chunk);
        }
        tokio::time::sleep(long_answer::INTERVAL * 2).await;
    };
    let mut stream = long_answer::sse(
        protocol,
        std::future::ready(Body::from_stream(upstream)),
        long_answer::Comments::IfSilent(start + Duration::from_secs(90)),
    )
    .into_data_stream();
    let mut comments = Vec::new();
    let mut original = input.iter();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.unwrap();
        let at = start.elapsed().as_secs();
        if chunk == PING {
            comments.push(at);
        } else {
            // Even fragments reach the caller at the original time, unchanged.
            let &(when, bytes) = original.next().unwrap();
            assert_eq!(at, when);
            assert_eq!(chunk, bytes);
        }
    }
    assert!(original.next().is_none());
    comments
}

#[tokio::test(start_paused = true)]
async fn opening_events_keep_the_idle_timer_until_content_in_all_three_protocols() {
    for (protocol, opening, content, end) in STREAMS {
        assert_eq!(
            timed_stream(protocol, &[(1, opening), (200, content), (231, end)]).await,
            [90, 105, 120, 135, 150, 165, 180, 195, 215, 230]
        );
        assert_eq!(
            timed_stream(protocol, &[(80, opening), (100, content), (101, end)]).await,
            [95]
        );
        assert!(
            timed_stream(protocol, &[(1, opening), (10, content), (110, end)])
                .await
                .is_empty()
        );
        let (head, tail) = opening.split_at(opening.len() - 1);
        assert_eq!(
            timed_stream(
                protocol,
                &[(70, head), (100, tail), (121, content), (122, end)]
            )
            .await,
            [115]
        );
    }
}

#[tokio::test(start_paused = true)]
async fn only_recognised_openings_can_start_comments() {
    use ProxyStreamProtocol::*;
    for (protocol, opening) in [
        (
            OpenAiResponses,
            "data: {\"type\":\"response.queued\"}\n\ndata: {\"type\":\"response.in_progress\"}\n\n",
        ),
        (
            AnthropicMessages,
            "event: ping\ndata: {\"type\":\"ping\"}\n\n",
        ),
        (
            OpenAiChat,
            "data: {\"choices\":[{\"delta\":{\"content\":\"\"},\"finish_reason\":null},{\"delta\":{}}]}\n\n",
        ),
    ] {
        assert_eq!(
            timed_stream(
                protocol,
                &[
                    (1, opening),
                    (80, ": upstream\r\n\r\n"),
                    (100, "event: error\ndata: {}\n\n")
                ]
            )
            .await,
            [95]
        );
    }
    for (protocol, data) in [
        (OpenAiResponses, "event: response.created\ndata: broken\n\n"),
        (
            OpenAiResponses,
            "data: {\"type\":\"response.created\"}\n\ndata: {\"type\":\"unknown\"}\n\n",
        ),
        (
            AnthropicMessages,
            "event: error\ndata: {\"type\":\"error\"}\n\n",
        ),
        (
            OpenAiChat,
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        ),
        (
            OpenAiChat,
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}},{\"delta\":{\"tool_calls\":[{}]}}]}\n\n",
        ),
        (
            OpenAiChat,
            "data: {\"choices\":[{\"delta\":{\"function_call\":{\"name\":\"lookup\"}}}]}\n\n",
        ),
        (
            OpenAiChat,
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\"}}]}\n\n",
        ),
        (
            OpenAiChat,
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"thinking\"}}]}\n\n",
        ),
        (
            OpenAiChat,
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"},\"error\":{\"message\":\"failed\"}}]}\n\n",
        ),
        (OpenAiChat, "data: {\"choices\":[]}\n\n"),
    ] {
        assert!(
            timed_stream(protocol, &[(1, data), (120, ": end\n\n")])
                .await
                .is_empty(),
            "{data}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn stream_budget_starts_after_upload_excludes_queues_and_keeps_config_limits() {
    let mut config = ProxyStreamConfig::default();
    assert_eq!(
        ProxyResponseTimeouts::text_stream(&config)
            .first_event
            .as_secs(),
        330
    );
    let start =
        long_answer::StreamWait::new(ProxyStreamProtocol::OpenAiResponses, Clock::now(), false);
    tokio::time::advance(Duration::from_secs(150)).await;
    start.exclude(Duration::from_secs(30));
    assert_eq!(start.remaining(&config).as_secs(), 210);
    config.response_header_timeout_secs = 400;
    config.first_event_timeout_secs = 450;
    assert_eq!(start.remaining(&config).as_secs(), 280);
    assert_eq!(
        ProxyResponseTimeouts::text_stream(&config)
            .first_event
            .as_secs(),
        450
    );
    config.max_request_lifetime_secs = 200;
    assert_eq!(start.remaining(&config).as_secs(), 80);
    assert_eq!(
        ProxyResponseTimeouts::text_stream(&config)
            .first_event
            .as_secs(),
        200
    );
}

#[tokio::test(start_paused = true)]
async fn stream_watchdog_allows_late_headers_and_body_without_extending_idle() {
    let proxy = ProxyRegistry::default();
    let config = ProxyStreamConfig {
        idle_timeout_secs: 40,
        ..Default::default()
    };
    let permit = proxy
        .try_acquire_share_permit("late", "share", Some("codex"), 1, None)
        .await
        .unwrap();
    permit.text_stream();
    let stale = |secs| {
        let registry = proxy.share_requests.lock();
        let e = &registry.running[&permit.lease_id];
        stale_share_request_reason(e, &config, e.phase_started_at + Duration::from_secs(secs))
    };
    assert_eq!(stale(299), None);
    assert_eq!(stale(329), None);
    assert_eq!(stale(330), Some("response_header_timeout"));
    permit.mark_response_headers_received();
    assert_eq!(stale(200), None);
    assert_eq!(stale(329), None);
    assert_eq!(stale(330), Some("first_event_timeout"));
    permit.record_progress();
    assert_eq!(stale(40), Some("business_idle_timeout"));
}

#[tokio::test]
async fn only_user_text_streams_get_the_longer_start_including_image_tools() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    for (path, body, eligible) in [
        (
            PATH,
            r#"{"stream":true,"tools":[{"type":"image_generation"}]}"#,
            true,
        ),
        ("/openai/v1/chat/completions", r#"{"stream":true}"#, true),
        ("/claude/v1/messages", r#"{"stream":true}"#, true),
        (PATH, r#"{"stream":true,"modalities":["audio"]}"#, false),
        (PATH, r#"{"stream":null}"#, false),
        ("/v1/messages/count_tokens", r#"{"stream":true}"#, false),
        (
            "/v1beta/models/m:streamGenerateContent",
            r#"{"stream":true}"#,
            false,
        ),
        ("/v1/models/m:generateContent", r#"{"stream":true}"#, false),
        ("/v1/responses/compact", r#"{"stream":true}"#, false),
        ("/v1/responses/resp_1", r#"{"stream":true}"#, false),
    ] {
        let mut req = Request::builder()
            .method("POST")
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let context = BodyContext::attach(&mut req, PEER);
        let (mut parts, _) = req.into_parts();
        if long_answer::user_text(&parts, PEER) && long_answer::json_app(path).is_some() {
            let wait = context.answer_wait.get_or_init(Default::default);
            wait.inspect(
                &f.state,
                &context,
                &parts.headers,
                &Bytes::from_static(body.as_bytes()),
                path,
                "direct",
            )
            .await;
            assert!(!wait.enabled());
        }
        assert_eq!(long_answer::stream(&parts).is_some(), eligible, "{path}");
        parts.extensions.insert(DashboardProbe("test".into()));
        assert!(!long_answer::user_text(&parts, PEER));
        parts.extensions.remove::<DashboardProbe>();
        parts.extensions.insert(responses_ws::Probe);
        assert!(!long_answer::user_text(&parts, PEER));
    }
}

#[tokio::test(start_paused = true)]
async fn headers_then_two_hundred_seconds_of_silence_can_still_finish() {
    let upstream = async_stream::stream! {
        tokio::time::sleep(Duration::from_secs(200)).await;
        yield Ok::<_, std::io::Error>(Bytes::from_static(DONE.as_bytes()));
    };
    let stream = proxy_response_body_stream(
        upstream,
        Some(ProxyStreamProtocol::OpenAiResponses),
        true,
        Default::default(),
        ProxyResponseTimeouts::text_stream(&ProxyStreamConfig::default()),
        MetricsRegistry::new(proxy_test_config("stream-start").metrics),
        Default::default(),
    );
    let start = Clock::now();
    assert_eq!(
        axum::body::to_bytes(Body::from_stream(stream), 1024)
            .await
            .unwrap(),
        DONE
    );
    assert_eq!(start.elapsed().as_secs(), 200);
}

fn sse_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, "text/event-stream".parse().unwrap());
    headers.insert("x-request-id", "native".parse().unwrap());
    headers
}

#[tokio::test]
async fn comments_leave_first_token_usage_attempt_and_health_unchanged() {
    use crate::db::OptionalExtension;
    for (protocol, opening, content, end) in STREAMS {
        let path = match protocol {
            ProxyStreamProtocol::OpenAiResponses => PATH,
            ProxyStreamProtocol::OpenAiChat => "/v1/chat/completions",
            _ => "/v1/messages",
        };
        let mut baseline = None;
        for comments in [false, true] {
            let release = Arc::new(tokio::sync::Notify::new());
            let gate = release.clone();
            let mut f = QueueFixture::with_body(
                [true; 6],
                [StatusCode::OK; 6],
                sse_headers(),
                move || {
                    let gate = gate.clone();
                    Body::from_stream(async_stream::stream! {
                        yield Ok::<_, std::io::Error>(opening);
                        gate.notified().await;
                        yield Ok(content);
                        yield Ok(end);
                    })
                },
                (sse_headers(), DONE),
            )
            .await;
            let mut cfg = f.config.metrics.clone();
            cfg.enabled = true;
            f.state.metrics = MetricsRegistry::new(cfg);
            let store = &f.state.store;
            // An invited buyer has a separate Router-side usage observation.
            store
                .ensure_user_by_email("seller@example.org")
                .await
                .unwrap();
            store.conn.lock().await.execute_batch(
                r#"UPDATE shares SET owner_email='seller@example.org',
                    user_grants_json='{"owner@example.com":{"email":"owner@example.com","role":"shareto"}}'
                    WHERE share_id='queue-0'"#,
            ).unwrap();
            let mut rule = quota::rule("*", false);
            if protocol == ProxyStreamProtocol::AnthropicMessages {
                long_answers::protocols(&f).await;
                rule.app_type = "claude".into();
            }
            f.save_rules(1, vec![rule]).await;
            let mut req = Request::builder()
                .method("POST")
                .uri(path)
                .header(header::HOST, format!("api.{}", f.config.tunnel_domain))
                .header(header::AUTHORIZATION, format!("Bearer {}", f.token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"model":"fixture-model","input":"hello","stream":true}"#,
                ))
                .unwrap();
            let response = if comments {
                user_model_proxy_handler(State(f.state.clone()), ConnectInfo(PEER), req).await
            } else {
                // Bypass just the HTTP keep-open wrapper, retaining the same stream budget.
                BodyContext::attach(&mut req, PEER)
                    .answer_wait
                    .get_or_init(Default::default);
                user_model_proxy_handler_inner(f.state.clone(), PEER, req).await
            };
            assert_eq!(response.status(), 200);
            let mut body = response.into_body().into_data_stream();
            assert_eq!(body.next().await.unwrap().unwrap(), opening);
            let start = Clock::now();
            advance(90).await;
            if comments {
                assert_eq!(body.next().await.unwrap().unwrap(), PING);
            }
            assert!(futures_util::poll!(body.next()).is_pending());
            assert_eq!(f.state.metrics.llm_inflight(), 1);
            advance(110).await;
            let first_token_secs = start.elapsed().as_secs();
            release.notify_one();
            assert_eq!(after_comments(body).await, format!("{content}{end}"));
            let attempts = f.quota_attempts().await;
            assert_eq!(attempts.len(), 1);
            let a = &attempts[0];
            assert_eq!(a.status_code, Some(200));
            let (id, input, output, successes, source): (String, i64, i64, i64, String) =
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        if let Some(row) = store.conn.lock().await.query_row(
                            "SELECT u.request_id,u.input_count,u.output_count,json_array_length(h.success_times_json),h.last_source
                             FROM usage_observations u JOIN share_request_health_evidence h
                             ON h.last_request_id=u.request_id WHERE h.share_id='queue-0'",
                            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
                        ).optional().unwrap() { break row; }
                        tokio::task::yield_now().await;
                    }
                }).await.unwrap();
            assert!(input > 0 && output > 0);
            assert_eq!((successes, source.as_str()), (1, "router_proxy"));
            // Only the Client log supplies TTFT and billed usage. First project
            // the Router's own observation to check that it reported neither.
            let metrics = &f.state.metrics;
            metrics.project_once(store, &mut None).await.unwrap();
            let before = metrics.store().llm_snapshot(300).await.unwrap();
            assert_eq!(
                (before.ttft_sample_count, before.usage.total_tokens),
                (0, None)
            );
            let mut log = crate::store::tests::test_share_request_log_entry(
                &id,
                "queue-0",
                Utc::now().timestamp() - first_token_secs as i64,
            );
            log.is_streaming = true;
            log.stream_status = Some("completed".into());
            log.first_token_ms = Some(first_token_secs * 1000);
            log.latency_ms = first_token_secs * 1000 + 10;
            log.usage_revision = 1;
            metrics.record_llm_request(crate::metrics::share_metric(&log, None).unwrap());
            metrics.project_once(store, &mut None).await.unwrap();
            let snapshot = metrics.store().llm_snapshot(300).await.unwrap();
            assert_eq!(snapshot.ttft_sample_count, 1);
            assert_eq!(snapshot.p95_ttft_ms, Some(200_000));
            assert_eq!(snapshot.usage.total_tokens, Some(3));
            let record = (
                snapshot.p95_ttft_ms,
                snapshot.usage.total_tokens,
                input,
                output,
                a.target_share_id.clone(),
                a.position,
                a.outcome,
                a.status_code,
                a.reason,
                a.retries,
                successes,
                source,
            );
            if comments {
                assert_eq!(baseline, Some(record));
            } else {
                baseline = Some(record);
            }
        }
    }
}

async fn fixture(online: [bool; 6], status: u16) -> QueueFixture {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::from_u16(status).unwrap();
    QueueFixture::with_replies(
        online,
        statuses,
        (sse_headers(), DONE),
        (sse_headers(), DONE),
    )
    .await
}

fn direct(f: &QueueFixture, path: &str, image: bool) -> impl Future<Output = Response> + use<> {
    let mut value = serde_json::json!({"model":"fixture-model","input":"fixture","stream":true});
    if image {
        value["tools"] = serde_json::json!([{"type":"image_generation"}]);
    }
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::HOST, format!("queue-0.{}", f.config.tunnel_domain))
        .header(header::AUTHORIZATION, format!("Bearer {}", f.token))
        .header(header::ACCEPT_LANGUAGE, "en")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(value.to_string()))
        .unwrap();
    proxy_handler(State(f.state.clone()), ConnectInfo(PEER), req)
}

async fn open(
    f: &QueueFixture,
    request: impl Future<Output = Response>,
) -> axum::body::BodyDataStream {
    let mut call = f.at_target(0, request).await;
    advance(89).await;
    assert!(futures_util::poll!(&mut call).is_pending());
    advance(1).await;
    let r = with_unified_api_cors(call.await);
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()[header::CONTENT_TYPE], "text/event-stream");
    assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store, no-transform");
    assert_eq!(r.headers()["x-accel-buffering"], "no");
    for name in [header::CONTENT_ENCODING, header::CONTENT_LENGTH] {
        assert!(!r.headers().contains_key(name));
    }
    let mut body = r.into_body().into_data_stream();
    assert_eq!(body.next().await.unwrap().unwrap(), PING);
    assert!(futures_util::poll!(body.next()).is_pending());
    body
}

#[tokio::test]
async fn direct_answers_at_150_and_290_follow_the_comments() {
    for seconds in [150, 290] {
        let f = fixture([true; 6], 200).await;
        let hold = f.primary_headers_gate.write().await;
        let mut body = open(&f, direct(&f, PATH, false)).await;
        let mut now = 90;
        while now + 15 < seconds {
            advance(15).await;
            assert_eq!(body.next().await.unwrap().unwrap(), PING);
            now += 15;
        }
        advance(seconds - now).await;
        drop(hold);
        loop {
            let chunk = body.next().await.unwrap().unwrap();
            if chunk == PING {
                continue;
            }
            assert_eq!(chunk, DONE);
            assert!(body.next().await.is_none());
            break;
        }
        assert_eq!(f.counts()[0], 1);
    }
}

#[tokio::test]
async fn fast_and_image_tool_replies_keep_native_status_headers_and_bytes() {
    for (image, seconds) in [(false, 89), (true, 290)] {
        let f = fixture([true; 6], 201).await;
        let hold = f.primary_headers_gate.write().await;
        let mut call = f.at_target(0, direct(&f, PATH, image)).await;
        advance(seconds).await;
        assert!(futures_util::poll!(&mut call).is_pending());
        drop(hold);
        let r = with_unified_api_cors(call.await);
        assert_eq!(r.status(), 201);
        assert_eq!(r.headers()["x-request-id"], "native");
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
        assert!(!r.headers().contains_key("x-accel-buffering"));
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 1024).await.unwrap(),
            DONE
        );
    }
}

#[tokio::test(start_paused = true)]
async fn last_attempt_has_the_larger_budget_but_short_probes_stay_short() {
    let cfg = ProxyStreamConfig::default();
    let stream =
        long_answer::StreamWait::new(ProxyStreamProtocol::OpenAiResponses, Clock::now(), false);
    let secs = Duration::from_secs;
    tokio::time::advance(secs(120)).await;
    assert_eq!(stream.last_budget(&cfg, Some(secs(120))), secs(210));
    let capped = ProxyStreamConfig {
        max_request_lifetime_secs: 150,
        ..Default::default()
    };
    assert_eq!(stream.last_budget(&capped, Some(secs(200))), secs(150));
    assert_eq!(probe_header_timeout(stream.remaining(&cfg), 10), secs(30));
    tokio::time::advance(secs(150)).await;
    assert_eq!(stream.last_budget(&cfg, Some(secs(100))), secs(100));
    tokio::time::advance(secs(52)).await;
    assert!(stream.last_budget(&cfg, Some(secs(3))) < MODEL_ROUTE_MIN_FAILOVER_HEADER_WAIT);
}

#[tokio::test]
async fn preparation_cannot_leave_a_first_send_with_one_second_and_blame_the_share() {
    for unified in [false, true] {
        let f = fixture([true; 6], 200).await;
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        let host = if unified { "api" } else { "queue-0" };
        let raw = Bytes::from_static(br#"{"model":"fixture-model","input":"hello","stream":true}"#);
        let mut req = Request::builder()
            .method("POST")
            .uri(PATH)
            .header(header::HOST, format!("{host}.{}", f.config.tunnel_domain))
            .header(header::AUTHORIZATION, format!("Bearer {}", f.token))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(raw.clone()))
            .unwrap();
        let context = BodyContext::attach(&mut req, PEER);
        let wait = context.answer_wait.get_or_init(Default::default);
        wait.inspect(&f.state, &context, req.headers(), &raw, PATH, "direct")
            .await;
        advance(329).await;
        let r = long_answer::run(f.state.clone(), PEER, req, unified).await;
        let frame = after_comments(r.into_body().into_data_stream()).await;
        assert!(frame.contains("budget_exhausted"), "{frame}");
        if unified {
            let attempts = f.quota_attempts().await;
            assert_eq!(attempts.len(), 1);
            let a = &attempts[0];
            assert_eq!(
                (a.outcome, a.reason, a.status_code),
                ("budget_exhausted", None, None)
            );
        }
        assert_eq!(f.counts(), [0; 6]);
        assert_eq!(f.held(), None);
    }
}

#[tokio::test]
async fn inactive_or_cooling_backup_gives_primary_the_full_window() {
    for online in [false, true] {
        let mut targets = [true; 6];
        targets[1] = online;
        let f = fixture(targets, 200).await;
        f.save_rules(1, vec![quota::rule("*", true)]).await;
        if online {
            f.open(1);
        }
        let hold = f.primary_headers_gate.write().await;
        let mut body = open(&f, f.stream_call(0, None)).await;
        advance(200).await;
        assert_eq!(body.next().await.unwrap().unwrap(), PING);
        assert!(futures_util::poll!(body.next()).is_pending());
        drop(hold);
        assert_eq!(body.next().await.unwrap().unwrap(), DONE);
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
        assert_eq!(f.quota_attempts().await[0].status_code, Some(200));
    }
}

#[tokio::test]
async fn usable_backup_takes_over_at_120_and_answers_at_200() {
    let f = fixture([true; 6], 200).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    let _first = f.primary_headers_gate.write().await;
    let second = f.backup_headers_gate.write().await;
    let mut body = open(&f, f.stream_call(0, None)).await;
    advance(29).await;
    assert_eq!(body.next().await.unwrap().unwrap(), PING);
    assert_eq!(f.counts()[1], 0);
    advance(1).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while f.counts()[1] == 0 {
            assert!(futures_util::poll!(body.next()).is_pending());
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let attempts = f.quota_attempts().await;
    assert_eq!(
        (attempts[0].status_code, attempts[0].reason),
        (Some(504), Some("no_response"))
    );
    assert!(
        f.quota_profile()
            .await
            .route_cooldowns
            .iter()
            .any(|c| c.reason == "no_response")
    );
    advance(80).await;
    assert_eq!(body.next().await.unwrap().unwrap(), PING);
    drop(second);
    assert_eq!(body.next().await.unwrap().unwrap(), DONE);
    assert!(body.next().await.is_none());
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    assert_eq!(f.quota_attempts().await[1].status_code, Some(200));
}

#[tokio::test]
async fn a_full_backup_queues_at_120_and_answers_when_its_slot_is_released() {
    let f = fixture([true; 6], 200).await;
    // The daily queue fixture grants the buyer access to queue-0.
    let rule = UserModelRouteInput {
        target_share_id: "queue-1".into(),
        candidates: vec!["queue-0".into()],
        ..quota::rule("*", false)
    };
    f.save_rules(1, vec![rule]).await;
    let full = daily_queue::occupy_daily(&f, "other@example.com").await;
    let _hold = f.backup_headers_gate.write().await;
    let call = f.at_target(1, f.stream_call(0, None)).await;
    advance(90).await;
    let response = call.await;
    assert_eq!(response.status(), 200);
    let mut body = response.into_body().into_data_stream();
    assert_eq!(body.next().await.unwrap().unwrap(), PING);
    let waiting = || f.state.proxy.share_requests.lock().waiting("queue-0");
    advance(29).await;
    assert_eq!(body.next().await.unwrap().unwrap(), PING);
    assert_eq!(waiting(), 0);
    advance(1).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while waiting() == 0 {
            assert!(futures_util::poll!(body.next()).is_pending());
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(f.counts(), [0, 1, 0, 0, 0, 0]);
    advance(5).await;
    assert!(futures_util::poll!(body.next()).is_pending());
    assert_eq!(waiting(), 1);
    drop(full);
    assert_eq!(after_comments(body).await, DONE);
    assert_eq!(waiting(), 0);
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        (attempts[0].status_code, attempts[0].reason),
        (Some(504), Some("no_response"))
    );
    assert_eq!(attempts[1].status_code, Some(200));
}

#[tokio::test]
async fn early_stream_200_does_not_pin_a_refusal_or_retry_it_in_parallel() {
    for status in [429, 403, 529] {
        let f = fixture([true; 6], status).await;
        f.save_rules(1, vec![quota::rule("*", true)]).await;
        let hold = f.primary_headers_gate.write().await;
        let mut body = open(&f, f.stream_in("refusal")).await;
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
        drop(hold);
        assert_eq!(body.next().await.unwrap().unwrap(), DONE);
        assert!(body.next().await.is_none());
        let attempts = f.quota_attempts().await;
        assert_eq!(attempts[0].status_code, Some(status));
        assert_eq!(attempts[1].status_code, Some(200));
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
        assert_eq!(f.stream_in("refusal").await.status(), 200);
        assert_eq!(f.counts(), [1, 2, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn dropping_before_or_after_the_comment_cancels_the_same_send() {
    for early in [false, true] {
        let f = fixture([true; 6], 200).await;
        let _hold = f.primary_headers_gate.write().await;
        if early {
            drop(open(&f, f.stream_in("cancel")).await);
        } else {
            let call = f.at_target(0, f.stream_in("cancel")).await;
            advance(70).await;
            drop(call);
        }
        assert_eq!(
            f.state
                .proxy
                .share_request_registry_snapshot()
                .await
                .active_requests,
            0
        );
        assert_eq!(f.stops(), 1);
        let traffic = f
            .state
            .store
            .get_user_model_routing_traffic("owner@example.com", None, None)
            .await
            .unwrap();
        let event = &traffic.events[0];
        assert_eq!(
            event.answer_end,
            Some(crate::route_answers::AnswerEnd::ClientLeft)
        );
        assert_eq!(event.status_code, None);
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
        tokio::time::timeout(Duration::from_secs(3), async {
            while f.waiting.available_permits() != 1024 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}

pub(super) async fn after_comments(mut body: axum::body::BodyDataStream) -> String {
    let mut out = Vec::new();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.unwrap();
        if chunk != PING {
            out.extend_from_slice(&chunk);
        }
    }
    String::from_utf8(out).unwrap()
}

pub(super) fn failure(frame: &str, path: &str) -> Value {
    let raw = frame
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .unwrap();
    let v: Value = serde_json::from_str(raw).unwrap();
    match path {
        PATH => {
            assert_eq!(frame, format!("event: response.failed\ndata: {v}\n\n"));
            assert_eq!(v["type"], "response.failed");
            assert_eq!(v["sequence_number"], 0);
            let r = &v["response"];
            assert!(r["id"].as_str().unwrap().starts_with("resp_"));
            assert!(r["created_at"].is_u64());
            assert_eq!(r["object"], "response");
            assert_eq!(r["status"], "failed");
            assert_eq!(r["model"], "fixture-model");
            assert_eq!(r["output"], serde_json::json!([]));
            r["error"].clone()
        }
        "/v1/messages" => {
            assert_eq!(frame, format!("event: error\ndata: {v}\n\n"));
            assert_eq!(v["type"], "error");
            v["error"].clone()
        }
        _ => {
            assert_eq!(frame, format!("data: {v}\n\ndata: [DONE]\n\n"));
            v["error"].clone()
        }
    }
}

// RecentTrafficGuard completes the entry from a task spawned on drop.
async fn assert_recorded_504(f: &QueueFixture) {
    let status = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let snapshot = f.state.recent_traffic.snapshot().await;
            if !snapshot.events[0].is_inflight {
                return snapshot.events[0].status_code;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(status, Some(504));
}

#[tokio::test]
async fn client_timeout_at_301_keeps_its_error_and_is_not_a_missing_response() {
    for unified in [false, true] {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        let f = QueueFixture::with_responses(
            [true; 6], [StatusCode::GATEWAY_TIMEOUT; 6], headers,
            r#"{"error":{"code":"client_first_byte_timeout","message":"No first byte after 300 seconds."}}"#,
            None,
        ).await;
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        let hold = f.primary_headers_gate.write().await;
        let mut body = if unified {
            open(&f, f.stream_in("client-timeout")).await
        } else {
            open(&f, direct(&f, PATH, false)).await
        };
        advance(211).await;
        assert_eq!(body.next().await.unwrap().unwrap(), PING);
        assert!(futures_util::poll!(body.next()).is_pending());
        drop(hold);
        let error = failure(&after_comments(body).await, PATH);
        assert_eq!(error["code"], "client_first_byte_timeout");
        assert_eq!(error["message"], "No first byte after 300 seconds.");
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
        if unified {
            let attempts = f.quota_attempts().await;
            assert_eq!(attempts.len(), 1);
            assert_eq!(
                (attempts[0].status_code, attempts[0].reason),
                (Some(504), None)
            );
        }
        assert_eq!(f.held(), None);
        assert_recorded_504(&f).await;
    }
}

#[tokio::test]
async fn no_headers_at_330_emits_a_timeout_and_records_504_on_both_hosts() {
    for unified in [false, true] {
        let mut f = fixture([true; 6], 200).await;
        let mut cfg = f.config.metrics.clone();
        cfg.enabled = true;
        f.state.metrics = MetricsRegistry::new(cfg);
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        let _hold = f.primary_headers_gate.write().await;
        let mut body = if unified {
            open(&f, f.stream_in("no-headers")).await
        } else {
            open(&f, direct(&f, PATH, false)).await
        };
        advance(239).await;
        assert_eq!(body.next().await.unwrap().unwrap(), PING);
        assert!(futures_util::poll!(body.next()).is_pending());
        advance(1).await;
        let frame = tokio::time::timeout(Duration::from_secs(1), after_comments(body))
            .await
            .expect("Router timeout due at 330 seconds");
        let error = failure(&frame, PATH);
        assert_eq!(error["code"], "share_response_timeout");
        assert!(error["message"].as_str().unwrap().contains("330"));
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
        let store = &f.state.store;
        if unified {
            assert_eq!(f.quota_attempts().await[0].status_code, Some(504));
            assert!(f.held().is_some());
            assert_eq!(
                f.quota_profile().await.route_recent_results[0].status_code,
                504
            );
            assert!(store.route_affinity.session_counts(&f.route_id).is_empty());
        }
        assert_recorded_504(&f).await;
        f.state
            .metrics
            .project_once(store, &mut None)
            .await
            .unwrap();
        let m = f.state.metrics.store().llm_snapshot(300).await.unwrap();
        assert_eq!((m.service.succeeded, m.service.failed), (0, 1));
    }
}

#[tokio::test]
async fn late_success_and_original_error_bytes_in_all_three_protocols() {
    for (path, end) in [
        (PATH, DONE),
        ("/v1/chat/completions", "data: [DONE]\n\n"),
        ("/v1/messages", "event: message_stop\ndata: {}\n\n"),
    ] {
        for ok in [true, false] {
            let (status, headers, raw) = if ok {
                (StatusCode::OK, sse_headers(), end)
            } else {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    HeaderMap::new(),
                    r#"{"error":{"code":"rate_limit_exceeded","message":"Original reason"}}"#,
                )
            };
            let f = QueueFixture::with_responses([true; 6], [status; 6], headers, raw, None).await;
            long_answers::protocols(&f).await;
            let hold = f.primary_headers_gate.write().await;
            let body = open(&f, direct(&f, path, false)).await;
            drop(hold);
            let frame = after_comments(body).await;
            if ok {
                assert_eq!(frame, end);
            } else {
                let error = failure(&frame, path);
                assert_eq!(error["code"], "rate_limit_exceeded");
                let message = error["message"].as_str().unwrap();
                assert!(
                    message.contains("queue-0 hit an upstream limit."),
                    "{message}"
                );
                assert!(message.contains("The upstream gave no reset time."));
            }
        }
    }
}

#[tokio::test]
async fn when_every_target_refuses_the_last_real_error_survives() {
    for status in [429, 403, 529] {
        let f = QueueFixture::with_responses(
            [true; 6],
            [StatusCode::from_u16(status).unwrap(); 6],
            HeaderMap::new(),
            r#"{"error":{"code":"refused","message":"No capacity"}}"#,
            Some(r#"{"error":{"code":"refused","message":"No capacity"}}"#),
        )
        .await;
        f.save_rules(1, vec![quota::rule("*", true)]).await;
        let gate = f.primary_headers_gate.write().await;
        let body = open(&f, f.stream_in("all-failed")).await;
        drop(gate);
        let error = failure(&after_comments(body).await, PATH);
        assert_eq!(error["code"], "refused");
        if status == 429 {
            let message = error["message"].as_str().unwrap();
            assert!(
                message.contains("queue-0 达到上游限额；queue-1 达到上游限额"),
                "{message}"
            );
        } else {
            assert_eq!(error["message"], "No capacity");
        }
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
        assert_eq!(
            f.quota_profile().await.route_recent_results[0].status_code,
            status
        );
        assert!(
            f.state
                .store
                .route_affinity
                .session_counts(&f.route_id)
                .is_empty()
        );
    }
}

#[tokio::test]
async fn late_compression_is_decoded_and_invalid_successes_are_never_replayed_or_pinned() {
    for (encoding, wire, ok) in [
        (
            Some("zstd"),
            zstd::stream::encode_all(DONE.as_bytes(), 1).unwrap(),
            true,
        ),
        (Some("gzip"), b"broken".to_vec(), false),
        (None, b"{}".to_vec(), false),
    ] {
        let mut headers = sse_headers();
        if let Some(encoding) = encoding {
            headers.insert(header::CONTENT_ENCODING, encoding.parse().unwrap());
        } else {
            headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        }
        let f = QueueFixture::with_replies(
            [true; 6],
            [StatusCode::OK; 6],
            (headers, wire),
            (sse_headers(), DONE),
        )
        .await;
        let hold = f.primary_headers_gate.write().await;
        let body = open(&f, f.stream_in("encoded")).await;
        drop(hold);
        let frame = after_comments(body).await;
        if ok {
            assert_eq!(frame, DONE);
        } else {
            assert_eq!(failure(&frame, PATH)["code"], "protocol_error");
            assert_eq!(f.quota_attempts().await[0].status_code, Some(502));
            assert!(
                f.state
                    .store
                    .route_affinity
                    .session_counts(&f.route_id)
                    .is_empty()
            );
        }
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    }
}

#[test]
fn first_event_error_uses_the_actual_configured_wait() {
    for (lang, text) in [
        (Language::Chinese, "等了420秒，没有收到回答。"),
        (Language::English, "No answer after 420 seconds."),
    ] {
        let mut output = StreamOutput::new(Some("fixture-model".into()), lang);
        output.start_wait = Some(Duration::from_secs(420));
        let bytes = output.error_frame(
            Some(ProxyStreamProtocol::OpenAiResponses),
            ProxyStreamFailure::FirstEventTimeout,
        );
        let err = failure(std::str::from_utf8(&bytes).unwrap(), PATH);
        assert_eq!(err["code"], "router_stream_first_event_timeout");
        assert_eq!(err["message"], text);
    }
}

#[tokio::test]
async fn an_undecoded_stream_stays_byte_exact_across_a_long_gap() {
    let mut headers = sse_headers();
    headers.insert(header::CONTENT_ENCODING, "zstd".parse().unwrap());
    let wire = zstd::stream::encode_all(DONE.as_bytes(), 1).unwrap();
    let encoded = Bytes::copy_from_slice(&wire);
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    let f = QueueFixture::with_body(
        [true; 6],
        [StatusCode::OK; 6],
        headers,
        move || {
            let gate = gate.clone();
            let encoded = encoded.clone();
            Body::from_stream(async_stream::stream! {
                yield Ok::<_, std::io::Error>(encoded.slice(..4));
                gate.notified().await;
                yield Ok(encoded.slice(4..));
            })
        },
        (sse_headers(), DONE),
    )
    .await;
    let r = direct(&f, PATH, false).await;
    assert_eq!(r.headers()[header::CONTENT_ENCODING], "zstd");
    let mut body = r.into_body().into_data_stream();
    assert_eq!(body.next().await.unwrap().unwrap(), &wire[..4]);
    advance(200).await;
    assert!(futures_util::poll!(body.next()).is_pending());
    release.notify_one();
    assert_eq!(body.next().await.unwrap().unwrap(), &wire[4..]);
    assert!(body.next().await.is_none());
}

#[tokio::test]
async fn fast_encoded_reply_including_empty_eof_never_goes_through_the_decoder() {
    for raw in ["", "original wire bytes"] {
        let mut headers = sse_headers();
        headers.insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
        let f =
            QueueFixture::with_responses([true; 6], [StatusCode::OK; 6], headers, raw, None).await;
        let r = direct(&f, PATH, false).await;
        assert_eq!(r.status(), 200);
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 1024).await.unwrap(),
            raw
        );
    }
}

#[tokio::test(start_paused = true)]
async fn watchdog_winning_the_first_event_timer_still_sends_the_error() {
    let proxy = ProxyRegistry::default();
    let permit = proxy
        .try_acquire_share_permit("start", "share", Some("codex"), 1, None)
        .await
        .unwrap();
    permit.text_stream();
    let config = ProxyStreamConfig::default();
    let mut output = StreamOutput::new(Some("fixture-model".into()), Language::English);
    output.start_wait = Some(Duration::from_secs(330));
    let stream = proxy_response_body_stream(
        futures_util::stream::pending::<std::io::Result<Bytes>>(),
        Some(ProxyStreamProtocol::OpenAiResponses),
        true,
        output,
        ProxyResponseTimeouts::text_stream(&config),
        MetricsRegistry::new(proxy_test_config("watchdog-first").metrics),
        ProxyResponseLifecycle {
            share: Some(permit),
            ..Default::default()
        },
    );
    let mut registry = proxy.share_requests.lock();
    let e = registry.running.values_mut().next().unwrap();
    e.phase_started_at -= Duration::from_secs(330);
    drop(registry);
    assert_eq!(
        proxy.share_requests.release_stale(&config)[0].reason,
        "first_event_timeout"
    );
    let frame = axum::body::to_bytes(Body::from_stream(stream), 2048)
        .await
        .unwrap();
    assert_eq!(
        failure(std::str::from_utf8(&frame).unwrap(), PATH)["code"],
        "router_stream_first_event_timeout"
    );
}

#[tokio::test]
async fn late_plain_text_refusal_keeps_its_header_code_and_message() {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        "text/plain; charset=utf-8".parse().unwrap(),
    );
    headers.insert(
        "x-tokenswitch-error-code",
        "provider_limit".parse().unwrap(),
    );
    let f = QueueFixture::with_responses(
        [true; 6],
        [StatusCode::TOO_MANY_REQUESTS; 6],
        headers,
        "Too many requests",
        None,
    )
    .await;
    let hold = f.primary_headers_gate.write().await;
    let body = open(&f, direct(&f, PATH, false)).await;
    drop(hold);
    let error = failure(&after_comments(body).await, PATH);
    assert_eq!(error["code"], "provider_limit");
    assert_eq!(error["message"], "Too many requests");
}
