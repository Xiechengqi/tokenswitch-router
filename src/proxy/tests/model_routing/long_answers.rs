use super::*;
use crate::route_breaker::{BreakerOutcome, BreakerPermit};
use http_body_util::BodyExt;

const OWNER: &str = "owner@example.com";
const SHARE: &str = "queue-0";
const OK: &str = " { \"output\" : \"done\" }\n";
const PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 17777);

pub(super) async fn advance(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

fn direct(
    f: &QueueFixture,
    path: &str,
    lang: &str,
    stream: bool,
) -> impl Future<Output = Response> {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::HOST, format!("{SHARE}.{}", f.config.tunnel_domain))
        .header(header::AUTHORIZATION, format!("Bearer {}", f.token))
        .header(header::ACCEPT_LANGUAGE, lang)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(format!(
            r#"{{"model":"fixture-model","input":"fixture","stream":{stream}}}"#
        )))
        .unwrap();
    proxy_handler(State(f.state.clone()), ConnectInfo(PEER), req)
}

async fn bytes(r: Response) -> Bytes {
    axum::body::to_bytes(r.into_body(), 8192).await.unwrap()
}

pub(super) async fn commit(
    f: &QueueFixture,
    target: usize,
    request: impl Future<Output = Response>,
) -> Response {
    let mut call = f.at_target(target, request).await;
    advance(89).await;
    assert!(futures_util::poll!(&mut call).is_pending());
    advance(2).await;
    // api.rs adds this outer layer to direct requests as well.
    let mut r = with_unified_api_cors(
        tokio::time::timeout(Duration::from_secs(3), call)
            .await
            .unwrap(),
    );
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store, no-transform");
    assert_eq!(r.headers()["x-accel-buffering"], "no");
    assert!(!r.headers().contains_key(header::CONTENT_LENGTH));
    assert!(!r.headers().contains_key(header::CONTENT_ENCODING));
    assert_eq!(
        r.body_mut()
            .frame()
            .await
            .unwrap()
            .unwrap()
            .data_ref()
            .unwrap(),
        "\n"
    );
    r
}

async fn fixture(status: StatusCode, body: &'static str) -> QueueFixture {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = status;
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    headers.insert(header::RETRY_AFTER, "17".parse().unwrap());
    QueueFixture::with_responses([true; 6], statuses, headers, body, Some(OK)).await
}

pub(super) async fn protocols(f: &QueueFixture) {
    f.state.store.conn.lock().await.execute_batch(
        r#"UPDATE shares SET enabled_claude=1,enabled_gemini=1 WHERE share_id='queue-0';
        INSERT INTO share_bindings(share_id,app_type,provider_id) VALUES('queue-0','claude','fixture-provider');
        INSERT INTO share_bindings(share_id,app_type,provider_id,gemini_profile_id,gemini_driver_id)
        VALUES('queue-0','gemini','fixture-provider','gemini.google_api_key','http.gemini_native');"#,
    ).unwrap();
}

#[tokio::test]
async fn fast_direct_results_keep_status_headers_and_exact_bytes() {
    for status in [200, 400, 429, 502] {
        let f = fixture(StatusCode::from_u16(status).unwrap(), OK).await;
        let r = with_unified_api_cors(direct(&f, "/v1/responses", "en", false).await);
        assert_eq!(r.status(), status);
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(r.headers()[header::RETRY_AFTER], "17");
        assert_eq!(r.headers()[header::CONTENT_LENGTH], OK.len().to_string());
        assert!(!r.headers().contains_key("x-accel-buffering"));
        assert_eq!(bytes(r).await, OK);
    }
}

