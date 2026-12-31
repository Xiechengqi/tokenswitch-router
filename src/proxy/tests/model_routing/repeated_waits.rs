use super::*;
use long_answers::advance;
use tokio::time::Instant as Clock;

const PATH: &str = "/v1/responses";
const JSON: &str = r#"{"model":"fixture-model","input":"test"}"#;
const STREAM: &str = r#"{"stream":true,"model":"fixture-model","input":"test"}"#;
const PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 17777);

fn request(f: &QueueFixture, unified: bool, path: &str, body: impl Into<Body>) -> Request {
    let host = if unified { "api" } else { "queue-0" };
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::HOST, format!("{host}.{}", f.config.tunnel_domain))
        .header(header::AUTHORIZATION, format!("Bearer {}", f.token))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.into())
        .unwrap()
}

fn send(
    f: &QueueFixture,
    unified: bool,
    req: Request,
) -> futures_util::future::BoxFuture<'static, Response> {
    if unified {
        user_model_proxy_handler(State(f.state.clone()), ConnectInfo(PEER), req)
    } else {
        proxy_handler(State(f.state.clone()), ConnectInfo(PEER), req)
    }
}

async fn bytes(r: Response) -> Bytes {
    axum::body::to_bytes(r.into_body(), 8192).await.unwrap()
}

async fn seed(f: &QueueFixture, req: &Request, raw: &str) {
    let key = crate::store::hash_token(&f.token);
    let log = &f.state.proxy.repeated_wait;
    let hash = || {
        repeated_wait::fingerprint(
            req.headers()[header::HOST].to_str().unwrap(),
            req.uri().path(),
            raw.as_bytes(),
        )
    };
    for _ in 0..2 {
        let at = Clock::now();
        let check = log.inspect(&key, at, hash).unwrap();
        advance(300).await;
        log.finish(&key, &check, at, Some(Duration::from_secs(300)), hash);
    }
}

