use super::*;
use futures_util::SinkExt;
use serde_json::json;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{
        Error, Message, client::IntoClientRequest, handshake::client::Request as Handshake,
    },
};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

pub(super) async fn endpoint(f: &mut QueueFixture, unified: bool) -> Handshake {
    let app = if unified {
        axum::Router::new().fallback(any(user_model_proxy_handler))
    } else {
        axum::Router::new().fallback(any(proxy_handler))
    }
    .with_state(f.state.clone());
    endpoint_for(f, unified, app).await
}

pub(super) async fn endpoint_for(
    f: &mut QueueFixture,
    unified: bool,
    app: axum::Router,
) -> Handshake {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    f.servers.push(tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    }));
    let mut req = format!("ws://{addr}/v1/responses")
        .into_client_request()
        .unwrap();
    let host = if unified { "api" } else { "queue-0" };
    req.headers_mut().insert(
        header::HOST,
        format!("{host}.{}", f.config.tunnel_domain)
            .parse()
            .unwrap(),
    );
    req.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {}", f.token).parse().unwrap(),
    );
    req.headers_mut()
        .insert("session_id", "ws-session".parse().unwrap());
    req
}

async fn send(socket: &mut Socket, body: Value) {
    socket.send(Message::Text(body.to_string())).await.unwrap();
}

async fn next(socket: &mut Socket) -> Message {
    tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

async fn event(socket: &mut Socket) -> Value {
    serde_json::from_slice(&next(socket).await.into_data()).unwrap()
}

#[tokio::test]
async fn first_turn_limit_has_an_absolute_reset_and_only_public_retry_headers() {
    let mut headers = HeaderMap::new();
    headers.insert("retry-after", HeaderValue::from_static("7200"));
    headers.insert("x-private", HeaderValue::from_static("hidden"));
    let mut f = QueueFixture::with_responses(
        [true; 6],
        [StatusCode::TOO_MANY_REQUESTS; 6],
        headers,
        r#"{"error":{"code":"rate_limit_exceeded","message":"slow down"}}"#,
        None,
    )
    .await;
    let (mut ws, _) = connect_async(endpoint(&mut f, false).await).await.unwrap();
    let before = Utc::now().timestamp();
    send(
        &mut ws,
        json!({"type":"response.create","model":"test","input":"hello"}),
    )
    .await;
    let e = event(&mut ws).await;
    assert_eq!(e["type"], "error");
    assert_eq!(e["status"], 429);
    assert_eq!(e["error"]["type"], "usage_limit_reached");
    assert_eq!(e["error"]["code"], "rate_limit_exceeded");
    let reset = e["error"]["resets_at"].as_i64().unwrap();
    assert!((before + 7200..=Utc::now().timestamp() + 7200).contains(&reset));
    let text = e["headers"][limit_reply::PROMO].as_str().unwrap();
    assert!(text.is_ascii() && text.contains("://") && text.contains("queue-0"));
    assert!(e["headers"].get("x-private").is_none());
    assert!(e["headers"].get("retry-after").is_none());
}

#[tokio::test]
async fn first_gateway_socket_event_explains_the_same_limit_during_cooldown() {
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("14400"));
    let mut f = QueueFixture::with_responses(
        [true; 6],
        [StatusCode::TOO_MANY_REQUESTS; 6],
        headers,
        r#"{"error":{"code":"rate_limit_exceeded","message":"slow down"}}"#,
        None,
    )
    .await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    let before = Utc::now().timestamp();
    for code in ["rate_limit_exceeded", "user_model_route_target_unavailable"] {
        let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
        send(
            &mut ws,
            json!({"type":"response.create","model":"test","input":"hello"}),
        )
        .await;
        let e = event(&mut ws).await;
        assert_eq!(e["type"], "error");
        assert_eq!(e["status"], 429);
        assert_eq!(e["error"]["type"], "usage_limit_reached");
        assert_eq!(e["error"]["code"], code);
        assert!(
            e["error"]["message"]
                .as_str()
                .unwrap()
                .contains("queue-0 已达到上游限额")
        );
        let reset = e["error"]["resets_at"].as_i64().unwrap();
        assert!((before + 14400..=Utc::now().timestamp() + 14400).contains(&reset));
        assert!(
            e["headers"][limit_reply::PROMO]
                .as_str()
                .unwrap()
                .contains("queue-0")
        );
        if code == "user_model_route_target_unavailable" {
            assert_eq!(e["headers"]["x-should-retry"], "false");
        }
    }
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
}