#[tokio::test]
async fn long_primary_and_fast_failure_then_long_backup_both_get_the_extended_wait() {
    for target in [0, 1] {
        let f = fixture(
            if target == 0 {
                StatusCode::OK
            } else {
                StatusCode::BAD_GATEWAY
            },
            OK,
        )
        .await;
        let hold = if target == 0 {
            &f.primary_headers_gate
        } else {
            &f.backup_headers_gate
        }
        .write()
        .await;
        let mut r = commit(&f, target, f.request()).await;
        // The record already names the Share it is waiting for.
        let attempts = f.quota_attempts().await;
        assert_eq!(attempts.len(), target + 1);
        assert_eq!(attempts[target].outcome, "waiting");
        assert!(
            f.state
                .recent_traffic
                .snapshot()
                .await
                .events
                .last()
                .unwrap()
                .is_inflight
        );
        for _ in 0..4 {
            advance(15).await;
            assert_eq!(
                r.body_mut()
                    .frame()
                    .await
                    .unwrap()
                    .unwrap()
                    .data_ref()
                    .unwrap(),
                " \n"
            );
        }
        drop(hold);
        let result = bytes(r).await;
        assert_eq!(result, OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&result).unwrap()["output"],
            "done"
        );
        assert_eq!(f.counts(), [1, target, 0, 0, 0, 0]);
        assert_eq!(f.quota_attempts().await.len(), target + 1);
    }
}

#[tokio::test]
async fn late_compressed_json_is_decoded_and_invalid_success_is_a_failure() {
    for (encoded, valid) in [
        (zstd::stream::encode_all(OK.as_bytes(), 1).unwrap(), true),
        (b"broken encoding".to_vec(), false),
        (
            zstd::stream::encode_all("not JSON".as_bytes(), 1).unwrap(),
            false,
        ),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_ENCODING, "zstd".parse().unwrap());
        let f = QueueFixture::with_replies(
            [true; 6],
            [StatusCode::OK; 6],
            (headers, encoded),
            (HeaderMap::new(), OK),
        )
        .await;
        let hold = f.primary_headers_gate.write().await;
        let r = commit(&f, 0, f.request_in_session(Some("long"))).await;
        drop(hold);
        let data = bytes(r).await;
        if valid {
            assert_eq!(data, OK);
        } else {
            assert_eq!(
                serde_json::from_slice::<Value>(&data).unwrap()["error"]["code"],
                "share_response_error"
            );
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

#[tokio::test]
async fn each_protocol_gets_its_native_error_after_commitment() {
    for (path, native) in [
        (
            "/v1/chat/completions",
            r#" {"error":{"message":"busy","type":"api_error","code":"original"}} "#,
        ),
        (
            "/v1/chat/completions",
            r#" {"error":{"message":"plain reason"}} "#,
        ),
        (
            "/v1/messages",
            r#" {"type":"error","error":{"message":"busy","type":"api_error"}} "#,
        ),
        (
            "/v1/models/test:generateContent",
            r#" {"error":{"message":"busy","code":502,"status":"INTERNAL"}} "#,
        ),
    ] {
        for payload in [native, "private upstream detail", "timeout"] {
            let f = fixture(StatusCode::BAD_GATEWAY, payload).await;
            protocols(&f).await;
            let hold = f.primary_headers_gate.write().await;
            let r = commit(&f, 0, direct(&f, path, "zh-CN", false)).await;
            if payload == "timeout" {
                advance(510).await;
            } else {
                drop(hold);
            }
            let body = bytes(r).await;
            let v: Value = serde_json::from_slice(&body).unwrap();
            let error = &v["error"];
            assert!(error["message"].is_string());
            if payload == native {
                assert_eq!(body, native);
            } else if payload == "timeout" {
                assert_eq!(v["code"], "share_response_timeout");
                assert!(
                    error["message"]
                        .as_str()
                        .unwrap()
                        .contains("queue-0 等了 10 分钟没有回应")
                );
            } else {
                assert!(!v.to_string().contains("private upstream detail"));
            }
            if path.contains(":generateContent") {
                assert_eq!(error["code"], if payload == "timeout" { 504 } else { 502 });
                assert!(error["status"].is_string());
            } else if path.ends_with("messages") {
                assert_eq!(v["type"], "error");
                assert!(error["type"].is_string());
            } else if payload != native {
                assert!(error["code"].is_string() && error["type"].is_string());
            }
        }
    }
}

#[tokio::test]
async fn streaming_timeouts_keep_504_and_explain_the_actual_limit_or_summarize() {
    let mut f = fixture(StatusCode::OK, OK).await;
    protocols(&f).await;
    let _hold = f.primary_headers_gate.write().await;
    for (path, seconds, lang, text) in [
        (
            "/v1/responses",
            120,
            "en-US",
            "No answer after 330 seconds.",
        ),
        ("/v1/messages", 75, "zh-CN", "等了330秒，没有收到回答。"),
        (
            "/v1beta/models/m:streamGenerateContent",
            30,
            "fr",
            "within 30 seconds",
        ),
    ] {
        f.state.config.proxy_stream.response_header_timeout_secs = seconds;
        let call = f.at_target(0, direct(&f, path, lang, true)).await;
        if path != "/v1beta/models/m:streamGenerateContent" {
            advance(91).await;
            let r = call.await;
            assert_eq!(r.status(), 200);
            assert_eq!(r.headers()[header::CONTENT_TYPE], "text/event-stream");
            advance(240).await;
            let frame = stream_answers::after_comments(r.into_body().into_data_stream()).await;
            let error = stream_answers::failure(&frame, path);
            assert_eq!(error["code"], "share_response_timeout");
            let msg = error["message"].as_str().unwrap();
            assert!(msg.contains(text) && msg.contains("/?focusKind=share&focusId=queue-0"));
            assert_eq!(msg.contains("may still use quota"), lang != "zh-CN");
            assert_eq!(msg.contains("可能已经产生用量"), lang != "en-US");
            continue;
        }
        advance(seconds + 1).await;
        let r = call.await;
        assert_eq!(r.status(), 504);
        assert_eq!(
            r.headers()["x-share-router-error-reason"],
            "upstream-response-header-timeout"
        );
        assert_eq!(
            r.headers()["x-tokenswitch-error-code"],
            "share_response_timeout"
        );
        assert!(!r.headers().contains_key("x-should-retry"));
        let v: Value = serde_json::from_slice(&bytes(r).await).unwrap();
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.contains(text) && msg.contains("/?focusKind=share&focusId=queue-0"));
        assert_eq!(msg.contains("may still use quota"), lang != "zh-CN");
        assert_eq!(msg.contains("可能已经产生用量"), lang != "en-US");
        assert_eq!(v["code"], "share_response_timeout");
        match lang {
            "en-US" => assert_eq!(v["error"]["code"], "share_response_timeout"),
            "zh-CN" => assert_eq!(v["type"], "error"),
            _ => assert_eq!(v["error"]["code"], 504),
        }
    }
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    let _backup = f.backup_headers_gate.write().await;
    let first = f.at_target(0, f.stream_call(0, None)).await;
    advance(31).await;
    let second = f.at_target(1, first).await;
    advance(60).await;
    let r = second.await;
    assert_eq!(r.status(), 200);
    advance(240).await;
    let frame = stream_answers::after_comments(r.into_body().into_data_stream()).await;
    let v = stream_answers::failure(&frame, "/v1/responses");
    assert_eq!(v["code"], "share_response_timeout");
    assert_eq!(f.quota_attempts().await[1].status_code, Some(504));
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .ends_with(&format!("{}/", f.config.web_origin()))
    );
    for name in ["queue-0", "queue-1"] {
        let msg = v["message"].as_str().unwrap();
        assert!(msg.contains("30s") && msg.contains("299s"));
        assert!(msg.contains(&format!("{name} no response")));
        assert!(msg.contains(&format!("{name} 没有回应")));
    }
}

