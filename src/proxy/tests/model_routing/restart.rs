use super::*;
use crate::db::params;
use tokio::time::{Instant as Clock, advance};

const ID: &str = "queue-0";
const S: Duration = Duration::from_secs(1);

/// Timers fire on whole milliseconds.
fn waited(start: Clock) -> bool {
    (15 * S..16 * S).contains(&start.elapsed())
}

async fn boot(f: &mut QueueFixture, age: i64, down: bool) {
    let started = Utc::now().timestamp_millis();
    let stop = started - 600_000;
    let c = f.state.store.conn.lock().await;
    c.execute(
        "INSERT INTO share_daily_watch VALUES(?1,?2)",
        params![ID, stop],
    )
    .unwrap();
    c.execute(
        "INSERT OR REPLACE INTO installation_notification_state
        (installation_id,last_heartbeat_at,created_at,updated_at)
        SELECT installation_id,?1,created_at,updated_at FROM shares WHERE share_id=?2",
        params![
            DateTime::from_timestamp_millis(stop - age)
                .unwrap()
                .to_rfc3339(),
            ID
        ],
    )
    .unwrap();
    if down {
        c.execute(
            "INSERT INTO share_daily_outages VALUES(?1,?2,NULL,'share_offline')",
            params![ID, stop - 1],
        )
        .unwrap();
    }
    f.state.recovery = Arc::new(crate::share_daily::Recovery::load(&c, started).unwrap());
    // A post-start heartbeat cannot change the previous process's snapshot.
    c.execute(
        "UPDATE installation_notification_state SET last_heartbeat_at=?1",
        params![Utc::now().to_rfc3339()],
    )
    .unwrap();
    f.state.start_instant = Clock::now().into_std();
}

async fn restore(f: &QueueFixture, route: RouteEntry) {
    f.state
        .proxy
        .set_route_with_kind(
            route.subdomain,
            route.backend,
            RouteKind::Share,
            route.installation_id,
            None,
            route.share_id,
            None,
            false,
            -1,
            None,
        )
        .await;
}

#[tokio::test]
async fn ten_minute_stop_then_one_live_request_at_second_ten() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let mut metrics = f.config.metrics.clone();
    metrics.enabled = true;
    f.state.metrics = crate::metrics::MetricsRegistry::new(metrics);
    let route = f.state.proxy.route_by_share_id(ID).await.unwrap();
    f.state.proxy.remove_route(ID).await;
    tokio::time::pause();
    boot(&mut f, 120_000, false).await;
    advance(5 * S).await;
    let call = direct_attempt(&f, &f.token);
    tokio::pin!(call);
    assert!(futures_util::poll!(&mut call).is_pending());
    assert!(f.state.store.conn.try_lock().is_ok());
    assert!(f.state.proxy.inflight_by_share().await.is_empty());
    assert_eq!(f.state.metrics.llm_inflight(), 0);
    advance(5 * S).await;
    restore(&f, route).await;
    tokio::time::resume();
    let response = call.await;
    assert_eq!(response.status(), 200);
    axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    assert_eq!(f.state.metrics.llm_inflight(), 0);
    assert_eq!(f.state.metrics.queued_proxy_metrics(), 1);
}

#[tokio::test]
async fn stale_heartbeat_open_outage_and_elapsed_window_do_not_wait() {
    for (age, down, elapsed) in [(120_001, false, 5), (0, true, 5), (0, false, 91)] {
        let mut f = QueueFixture::new([false; 6], [StatusCode::OK; 6]).await;
        tokio::time::pause();
        boot(&mut f, age, down).await;
        advance(elapsed * S).await;
        let start = Clock::now();
        assert_eq!(direct_attempt(&f, &f.token).await.status(), 503);
        assert!(start.elapsed() < S);
        tokio::time::resume();
    }
}