#[tokio::test]
async fn stopped_at_inspection_before_admission_on_both_hosts() {
    use std::io::Write;
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    for unified in [false, true] {
        let metrics = &f.state.metrics;
        let stopped = metrics.repeated_wait_stops_for_tests();
        let raw = br#" { "input": "test", "stream_options": {}, "model":"fixture-model", "stream":false } "#;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        gz.write_all(raw).unwrap();
        let plain = request(&f, unified, PATH, STREAM);
        seed(&f, &plain, STREAM).await;
        let route = f.state.proxy.route_by_share_id("queue-0").await.unwrap();
        for (encoding, wire) in [
            ("gzip", gz.finish().unwrap()),
            ("zstd", zstd::stream::encode_all(&raw[..], 1).unwrap()),
        ] {
            let mut req = request(&f, unified, PATH, wire);
            req.headers_mut()
                .insert(header::CONTENT_ENCODING, encoding.parse().unwrap());
            req.headers_mut()
                .insert("x-stainless-retry-count", "9".parse().unwrap());
            let r = tokio::time::timeout(Duration::from_secs(3), send(&f, unified, req))
                .await
                .unwrap();
            assert_eq!(r.status(), 504);
            assert_eq!(r.headers()["x-should-retry"], "false");
            let err: Value = serde_json::from_slice(&bytes(r).await).unwrap();
            assert_eq!(err["error"]["code"], "tokenswitch_timeout");
        }
        let proxy = &f.state.proxy;
        assert_eq!(route.transport.inflight.load(Ordering::Acquire), 0);
        assert_eq!(proxy.request_body_metrics().memory_used_bytes, 0);
        assert_eq!(proxy.request_body_metrics().cancelled_total, 0);
        let status = f.state.metrics.router_status(proxy).await;
        assert_eq!(
            (
                status.proxy_inflight,
                status.share_active_requests,
                status.proxy_requests_total
            ),
            (0, 0, 0)
        );
        assert_eq!(metrics.repeated_wait_stops_for_tests(), stopped + 2);
        assert_eq!(
            (
                metrics.llm_inflight(),
                metrics.queued_proxy_metrics(),
                status.proxy_5xx_total
            ),
            (0, 0, 0)
        );
        assert_eq!(status.proxy_response_header_timeout_total, 0);
        assert_eq!(f.waiting.available_permits(), 1024);
        assert!(f.state.recent_traffic.snapshot().await.events.is_empty());
        let store = &f.state.store;
        let traffic = store
            .get_user_model_routing_traffic("owner@example.com", None, None)
            .await
            .unwrap();
        assert!(traffic.events.is_empty());
        assert!(store.route_affinity.session_counts(&f.route_id).is_empty());
        for scope in [&f.route_id, &f.target_scope().await] {
            assert!(!store.route_breakers.needs_record(
                scope,
                "queue-0",
                crate::route_breaker::BreakerOutcome::Success
            ));
        }
        let usage: (i64, i64) = store
            .conn
            .lock()
            .await
            .query_row(
                "SELECT requests_count, tokens_used FROM shares WHERE share_id='queue-0'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(usage, (0, 0));
        assert!(f.quota_profile().await.route_recent_results.is_empty());
        assert_eq!(f.held(), None);
        assert_eq!(f.counts(), [0; 6]);
    }
}

#[tokio::test]
async fn only_authenticated_user_text_posts_can_stop() {
    let f = QueueFixture::with_responses(
        [true; 6],
        [StatusCode::BAD_GATEWAY; 6],
        HeaderMap::new(),
        "original",
        None,
    )
    .await;
    long_answers::protocols(&f).await;
    for path in [
        "/v1/messages/count_tokens",
        "/v1beta/models/m:generateContent",
        "/v1/responses/compact",
    ] {
        let req = request(&f, false, path, JSON);
        seed(&f, &req, JSON).await;
        assert_eq!(bytes(send(&f, false, req).await).await, "original");
    }
    let req = request(&f, false, PATH, JSON);
    seed(&f, &req, JSON).await;
    let mut freehand = request(&f, false, PATH, JSON);
    freehand
        .extensions_mut()
        .insert(crate::agent_detect::DetectedAgent(Some(
            crate::agent_detect::AgentKey::FreeHand,
        )));
    assert_eq!(bytes(send(&f, false, freehand).await).await, "original");
    let mut probe = request(&f, false, PATH, JSON);
    probe
        .extensions_mut()
        .insert(DashboardProbe("owner@example.com".into()));
    assert_eq!(bytes(send(&f, false, probe).await).await, "original");
    let mut turn = request(&f, false, PATH, STREAM);
    turn.extensions_mut().insert(responses_ws::Turn::first());
    assert_eq!(bytes(send(&f, false, turn).await).await, "original");
    let mut invalid = request(&f, false, PATH, JSON);
    invalid.headers_mut().remove(header::AUTHORIZATION);
    assert_eq!(send(&f, false, invalid).await.status(), 401);
    assert_eq!(
        bytes(send(&f, false, request(&f, false, PATH, "bad json")).await).await,
        "original"
    );
    assert_eq!(
        bytes(forward_market(f.state.clone(), PEER, req).await).await,
        "original"
    );
    assert_eq!(f.state.metrics.repeated_wait_stops_for_tests(), 0);
}

#[tokio::test]
async fn a_fast_response_and_a_failed_hash_keep_the_request_and_reply_bytes() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let (server, mut rx) = request_body::capture_tunnel(&f).await;
    let raw = "  { \"input\" : \"test\", \"model\": \"fixture-model\" }\n";
    for with_record in [false, true] {
        let req = request(&f, false, PATH, raw);
        let lease = if with_record {
            seed(&f, &req, raw).await;
            let limit = f.config.proxy_stream.request_memory_budget_bytes();
            Some(
                f.state
                    .proxy
                    .request_body_budget
                    .reserve(limit - 32 * 1024, limit)
                    .unwrap(),
            )
        } else {
            None
        };
        let r = send(&f, false, req).await;
        drop(lease);
        assert_eq!(r.status(), 200);
        assert!(bytes(r).await.is_empty());
        assert_eq!(rx.recv().await.unwrap().1, raw);
        request_body::body_memory_released(&f).await;
    }
    assert_eq!(f.state.metrics.repeated_wait_stops_for_tests(), 0);
    server.abort();
}