#[tokio::test]
async fn committed_errors_stop_even_with_an_earlier_offer_and_a_cooling_spare() {
    for status in [408, 429, 502, 504] {
        let f = fixture(StatusCode::from_u16(status).unwrap(), "internal").await;
        f.open(1);
        let hold = f.primary_headers_gate.write().await;
        let r = commit(&f, 0, f.request()).await;
        drop(hold);
        let data = bytes(r).await;
        assert!(serde_json::from_slice::<Value>(&data).unwrap()["error"]["message"].is_string());
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
        let attempts = f.quota_attempts().await;
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].status_code, Some(status));
    }

    let f = quota::fixture(StatusCode::BAD_GATEWAY, true).await;
    let hold = f.backup_headers_gate.write().await;
    let r = commit(&f, 1, f.request()).await;
    drop(hold);
    let data = bytes(r).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&data).unwrap()["code"],
        "share_response_error"
    );
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    assert_eq!(account::orders(&f).await, 0);

    let f = account::fixture().await;
    let hold = f.primary_headers_gate.write().await;
    let r = commit(&f, 0, f.request()).await;
    drop(hold);
    let result = bytes(r).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&result).unwrap()["code"],
        "share_response_error"
    );
    assert_eq!(account::orders(&f).await, 0);
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn committed_capacity_refusal_can_still_move() {
    let mut h = HeaderMap::new();
    h.insert(
        "x-tokenswitch-error-code",
        "tokenswitch_share_concurrency_limit_exceeded"
            .parse()
            .unwrap(),
    );
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::CONFLICT;
    let f = QueueFixture::with_responses([true; 6], statuses, h, "full", Some(OK)).await;
    let hold = f.primary_headers_gate.write().await;
    let r = commit(&f, 0, f.request()).await;
    drop(hold);
    assert_eq!(bytes(r).await, OK);
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
}