#[tokio::test]
async fn waiting_limit_cancellation_stop_and_key_revocation() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let route = f.state.proxy.route_by_share_id(ID).await.unwrap();
    f.state.proxy.remove_route(ID).await;
    tokio::time::pause();
    boot(&mut f, 0, false).await;
    let mut waiting = Vec::new();
    for _ in 0..128 {
        let mut future = f.state.wait_for_shares(vec![(ID.into(), ID.into())]);
        assert!(futures_util::poll!(&mut future).is_pending());
        waiting.push(future);
        // One poll of this test may only take so many locks.
        tokio::task::yield_now().await;
    }
    let at = Clock::now();
    assert_eq!(direct_attempt(&f, &f.token).await.status(), 503);
    assert_eq!(at.elapsed(), Duration::ZERO);
    drop(waiting.pop());
    let mut next = f.state.wait_for_shares(vec![(ID.into(), ID.into())]);
    assert!(futures_util::poll!(&mut next).is_pending());
    drop(waiting);
    drop(next);
    let call = direct_attempt(&f, &f.token);
    tokio::pin!(call);
    assert!(futures_util::poll!(&mut call).is_pending());
    f.state
        .store
        .conn
        .lock()
        .await
        .execute("DELETE FROM user_api_tokens", [])
        .unwrap();
    restore(&f, route).await;
    assert_eq!(call.await.status(), 401);
    assert_eq!(f.counts()[0], 0);
    f.state.proxy.remove_route(ID).await;
    let mut wait = f.state.wait_for_shares(vec![(ID.into(), ID.into())]);
    assert!(futures_util::poll!(&mut wait).is_pending());
    f.state.metrics.run_health.drain.stop.cancel();
    assert!(!wait.await);
    assert_eq!(at.elapsed(), Duration::ZERO);
}

#[tokio::test]
async fn gateway_prefers_live_backup_and_wakes_on_first_restored_candidate() {
    let mut f = QueueFixture::new(
        [false, true, false, false, false, false],
        [StatusCode::OK; 6],
    )
    .await;
    boot(&mut f, 0, false).await;
    let response = f.request().await;
    assert_eq!(response.status(), 200);
    assert_eq!(f.counts(), [0, 1, 0, 0, 0, 0]);
    drop(response);
    let route = f.state.proxy.route_by_share_id("queue-1").await.unwrap();
    f.state.proxy.remove_route("queue-1").await;
    tokio::time::pause();
    let call = f.request();
    tokio::pin!(call);
    assert!(futures_util::poll!(&mut call).is_pending());
    advance(5 * S).await;
    restore(&f, route).await;
    tokio::time::resume();
    assert_eq!(call.await.status(), 200);
    assert_eq!(f.counts(), [0, 2, 0, 0, 0, 0]);
}

const MESSAGE: &str = "TokenSwitch just restarted and is reconnecting to this Share. Please try again in a few seconds.";

#[tokio::test]
async fn fifteen_second_timeout_has_the_same_protocol_error_on_both_hosts() {
    let mut f = QueueFixture::new([false; 6], [StatusCode::OK; 6]).await;
    tokio::time::pause();
    boot(&mut f, 0, false).await;
    for host in [ID, "api"] {
        let start = Clock::now();
        let r = call_with_key(&f, host, "/v1/responses", Some(&f.token)).await;
        assert!(waited(start));
        assert_eq!(r.status(), 503);
        assert_eq!(r.headers()[header::RETRY_AFTER], "5");
        assert_eq!(r.headers()["x-tokenswitch-error-code"], "share_offline");
        let raw = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(v["error"]["code"], "share_offline");
        assert_eq!(v["error"]["message"], MESSAGE);
    }
    assert_eq!(f.counts(), [0; 6]);
}

#[tokio::test]
async fn websocket_checks_key_then_waits_for_upgrade_or_returns_json() {
    use tokio_tungstenite::{connect_async, tungstenite::Error};
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let route = f.state.proxy.route_by_share_id(ID).await.unwrap();
    f.state.proxy.remove_route(ID).await;
    boot(&mut f, 0, false).await;
    let app = crate::api::router(f.state.clone());
    let req = super::responses::endpoint_for(&mut f, false, app).await;
    let mut invalid = req.clone();
    invalid.headers_mut().insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer ccrt_wrong_ws"),
    );
    let Err(Error::Http(r)) = connect_async(invalid).await else {
        panic!("invalid key upgraded")
    };
    assert_eq!(r.status(), 401);
    assert!(
        r.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );

    // An idle paused clock jumps to the end of the wait. Sockets need real
    // time everywhere else.
    tokio::time::pause();
    let Err(Error::Http(r)) = connect_async(req.clone()).await else {
        panic!("unavailable Share upgraded")
    };
    assert_eq!(r.status(), 503);
    assert_eq!(r.headers()[header::RETRY_AFTER], "5");
    let json: Value = serde_json::from_slice(r.body().as_deref().unwrap()).unwrap();
    assert_eq!(json["error"]["message"], MESSAGE);
    let connect = tokio::spawn(connect_async(req.clone()));
    loop {
        if f.state.proxy.routes.read().await[ID]
            .transition
            .waiters
            .load(Ordering::Acquire)
            > 0
        {
            break;
        }
        assert!(!connect.is_finished());
        tokio::task::yield_now().await;
    }
    advance(5 * S).await;
    restore(&f, route).await;
    tokio::time::resume();
    let (socket, response) = connect.await.unwrap().unwrap();
    assert_eq!(response.status(), 101);
    drop(socket);
    f.state.proxy.remove_route(ID).await;
    tokio::time::pause();
    advance(91 * S).await;
    tokio::time::resume();
    let Err(Error::Http(r)) = connect_async(req).await else {
        panic!("offline Share upgraded")
    };
    assert_eq!(r.status(), 503);
    let json: Value = serde_json::from_slice(r.body().as_deref().unwrap()).unwrap();
    assert_eq!(json["error"]["code"], "share_offline");
    assert_ne!(json["error"]["message"], MESSAGE);
}