const TIMEOUT: &str = r#"{"error":{"code":"tokenswitch_timeout","type":"timeout_error","message":"proxy upstream streaming first byte timeout after 300000ms"}}"#;
const FORWARD: &str = r#"{"error":{"message":"proxy upstream request failed: error sending request","type":"upstream_error","code":"tokenswitch_forward_failed","param":null,"details":{"retryable":true}},"request_id":"req-1"}"#;
const MESSAGES: &str = r#"{"type":"error","error":{"type":"upstream_error","message":"proxy upstream request failed: error sending request","code":"tokenswitch_forward_failed"}}"#;
const READ: &str = r#" { "error":{"message":"read upstream response body: timed out","code":"tokenswitch_forward_failed"} } "#;

async fn failures<const N: usize>(bodies: [&'static str; N]) -> QueueFixture {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    let next = AtomicUsize::new(0);
    QueueFixture::with_body(
        [true; 6],
        [StatusCode::BAD_GATEWAY; 6],
        headers,
        move || Body::from(bodies[next.fetch_add(1, AtomicOrdering::Relaxed)]),
        (HeaderMap::new(), ""),
    )
    .await
}

async fn client_timeout() -> QueueFixture {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    headers.insert(
        "x-tokenswitch-error-code",
        "tokenswitch_timeout".parse().unwrap(),
    );
    QueueFixture::with_responses(
        [true; 6],
        [StatusCode::GATEWAY_TIMEOUT; 6],
        headers,
        TIMEOUT,
        None,
    )
    .await
}

async fn slow(f: &QueueFixture, path: &str, raw: &'static str, seconds: u64) -> Bytes {
    let hold = f.primary_headers_gate.write().await;
    let call = f
        .at_target(0, send(f, false, request(f, false, path, raw)))
        .await;
    advance(91).await;
    let r = call.await;
    assert_eq!(r.status(), 200);
    advance(seconds - 91).await;
    drop(hold);
    bytes(r).await
}

#[tokio::test]
async fn unanswered_502_counts_after_a_stream_or_another_json_wait() {
    for (path, first, raw) in [
        (PATH, TIMEOUT, FORWARD),
        ("/v1/messages", MESSAGES, MESSAGES),
    ] {
        let f = failures([first, raw]).await;
        long_answers::protocols(&f).await;
        if first == TIMEOUT {
            f.primary_status.store(504, AtomicOrdering::SeqCst);
            slow(&f, path, STREAM, 300).await;
            f.primary_status.store(502, AtomicOrdering::SeqCst);
        } else {
            slow(&f, path, JSON, 300).await;
        }
        let data = slow(&f, path, JSON, 300).await;
        let mut expected: Value = serde_json::from_str(raw).unwrap();
        let body: Value = serde_json::from_slice(&data).unwrap();
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("等了300秒，Share 没有开始回答"));
        assert!(!message.contains("proxy upstream"));
        expected["error"]["message"] = message.into();
        assert_eq!(body, expected);
        let r = send(&f, false, request(&f, false, path, JSON)).await;
        assert_eq!(r.status(), 504);
        assert_eq!(r.headers()["x-should-retry"], "false");
        assert_eq!(f.counts()[0], 2);
    }
}

#[tokio::test]
async fn short_and_body_read_502s_clear_the_wait_and_keep_the_original_bytes() {
    for (seconds, raw) in [(200, FORWARD), (240, READ)] {
        let f = failures([FORWARD, FORWARD, raw, FORWARD]).await;
        slow(&f, PATH, JSON, 300).await;
        // Keep a second wait in flight so expiry alone cannot pass this test.
        let hold = f.primary_headers_gate.write().await;
        let parallel = f
            .at_target(0, send(&f, false, request(&f, false, PATH, JSON)))
            .await;
        drop(hold);
        let data = slow(&f, PATH, JSON, seconds).await;
        assert_eq!(data.strip_prefix(b"\n").unwrap(), raw.as_bytes());
        advance(240 - seconds).await;
        let full = bytes(parallel.await).await;
        assert!(std::str::from_utf8(&full).unwrap().contains("等了240秒"));
        let r = send(&f, false, request(&f, false, PATH, JSON)).await;
        assert_eq!(r.status(), 502);
        assert_eq!(bytes(r).await, FORWARD);
        assert_eq!(f.counts()[0], 4);
    }
}