// Advance only the timers under test. Resume before waiting for loopback I/O
// so Tokio cannot jump to the next timer while the kernel delivers a frame.
async fn advance(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

async fn ping(socket: &mut Socket) {
    advance(30).await;
    assert!(matches!(next(socket).await, Message::Ping(_)));
    socket.flush().await.unwrap(); // automatic Pong
}

#[tokio::test]
async fn idle_close_ignores_pongs_and_resets_on_data() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state.config.proxy_stream.responses_ws_idle_timeout_secs = 70;
    let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    ping(&mut ws).await;
    ping(&mut ws).await;
    ws.send(Message::Binary(b"{}".to_vec())).await.unwrap();
    assert_eq!(event(&mut ws).await["status"], 400);
    ping(&mut ws).await;
    ping(&mut ws).await;
    advance(11).await;
    assert!(
        matches!(next(&mut ws).await,Message::Close(Some(frame)) if u16::from(frame.code)==1000)
    );
}

#[tokio::test]
async fn slow_turn_receives_only_pings_until_the_answer_at_150_seconds() {
    for unified in [false, true] {
        let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        let (mut ws, _) = connect_async(endpoint(&mut f, unified).await)
            .await
            .unwrap();
        let hold = f.primary_headers_gate.write().await;
        send(
            &mut ws,
            json!({"type":"response.create","model":"test","input":"slow"}),
        )
        .await;
        tokio::time::timeout(Duration::from_secs(3), async {
            while f.counts()[0] == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        for _ in 0..5 {
            ping(&mut ws).await;
        }
        drop(hold);
        assert_eq!(event(&mut ws).await["type"], "response.created");
        assert_eq!(event(&mut ws).await["type"], "response.completed");
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn long_generation_keeps_pinging_and_restarts_idle_timer() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state.config.proxy_stream.responses_ws_idle_timeout_secs = 40;
    let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    send(
        &mut ws,
        json!({"type":"response.create","model":"test","input":"hold"}),
    )
    .await;
    assert_eq!(event(&mut ws).await["type"], "response.created");
    ping(&mut ws).await;
    ping(&mut ws).await;
    send(&mut ws, json!({"type":"response.cancel"})).await;
    assert_eq!(event(&mut ws).await["status"], 499);
    ping(&mut ws).await;
    advance(11).await;
    assert!(matches!(next(&mut ws).await, Message::Close(_)));
}

#[tokio::test]
async fn warm_expiry_releases_memory_and_requests_full_history() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let (mut ws, _) = connect_async(endpoint(&mut f, false).await).await.unwrap();
    let used = || {
        f.state
            .proxy
            .request_body_budget
            .snapshot()
            .memory_used_bytes
    };
    let warm =
        json!({"type":"response.create","model":"test","input":["prepare"],"generate":false});
    send(&mut ws, warm.clone()).await;
    let id = event(&mut ws).await["response"]["id"].clone();
    assert_eq!(event(&mut ws).await["type"], "response.completed");
    for _ in 0..3 {
        ping(&mut ws).await;
    }
    assert!(used() > 0);
    ping(&mut ws).await;
    assert_eq!(used(), 0);
    for previous in [id, json!("resp_warm_unknown")] {
        send(&mut ws,json!({"type":"response.create","model":"test","previous_response_id":previous,"input":[]})).await;
        let e = event(&mut ws).await;
        assert_eq!(e["status"], 409);
        assert_eq!(e["error"]["code"], "previous_response_not_found");
        assert_eq!(e["error"]["param"], "previous_response_id");
    }
    for (model, input) in [("other", json!([])), ("test", json!("invalid"))] {
        send(&mut ws, warm.clone()).await;
        let id = event(&mut ws).await["response"]["id"].clone();
        assert_eq!(event(&mut ws).await["type"], "response.completed");
        send(
            &mut ws,
            json!({"type":"response.create","model":model,"previous_response_id":id,"input":input}),
        )
        .await;
        let e = event(&mut ws).await;
        assert_eq!(e["status"], 400);
        assert_eq!(e["error"]["code"], "invalid_prewarm_continuation");
    }
    assert_eq!(f.counts(), vec![0; 6]);
}

async fn limited(req: Handshake) {
    assert!(matches!(connect_async(req).await, Err(Error::Http(r)) if r.status()==429));
}

async fn released(f: &QueueFixture) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !f
            .state
            .proxy
            .responses_ws_limiter
            .snapshot()
            .await
            .is_empty()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn user_and_global_limits_release_on_close_and_disconnect() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state.config.proxy_stream.responses_ws_max_connections = 5;
    let req = endpoint(&mut f, true).await;
    let direct = endpoint(&mut f, false).await;
    let (mut a, _) = connect_async(req.clone()).await.unwrap();
    let (b, _) = connect_async(direct).await.unwrap();
    let mut spoof = req.clone();
    spoof
        .headers_mut()
        .insert("cf-connecting-ip", "192.0.2.10".parse().unwrap());
    spoof
        .headers_mut()
        .insert("x-user-id", "someone-else".parse().unwrap());
    limited(spoof).await;
    let mut others = Vec::new();
    for n in 0..4 {
        let mut other = req.clone();
        let token = f
            .state
            .store
            .reset_default_api_token(&format!("user{n}@example.com"))
            .await
            .unwrap()
            .api_token;
        other.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        if n == 3 {
            limited(other).await;
        } else {
            others.push(connect_async(other).await.unwrap().0);
        }
    }
    assert_eq!(
        f.state.proxy.responses_ws_limiter.snapshot().await["global"],
        5
    );
    drop(others);
    a.close(None).await.unwrap();
    drop(b);
    released(&f).await;
    let (mut ws, _) = connect_async(req.clone()).await.unwrap();
    send(
        &mut ws,
        json!({"type":"response.create","model":"test","input":"hold"}),
    )
    .await;
    assert_eq!(event(&mut ws).await["type"], "response.created");
    drop(ws);
    released(&f).await;
    drop(connect_async(req).await.unwrap());
    released(&f).await;
}

pub(super) async fn complete(ws: &mut Socket) {
    send(
        ws,
        json!({"type":"response.create","model":"test","input":["prepare","continue"]}),
    )
    .await;
    assert_eq!(event(ws).await["type"], "response.created");
    assert_eq!(event(ws).await["type"], "response.completed");
}

#[tokio::test]
async fn unified_first_delta_requires_a_bound_target_and_does_not_dispatch() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    for (parent, status) in [
        (json!("unknown"), 409),
        (json!(42), 400),
        (json!("  "), 400),
    ] {
        send(
            &mut ws,
            json!({
                "type":"response.create", "model":"test", "input":"continue",
                "previous_response_id":parent
            }),
        )
        .await;
        let e = event(&mut ws).await;
        assert_eq!(e["status"], status, "{e}");
        if status == 409 {
            assert_eq!(e["error"]["code"], "previous_response_not_found");
        }
    }
    assert_eq!(f.counts(), vec![0; 6]);
    complete(&mut ws).await;
    assert_eq!(f.counts(), vec![1, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn client_conflict_preserves_error_and_allows_full_retry_without_failover() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    complete(&mut ws).await;
    send(
        &mut ws,
        json!({
            "type":"response.create", "model":"test",
            "input":"continue", "previous_response_id":"resp_ok"
        }),
    )
    .await;
    let e = event(&mut ws).await;
    assert_eq!(e["type"], "error");
    assert_eq!(e["status"], 409, "{e}");
    assert_eq!(
        e["error"],
        json!({"code":"previous_response_not_found","param":"previous_response_id","message":"No response with ID resp_ok"})
    );
    assert_eq!(f.counts(), vec![2, 0, 0, 0, 0, 0]);
    assert_eq!(
        f.state
            .proxy
            .share_request_registry_snapshot()
            .await
            .active_requests,
        0
    );
    request_body::body_memory_released(&f).await;
    for scope in [&f.route_id, &f.target_scope().await] {
        assert!(!f.state.store.route_breakers.needs_record(
            scope,
            "queue-0",
            crate::route_breaker::BreakerOutcome::Success
        ));
    }
    let orders: i64 = f
        .state
        .store
        .conn
        .lock()
        .await
        .query_row("SELECT count(*) FROM token_market_orders", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(orders, 0);
    assert!(!overflow::refused(StatusCode::CONFLICT, &HeaderMap::new()));
    complete(&mut ws).await;
    assert_eq!(f.counts(), vec![3, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn balanced_session_sticks_across_turns() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.set_strategy(crate::models::ModelRouteStrategy::Balanced)
        .await;
    let req = endpoint(&mut f, true).await;
    let (mut ws, _) = connect_async(req.clone()).await.unwrap();
    complete(&mut ws).await;
    complete(&mut ws).await;
    assert_eq!(f.counts(), vec![2, 0, 0, 0, 0, 0]);
    let mut other = req;
    other
        .headers_mut()
        .insert("session_id", "different-session".parse().unwrap());
    let (mut second, _) = connect_async(other).await.unwrap();
    complete(&mut second).await;
    assert_eq!(f.counts(), vec![2, 1, 0, 0, 0, 0]);
}

#[tokio::test]
async fn a_parent_stays_on_its_cooling_share() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    complete(&mut ws).await;
    f.open(0);
    send(&mut ws, json!({"type":"response.create","model":"test","input":"next","previous_response_id":"resp_ok"})).await;
    assert_eq!(event(&mut ws).await["type"], "response.created");
    assert_eq!(event(&mut ws).await["type"], "response.completed");
    assert_eq!(f.counts(), [2, 0, 0, 0, 0, 0]);
    assert!(!f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
}

#[tokio::test]
async fn only_a_parentless_turn_can_move_after_an_explicit_http_refusal() {
    for (input, status, code) in [
        ("missing-model", 404, "model_not_found"),
        ("unreadable", 400, "invalid_encrypted_content"),
    ] {
        let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
        let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
        let mut request = json!({"type":"response.create","model":"test","input":input});
        send(&mut ws, request.clone()).await;
        assert_eq!(event(&mut ws).await["type"], "response.created");
        assert_eq!(event(&mut ws).await["type"], "response.completed");
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);

        request["previous_response_id"] = json!("resp_ok");
        send(&mut ws, request).await;
        let error = event(&mut ws).await;
        assert_eq!(error["status"], status);
        assert_eq!(error["error"]["code"], code);
        assert_eq!(f.counts(), [1, 2, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn a_full_share_can_only_hand_off_a_turn_without_a_parent() {
    let code = "tokenswitch_user_concurrency_limit_exceeded";
    let mut headers = HeaderMap::new();
    headers.insert("x-tokenswitch-error-code", HeaderValue::from_static(code));
    let mut f = QueueFixture::with_responses(
        [true; 6],
        [StatusCode::OK; 6],
        headers,
        r#"{"error":{"code":"tokenswitch_user_concurrency_limit_exceeded"}}"#,
        None,
    )
    .await;
    let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    complete(&mut ws).await;
    f.primary_status.store(409, AtomicOrdering::SeqCst);
    send(&mut ws, json!({"type":"response.create","model":"test","input":"next","previous_response_id":"resp_ok"})).await;
    let error = event(&mut ws).await;
    assert_eq!(error["status"], 409);
    assert_eq!(error["error"]["code"], code);
    assert_eq!(f.counts(), [2, 0, 0, 0, 0, 0]);

    complete(&mut ws).await;
    assert_eq!(f.counts(), [3, 1, 0, 0, 0, 0]);
}

#[tokio::test]
async fn a_parentless_turn_can_also_move_after_router_admission_refuses_it() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let _running = f.occupy_share("queue-0", "other@example.com").await;
    let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    complete(&mut ws).await;
    assert_eq!(f.counts(), [0, 1, 0, 0, 0, 0]);
}

#[tokio::test]
async fn websocket_ambiguous_failure_is_not_replayed() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let (mut ws, upgrade) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    assert!(
        upgrade.headers()["x-codex-websocket-max-message-bytes"]
            .to_str()
            .unwrap()
            .parse::<usize>()
            .unwrap()
            > 0
    );
    send(
        &mut ws,
        json!({"type":"response.create","model":"test","input":"uncertain"}),
    )
    .await;
    let error = event(&mut ws).await;
    assert_eq!(error["status"], 502, "{error}");
    assert_eq!(error["error"]["code"], "response_outcome_unknown");
    assert_eq!(error["error"]["retryable"], false);
    assert_eq!(f.counts(), vec![1, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn websocket_control_requires_negotiated_route_and_exact_id() {
    for supported in [false, true] {
        let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
        if supported {
            let route = f.state.proxy.route_by_share_id("queue-0").await.unwrap();
            let mut h = HeaderMap::new();
            h.insert(crate::ingress_context::WS_CAPABILITY, "v1".parse().unwrap());
            route.observe_tunnel_encoding(&h);
        }
        let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
        send(
            &mut ws,
            json!({"type":"response.create","model":"test","input":"hold"}),
        )
        .await;
        assert_eq!(event(&mut ws).await["response"]["id"], "resp_hold");
        for kind in ["response.cancel", "response.interrupt"] {
            send(
                &mut ws,
                json!({"type":kind,"response_id":"resp_old","mode":"discard_partial_items"}),
            )
            .await;
            assert_eq!(
                event(&mut ws).await["error"]["code"],
                "invalid_response_control"
            );
        }
        send(&mut ws,json!({"type":"response.interrupt","response_id":"resp_hold","mode":"discard_partial_items"})).await;
        let ack = event(&mut ws).await;
        if supported {
            assert_eq!(ack["type"], "response.interrupt.accepted", "{ack}");
        } else {
            assert_eq!(ack["error"]["code"], "interrupt_not_supported");
        }
        send(
            &mut ws,
            json!({"type":"response.cancel","response_id":"resp_hold"}),
        )
        .await;
        assert_eq!(event(&mut ws).await["status"], 499);
        assert_eq!(f.counts(), vec![1 + usize::from(supported), 0, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn websocket_stale_parent_or_replaced_route_cannot_move_a_delta() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    complete(&mut ws).await;
    // An opaque parent cannot move even if other answers just demoted this Share.
    f.exhaust_share(0).await;
    f.state
        .store
        .model_route_runtime
        .answers
        .defer_for_test(&f.route_id, "queue-0");
    for parent in ["unrelated", "resp_ok", "resp_ok"] {
        if parent == "resp_ok" && f.counts()[0] == 2 {
            let route = f.state.proxy.route_by_share_id("queue-0").await.unwrap();
            f.state
                .proxy
                .set_route_with_kind(
                    "queue-0".into(),
                    route.route_target().to_owned(),
                    RouteKind::Share,
                    Some(route.installation_id().unwrap().into()),
                    None,
                    Some("queue-0".into()),
                    None,
                    false,
                    -1,
                    None,
                )
                .await;
        }
        send(&mut ws,json!({"type":"response.create","model":"test","previous_response_id":parent,"input":"delta"})).await;
        let reply = event(&mut ws).await;
        if reply["type"] == "response.created" {
            assert_eq!(parent, "resp_ok");
            assert_eq!(event(&mut ws).await["type"], "response.completed");
        } else {
            assert_eq!(reply["status"], 409, "{reply}");
        }
    }
    assert_eq!(f.counts(), vec![2, 0, 0, 0, 0, 0]);
}

/// Optional cross-repository test. The executable is a local Rust test
/// binary built from the Client repository. No live data or real credentials.
#[tokio::test]
#[ignore = "requires a local TOKENSWITCH_CLIENT_TEST_BIN"]
async fn responses_paired_loopback() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let current = f.state.proxy.route_by_share_id("queue-0").await.unwrap();
    let installation = current.installation_id().unwrap().to_owned();
    let secret = f
        .state
        .store
        .ingress_control_secret(&installation, Some("queue-0"))
        .await
        .unwrap()
        .unwrap();
    let mut peer =
        tokio::process::Command::new(std::env::var_os("TOKENSWITCH_CLIENT_TEST_BIN").unwrap())
            .args(["--ignored", "codex_ws_turn_loopback_peer", "--nocapture"])
            .env("TOKENSWITCH_LOOPBACK_PEER", "1")
            .env("TOKENSWITCH_MAX_INFLIGHT", "1")
            .env("RUST_MIN_STACK", "67108864")
            .env_remove("TOKENSWITCH_OUTBOUND_PROXY")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
    let mut pipe = peer.stdin.take().unwrap();
    pipe.write_all(format!("{}\n", json!([f.config.router_id(), installation, secret])).as_bytes())
        .await
        .unwrap();
    let mut stdout = BufReader::new(peer.stdout.take().unwrap()).lines();
    let address = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(line) = stdout.next_line().await.unwrap() {
            if let Some(addr) = line.strip_prefix("READY ") {
                return addr.parse::<SocketAddr>().unwrap();
            }
        }
        panic!("loopback companion exited during setup")
    })
    .await
    .unwrap();
    assert!(address.ip().is_loopback());
    f.state
        .proxy
        .set_route_with_kind(
            "queue-0".into(),
            address.to_string(),
            RouteKind::Share,
            Some(installation.clone()),
            None,
            Some("queue-0".into()),
            None,
            false,
            -1,
            None,
        )
        .await;
    let route = f.state.proxy.route_by_share_id("queue-0").await.unwrap();
    let path = "/_share-router/health";
    let health = crate::ctl_client::authorize_control_request(
        f.state.proxy_http.get(format!("http://{address}{path}")),
        "GET",
        path,
        &installation,
        &secret,
        &[],
    )
    .send()
    .await
    .unwrap();
    assert!(health.status().is_success(), "{:?}", health.status());
    route.observe_tunnel_encoding(health.headers());
    assert!(route.transport.responses_session.load(Ordering::Acquire));
    assert!(
        crate::proxy::responses_trace::provider(&f.state, "queue-0")
            .await
            .is_some()
    );
    let mut i = 0;
    for unified in [false, true] {
        for short in [false, true] {
            let mut req = endpoint(&mut f, unified).await;
            if short {
                *req.uri_mut() = req
                    .uri()
                    .to_string()
                    .replace("/v1/responses", "/responses")
                    .parse()
                    .unwrap();
            }
            req.headers_mut().remove("session_id");
            req.headers_mut().insert(
                crate::ingress_context::WS_CAPABILITY,
                "spoof".parse().unwrap(),
            );
            let (mut ws, _) = connect_async(req).await.unwrap();
            let mut parent = Value::Null;
            for step in 0..20 {
                let input = if i % 2 == 0 {
                    json!([{"role":"user","content":format!("question {i}")}])
                } else {
                    json!([{"type":"function_call_output","call_id":format!("call_{i}"),"output":"ok"}])
                };
                let mut request = json!({"model":"gpt-5.4","type":"response.create","input":input,
                    "tools":[{"type":"function","name":"lookup","parameters":{"type":"object","properties":{}}}]});
                if step == 0 {
                    send(&mut ws,json!({"model":"gpt-5.4","type":"response.create","generate":false,"input":[]})).await;
                    assert_eq!(event(&mut ws).await["type"], "response.created");
                    parent = event(&mut ws).await["response"]["id"].clone();
                }
                request["previous_response_id"] = parent;
                send(&mut ws, request).await;
                let created = event(&mut ws).await;
                assert_eq!(created["type"], "response.created", "step {i} {created}");
                if i % 2 == 0 {
                    assert_eq!(event(&mut ws).await["type"], "response.output_item.done");
                }
                let done = event(&mut ws).await;
                assert_eq!(done["type"], "response.completed", "{done}");
                parent = done["response"]["id"].clone();
                assert_eq!(parent, created["response"]["id"]);
                i += 1;
            }
            ws.close(None).await.unwrap();
        }
    }
    assert_eq!(f.counts(), vec![0; 6]);
    assert_eq!(f.state.proxy.responses_traces.count("ws_new"), 4);
    assert_eq!(f.state.proxy.responses_traces.count("ws_delta"), 76);
    pipe.write_all(b"check\n").await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(15), peer.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success(), "{status}");
}

async fn expect_restart(ws: &mut Socket) {
    let Message::Close(Some(frame)) = next(ws).await else {
        panic!("expected a service restart close frame");
    };
    assert_eq!(u16::from(frame.code), 1012);
    assert_eq!(frame.reason, "restarting");
}

#[tokio::test]
async fn shutdown_waits_for_the_idle_upgrade_to_send_1012() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let (mut ws, _) = connect_async(endpoint(&mut f, false).await).await.unwrap();
    let drain = &f.state.metrics.run_health.drain;
    drain.begin();
    drain.wait().await;
    expect_restart(&mut ws).await;
    assert!(
        f.state
            .proxy
            .responses_ws_limiter
            .snapshot()
            .await
            .is_empty()
    );
    assert_eq!(drain.summary(), (0, false));
}

#[tokio::test]
async fn shutdown_finishes_exactly_one_generation_before_1012() {
    use futures_util::FutureExt;
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let mut config = f.config.metrics.clone();
    config.enabled = true;
    f.state.metrics = crate::metrics::MetricsRegistry::new(config);
    let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    let metrics = &f.state.metrics;
    let drain = &metrics.run_health.drain;
    let headers = f.primary_headers_gate.write().await;
    let create = json!({"type":"response.create","model":"test","input":"hello"});
    send(&mut ws, create.clone()).await;
    while f.counts()[0] == 0 {
        tokio::task::yield_now().await;
    }
    drain.begin();
    advance(10).await;
    assert!(drain.wait().now_or_never().is_none());
    send(&mut ws, create).await;
    assert_eq!(event(&mut ws).await["status"], 409);
    drop(headers);
    assert_eq!(event(&mut ws).await["type"], "response.created");
    assert_eq!(event(&mut ws).await["type"], "response.completed");
    expect_restart(&mut ws).await;
    drain.wait().await;
    assert_eq!(drain.summary(), (1, false));
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    assert_eq!(metrics.llm_inflight(), 0);
    assert_eq!(
        f.state
            .proxy
            .share_request_registry_snapshot()
            .await
            .active_requests,
        0
    );
    metrics.flush_requests(&f.state.store).await;
    let usage = metrics.store().llm_snapshot(300).await.unwrap();
    assert_eq!((usage.service.succeeded, usage.service.failed), (1, 0));
    let _ = std::fs::remove_file(&f.config.metrics.db_path);
}