#[tokio::test]
async fn missing_transport_is_neither_a_public_failure_nor_an_outage_streak() {
    use crate::share_daily::{outage, service_counts};
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let email = "owner@example.com";
    let share = "restart-evidence";
    f.state.recovery = Arc::new(crate::share_daily::Recovery::fixture(share, share));
    let parts = Request::post("/v1/responses")
        .body(Body::empty())
        .unwrap()
        .into_parts()
        .0;
    let proxy = &f.state.proxy;
    proxy
        .set_route(
            share.into(),
            "127.0.0.1:9".into(),
            None,
            Some(share.into()),
            None,
            false,
            -1,
            None,
        )
        .await;
    let route = proxy.route_by_share_id(share).await.unwrap();
    outage::watch_test_buyer(share, email);
    for _ in 0..3 {
        overflow::observe_offline(&f.state, None, &parts, share, email);
        let mut guard = share_llm_proxy_metrics_guard(
            &f.state,
            &route,
            Some("transport"),
            None,
            None,
            true,
            None,
        )
        .unwrap();
        guard.status = 503;
        guard.terminal = Some("transport_error");
        guard.caller_email = Some(email.into());
        guard.count_service = true;
        overflow::observe_offline(&f.state, Some(&mut guard), &parts, share, email);
    }
    assert_eq!(outage::failure_count(share), 0);
    let c = f.state.store.conn.lock().await;
    let ts = Utc::now().timestamp_millis();
    service_counts::flush(&c, ts);
    let values = serde_json::json!({(share):email}).to_string();
    assert!(
        !service_counts::batch(&c, &values, true, ts, 86_400_000)
            .unwrap()
            .contains_key(share)
    );
}

#[tokio::test]
async fn direct_timeout_does_not_consume_a_streaming_upload() {
    let mut f = QueueFixture::new([false; 6], [StatusCode::OK; 6]).await;
    tokio::time::pause();
    boot(&mut f, 0, false).await;
    let body = futures_util::stream::poll_fn::<Result<Bytes, std::io::Error>, _>(|_| {
        panic!("polled the upload while waiting for a Share")
    });
    let req = Request::post("/v1/responses")
        .header(header::HOST, "queue-0.router.test")
        .header("x-api-key", &f.token)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from_stream(body))
        .unwrap();
    let peer = ConnectInfo("127.0.0.1:3456".parse().unwrap());
    let start = Clock::now();
    let result = proxy_handler(State(f.state.clone()), peer, req).await;
    assert_eq!(result.status(), 503);
    assert!(waited(start));
}

#[tokio::test]
async fn a_sent_gateway_request_never_restarts_on_a_returning_backup() {
    let mut f = QueueFixture::new(
        [true, false, false, false, false, false],
        [StatusCode::SERVICE_UNAVAILABLE; 6],
    )
    .await;
    boot(&mut f, 0, false).await;
    let r = f.request().await;
    assert_eq!(r.status(), 503);
    let raw = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains(MESSAGE));
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn after_the_wait_only_an_agreed_buyer_moves_to_pay_as_you_go() {
    for agreed in [true, false] {
        let mut f = QueueFixture::new([false; 6], [StatusCode::OK; 6]).await;
        enable_outage(&f).await;
        if !agreed {
            f.state
                .store
                .conn
                .lock()
                .await
                .execute("UPDATE share_daily_subscriptions SET overflow_outage=0", [])
                .unwrap();
        }
        tokio::time::pause();
        boot(&mut f, 0, false).await;
        let start = Clock::now();
        let direct = direct_attempt(&f, &f.token).await;
        assert!(waited(start));
        assert_eq!(
            direct.extensions().get::<overflow::Pending>().is_some(),
            agreed
        );
        // No supplier in the fixture, so the purchase handler explains itself.
        let gateway = f.request().await;
        assert_eq!(gateway.status(), 503);
        let raw = axum::body::to_bytes(gateway.into_body(), 4096)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(v["error"]["message"] != MESSAGE, agreed, "{v}");
        assert_eq!(account::orders(&f).await, 0);
        tokio::time::resume();
    }
}
