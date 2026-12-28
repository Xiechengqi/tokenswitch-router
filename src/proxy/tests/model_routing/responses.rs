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

async fn endpoint(f: &mut QueueFixture, unified: bool) -> Handshake {
    let app = if unified {
        axum::Router::new().fallback(any(user_model_proxy_handler))
    } else {
        axum::Router::new().fallback(any(proxy_handler))
    }
    .with_state(f.state.clone());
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
            .get_default_api_token(&format!("user{n}@example.com"))
            .await
            .unwrap()
            .api_token
            .unwrap();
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

async fn complete(ws: &mut Socket) {
    send(
        ws,
        json!({"type":"response.create","model":"test","input":["prepare","continue"]}),
    )
    .await;
    assert_eq!(event(ws).await["type"], "response.created");
    assert_eq!(event(ws).await["type"], "response.completed");
}

#[tokio::test]
async fn client_conflict_preserves_error_and_allows_full_retry_without_failover() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let (mut ws, _) = connect_async(endpoint(&mut f, true).await).await.unwrap();
    send(
        &mut ws,
        json!({
            "type":"response.create", "model":"test",
            "input":"continue", "previous_response_id":"resp_missing"
        }),
    )
    .await;
    let e = event(&mut ws).await;
    assert_eq!(e["type"], "error");
    assert_eq!(e["status"], 409, "{e}");
    assert_eq!(
        e["error"],
        json!({"code":"previous_response_not_found","param":"previous_response_id","message":"No response with ID resp_missing"})
    );
    assert_eq!(f.counts(), vec![1, 0, 0, 0, 0, 0]);
    assert_eq!(
        f.state
            .proxy
            .share_request_registry_snapshot()
            .await
            .active_requests,
        0
    );
    assert_eq!(
        f.state
            .proxy
            .request_body_budget
            .snapshot()
            .memory_used_bytes,
        0
    );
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
    assert_eq!(f.counts(), vec![2, 0, 0, 0, 0, 0]);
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