#[tokio::test]
async fn dropping_either_side_of_commit_closes_the_share_and_releases_the_probe() {
    for committed in [false, true] {
        let f = fixture(StatusCode::OK, OK).await;
        enable_outage(&f).await;
        f.open(0);
        f.end_cooldown(0);
        let breakers = &f.state.store.route_breakers;
        let _hold = f.primary_headers_gate.write().await;
        let mut call = f.at_target(0, f.request()).await;
        assert_eq!(f.waiting.available_permits(), 1023);
        assert_eq!(
            f.state
                .proxy
                .share_request_registry_snapshot()
                .await
                .active_requests,
            1
        );
        assert_eq!(
            f.state.proxy.inflight_by_share_user().await[SHARE]["codex"][OWNER],
            1
        );
        assert!(
            f.state
                .proxy
                .share_requests
                .lock()
                .running
                .values()
                .all(|e| e.persistent_reasoning)
        );
        let r = if committed {
            advance(151).await;
            Some(call.as_mut().await)
        } else {
            None
        };
        assert!(matches!(
            breakers.acquire(&f.route_id, SHARE, true),
            BreakerPermit::Rejected
        ));
        if committed {
            drop(r);
        } else {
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
        assert!(f.state.proxy.inflight_by_share_user().await.is_empty());
        assert!(matches!(
            breakers.acquire(&f.route_id, SHARE, true),
            BreakerPermit::Allowed { guard: Some(_) }
        ));
        // Keep the headers gate locked. Only an actual disconnect can drop
        // the server's pending handler and return this permit.
        tokio::time::timeout(Duration::from_secs(3), async {
            while f.waiting.available_permits() != 1024 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let traffic = f
            .state
            .store
            .get_user_model_routing_traffic(OWNER, None, None)
            .await
            .unwrap();
        let e = &traffic.events[0];
        assert_eq!(
            e.answer_end,
            Some(crate::route_answers::AnswerEnd::ClientLeft)
        );
        assert!(e.status_code.is_none());
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
        assert_eq!(account::orders(&f).await, 0);
    }
}

#[tokio::test]
async fn only_real_results_reach_routing_metrics_history_and_health() {
    for timeout in [false, true] {
        let mut f = fixture(StatusCode::BAD_GATEWAY, "original failure").await;
        let mut config = f.config.metrics.clone();
        config.enabled = true;
        let metrics = crate::metrics::MetricsRegistry::new(config);
        f.state.metrics = metrics.clone();
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        let store = &f.state.store;
        let user = store.ensure_user_by_email(OWNER).await.unwrap();
        f.exhaust_share(0).await;
        if !timeout {
            f.open(0);
        }
        let hold = f.primary_headers_gate.write().await;
        let r = commit(&f, 0, f.request_in_session(Some("check-affinity"))).await;
        assert_eq!(metrics.llm_inflight(), 1);
        let (status, reason) = if timeout {
            advance(510).await;
            (504, "upstream-response-header-timeout")
        } else {
            drop(hold);
            (502, "original failure")
        };
        let data = bytes(r).await;
        assert!(serde_json::from_slice::<Value>(&data).unwrap()["error"].is_object());
        let attempts = f.quota_attempts().await;
        assert_eq!(attempts.last().unwrap().status_code, Some(status));
        assert_eq!(
            f.quota_profile().await.route_recent_results[0].status_code,
            status
        );
        assert!(store.route_affinity.session_counts(&f.route_id).is_empty());
        assert!(store.model_route_runtime.quotas.valid(
            &user.id,
            SHARE,
            Utc::now().timestamp_millis(),
            None
        ));
        assert_eq!(store.route_breakers.is_open(&f.route_id, SHARE), !timeout);
        if timeout {
            for scope in [&f.route_id, &f.target_scope().await] {
                assert!(
                    !store
                        .route_breakers
                        .needs_record(scope, SHARE, BreakerOutcome::Success)
                );
            }
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let snapshot: i64 = store.conn.lock().await.query_row(
                    "SELECT count(*) FROM share_request_error_snapshots WHERE share_id='queue-0' AND status_code=?1 AND body_text=?2",
                    crate::db::params![status, reason], |r| r.get(0)
                ).unwrap();
                if snapshot == 1 && metrics.llm_inflight() == 0
                    && f.state.recent_traffic.snapshot().await.events[0].status_code == Some(status) { break; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        metrics.project_once(store, &mut None).await.unwrap();
        let s = metrics.store().llm_snapshot(300).await.unwrap();
        assert_eq!((s.service.succeeded, s.service.failed), (0, 1));
        let health: i64 = store
            .conn
            .lock()
            .await
            .query_row(
                "SELECT count(*) FROM share_request_health_evidence WHERE share_id='queue-0'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(health, 0);
        assert_eq!(account::orders(&f).await, 0);
    }
}

#[tokio::test]
async fn watchdog_only_relaxes_the_header_phase() {
    let proxy = ProxyRegistry::default();
    let config = ProxyStreamConfig::default();
    let permit = proxy
        .try_acquire_share_permit("late", SHARE, Some("codex"), 1, Some(OWNER))
        .await
        .unwrap();
    let stale = |secs| {
        let registry = proxy.share_requests.lock();
        let e = &registry.running[&permit.lease_id];
        stale_share_request_reason(e, &config, e.phase_started_at + Duration::from_secs(secs))
    };
    assert_eq!(stale(120), Some("response_header_timeout"));
    permit.persistent_reasoning(true);
    assert_eq!(stale(121), None);
    assert_eq!(stale(599), None);
    assert_eq!(stale(600), Some("response_header_timeout"));
    permit.mark_response_headers_received();
    permit.persistent_reasoning(false);
    assert_eq!(
        stale(config.first_event_timeout_secs),
        Some("first_event_timeout")
    );
}

#[tokio::test]
async fn header_wait_requires_an_inspected_non_streaming_json_text_request() {
    let f = fixture(StatusCode::OK, OK).await;
    let check = |path: &'static str, raw: Bytes, encoding: &'static str| {
        let state = &f.state;
        async move {
            let mut req = Request::builder()
                .method("POST")
                .uri(path)
                .header(header::CONTENT_ENCODING, encoding)
                .body(Body::empty())
                .unwrap();
            let context = BodyContext::attach(&mut req, PEER);
            let (parts, _) = req.into_parts();
            if long_answer::json_app(path).is_some() && long_answer::user_text(&parts, PEER) {
                let wait = context.answer_wait.get_or_init(Default::default);
                wait.inspect(state, &context, &parts.headers, &raw, path, "direct")
                    .await;
            }
            if let Some(stream) = long_answer::stream(&parts) {
                return stream
                    .remaining(&state.config.proxy_stream)
                    .as_secs_f64()
                    .ceil() as u64;
            }
            let enabled = long_answer::wait(&parts).is_some_and(long_answer::Wait::enabled);
            model_route_header_timeout(&state.config.proxy_stream, enabled, None).as_secs()
        }
    };
    for path in [
        "/v1/responses",
        "/responses",
        "/openai/v1/responses",
        "/v1/messages",
        "/anthropic/v1/messages",
        "/v1/chat/completions",
        "/v1/v1/chat/completions",
        "/v1/models/m:generateContent",
        "/gemini/v1beta/models/m:generateContent",
    ] {
        assert_eq!(check(path, "{}".into(), "identity").await, 600, "{path}");
        assert_eq!(
            check(path, r#"{"stream":true}"#.into(), "identity").await,
            if path.ends_with(":generateContent") {
                120
            } else {
                330
            }
        );
    }
    for path in [
        "/v1/responses/compact",
        "/v1/responses/resp_1",
        "/v1/completions",
        "/v1/messages/count_tokens",
        "/v1/responses/input_tokens",
        "/v1/models",
        "/v1beta/models/m:streamGenerateContent",
        "/v1beta/models/m:countTokens",
        "/v1/images/generations",
        "/v1/images/edits",
        "/v1/videos",
        "/v1/audio/speech",
        "/v1/embeddings",
        "/_share-router/health",
    ] {
        assert_eq!(check(path, "{}".into(), "identity").await, 120, "{path}");
    }
    let path = "/v1/responses";
    for bad in [
        "",
        "[false]",
        "{",
        "null",
        r#"{"stream":null}"#,
        r#"{"stream":"false"}"#,
        r#"{"stream":true,"stream":false}"#,
    ] {
        assert_eq!(check(path, bad.into(), "identity").await, 120);
    }
    for media in [
        r#"{"tools":[{"type":"image_generation"}]}"#,
        r#"{"modalities":["text","audio"]}"#,
        r#"{"generationConfig":{"responseModalities":["IMAGE"]}}"#,
    ] {
        assert_eq!(check(path, media.into(), "identity").await, 120);
    }
    assert_eq!(check(path, "broken".into(), "gzip").await, 120);
    for (body, seconds) in [(r#"{"stream":false}"#, 600), (r#"{"stream":true}"#, 330)] {
        let encoded = zstd::stream::encode_all(body.as_bytes(), 1).unwrap();
        assert_eq!(check(path, encoded.into(), "zstd").await, seconds);
    }
    let (mut parts, _) = Request::builder()
        .method("POST")
        .uri(path)
        .body(())
        .unwrap()
        .into_parts();
    parts.extensions.insert(responses_ws::Turn::first());
    assert!(!long_answer::user_text(&parts, PEER));
    parts.extensions.clear();
    parts.extensions.insert(DashboardProbe(OWNER.into()));
    assert!(!long_answer::user_text(&parts, PEER));
    parts.extensions.clear();
    parts
        .headers
        .insert("x-tokenswitch-dashboard-test", "1".parse().unwrap());
    assert!(!long_answer::user_text(&parts, PEER));
    let mut config = ProxyStreamConfig::default();
    let mut oversized = vec![b' '; config.request_body_limit_bytes() + 1];
    oversized[..2].copy_from_slice(b"{}");
    assert_eq!(check(path, oversized.into(), "identity").await, 120);
    config.response_header_timeout_secs = 750;
    assert_eq!(
        model_route_header_timeout(&config, true, None).as_secs(),
        750
    );
    config.max_request_lifetime_secs = 500;
    assert_eq!(
        model_route_header_timeout(&config, true, None).as_secs(),
        500
    );
    let remaining = Duration::from_secs(42);
    assert_eq!(
        model_route_header_timeout(&config, true, Some(remaining)),
        remaining
    );
}

#[tokio::test]
async fn market_entry_does_not_install_the_http_wait_or_change_the_reply() {
    let f = fixture(StatusCode::BAD_GATEWAY, "unchanged").await;
    let mut req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header(header::HOST, "queue-0.router.test")
        .header(header::AUTHORIZATION, format!("Bearer {}", f.token))
        .body(Body::from(r#"{"model":"fixture-model","stream":false}"#))
        .unwrap();
    let context = BodyContext::attach(&mut req, PEER);
    let hold = f.primary_headers_gate.write().await;
    let mut call = f
        .at_target(0, forward_market(f.state.clone(), PEER, req))
        .await;
    advance(95).await;
    assert!(futures_util::poll!(&mut call).is_pending());
    assert!(context.answer_wait.get().is_none());
    drop(hold);
    let r = call.await;
    assert_eq!(r.status(), 502);
    assert_eq!(bytes(r).await, "unchanged");
    for (slow, seconds) in [(false, 120), (true, 600)] {
        assert_eq!(
            model_route_header_timeout(&f.state.config.proxy_stream, slow, None).as_secs(),
            seconds
        );
    }
}