#[tokio::test]
async fn short_router_timeout_preserves_the_first_wait() {
    let mut f = client_timeout().await;
    slow(&f, PATH, STREAM, 300).await;
    let config = f.state.config.proxy_stream.clone();
    f.state.config.proxy_stream.max_request_lifetime_secs = 30;
    let hold = f.primary_headers_gate.write().await;
    let call = f
        .at_target(0, send(&f, false, request(&f, false, PATH, STREAM)))
        .await;
    advance(30).await;
    let r = call.await;
    assert_eq!(r.status(), 504);
    assert!(r.extensions().get::<RouterHeaderTimeout>().is_some());
    drop(hold);
    f.state.config.proxy_stream = config;
    slow(&f, PATH, JSON, 300).await;
    let r = send(&f, false, request(&f, false, PATH, JSON)).await;
    assert_eq!(r.status(), 504);
    assert_eq!(r.headers()["x-should-retry"], "false");
    assert_eq!(f.counts()[0], 3);
}

#[tokio::test]
async fn three_protocols_stop_on_the_third_request_and_do_not_extend_the_window() {
    let f = client_timeout().await;
    long_answers::protocols(&f).await;
    for path in [PATH, "/v1/chat/completions", "/v1/messages"] {
        let before = f.counts()[0];
        for _ in 0..2 {
            let data = slow(&f, path, STREAM, 300).await;
            assert!(data.starts_with(b": keepalive\n\n"));
        }
        for seconds in [0, 30, 29] {
            advance(seconds).await;
            let r = tokio::time::timeout(
                Duration::from_secs(2),
                send(&f, false, request(&f, false, path, STREAM)),
            )
            .await
            .unwrap();
            assert_eq!(r.status(), 200);
            assert_eq!(r.headers()[header::CONTENT_TYPE], "text/event-stream");
            let frame = String::from_utf8(bytes(r).await.to_vec()).unwrap();
            let err = stream_answers::failure(&frame, path);
            assert_eq!(err["code"], "tokenswitch_timeout");
            assert_eq!(f.counts()[0], before + 2);
        }
        advance(2).await;
        let r = send(&f, false, request(&f, false, path, STREAM)).await;
        assert_eq!(r.status(), 504);
        drop(bytes(r).await);
        assert_eq!(f.counts()[0], before + 3);
    }
}

#[tokio::test]
async fn json_and_sse_share_the_streak_and_image_tools_need_no_commitment() {
    let f = client_timeout().await;
    slow(&f, PATH, STREAM, 300).await;
    let data = slow(&f, PATH, JSON, 300).await;
    assert!(data.starts_with(b"\n"));
    assert_eq!(
        serde_json::from_slice::<Value>(&data).unwrap()["error"]["code"],
        "tokenswitch_timeout"
    );
    let r = send(&f, false, request(&f, false, PATH, JSON)).await;
    assert_eq!(r.status(), 504);
    assert_eq!(r.headers()["x-should-retry"], "false");
    assert_eq!(f.counts()[0], 2);
    let image = r#"{"model":"fixture-model","stream":true,"tools":[{"type":"image_generation"}]}"#;
    for _ in 0..2 {
        let hold = f.primary_headers_gate.write().await;
        let mut call = f
            .at_target(0, send(&f, false, request(&f, false, PATH, image)))
            .await;
        advance(301).await;
        assert!(futures_util::poll!(&mut call).is_pending());
        drop(hold);
        let r = call.await;
        assert_eq!(r.status(), 504);
        drop(bytes(r).await);
    }
    let r = send(&f, false, request(&f, false, PATH, image)).await;
    assert_eq!(r.status(), 200);
    assert!(!bytes(r).await.starts_with(b": keepalive"));
    assert_eq!(f.counts()[0], 4);
}

#[tokio::test]
async fn fast_results_clear_previous_wait_and_disconnect_does_not() {
    let f = client_timeout().await;
    for status in [200, 429, 401, 403, 502] {
        slow(&f, PATH, JSON, 300).await;
        f.primary_status.store(status, AtomicOrdering::SeqCst);
        let r = send(&f, false, request(&f, false, PATH, JSON)).await;
        assert_eq!(r.status(), status);
        assert_eq!(bytes(r).await, TIMEOUT);
        f.primary_status.store(504, AtomicOrdering::SeqCst);
    }
    slow(&f, PATH, JSON, 300).await;
    let hold = f.primary_headers_gate.write().await;
    let call = f
        .at_target(0, send(&f, false, request(&f, false, PATH, STREAM)))
        .await;
    drop(call);
    drop(hold);
    slow(&f, PATH, JSON, 300).await;
    let r = send(&f, false, request(&f, false, PATH, JSON)).await;
    assert_eq!(r.headers()["x-should-retry"], "false");
}

#[tokio::test]
async fn silent_primary_and_backup_are_one_final_wait() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    let _hold = f.primary_headers_gate.write().await;
    let _backup = f.backup_headers_gate.write().await;
    let call = f.at_target(0, f.stream_call(0, None)).await;
    advance(91).await;
    let mut body = call.await.into_body().into_data_stream();
    assert_eq!(body.next().await.unwrap().unwrap(), ": keepalive\n\n");
    advance(28).await;
    assert_eq!(body.next().await.unwrap().unwrap(), ": keepalive\n\n");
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
    advance(211).await;
    let frame = stream_answers::after_comments(body).await;
    let err = stream_answers::failure(&frame, PATH);
    assert!(err["message"].as_str().unwrap().contains("queue-0"));
    assert!(err["message"].as_str().unwrap().contains("queue-1"));
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    // Complete one more wait without asking the breakers to admit a probe.
    let log = &f.state.proxy.repeated_wait;
    let key = crate::store::hash_token(&f.token);
    let hash = || {
        repeated_wait::fingerprint(
            &format!("api.{}", f.config.tunnel_domain),
            PATH,
            JSON.as_bytes(),
        )
    };
    let at = Clock::now();
    let check = log.inspect(&key, at, hash).unwrap();
    assert_eq!(check.stop(), None);
    advance(300).await;
    log.finish(&key, &check, at, Some(Duration::from_secs(300)), hash);
    let total = log
        .inspect(&key, Clock::now(), hash)
        .unwrap()
        .stop()
        .unwrap();
    assert!((630..635).contains(&total.as_secs()));
}

#[tokio::test]
async fn only_the_callers_copy_of_a_client_timeout_is_translated() {
    let f = client_timeout().await;
    for raw in [JSON, STREAM] {
        let data = String::from_utf8(slow(&f, PATH, raw, 300).await.to_vec()).unwrap();
        assert!(data.contains("tokenswitch_timeout"));
        assert!(data.contains("The Share did not start answering"));
        assert!(data.contains("Share 没有开始回答"));
        assert!(!data.contains("proxy upstream"));
    }
    let r = send(&f, false, request(&f, false, PATH, JSON)).await;
    let data = String::from_utf8(bytes(r).await.to_vec()).unwrap();
    assert!(data.contains("We waited twice, 10 minutes in total"));
    assert!(data.contains("请过一分钟再发"));
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let rows = f
                .state
                .store
                .list_share_request_error_snapshots("queue-0")
                .await
                .unwrap();
            if rows.len() >= 2 {
                assert_eq!(rows.len(), 2);
                assert!(
                    rows.iter()
                        .all(|r| r.status_code == 504 && r.body_text == TIMEOUT)
                );
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
