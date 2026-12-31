use super::*;
use tokio::time::{Instant as Clock, advance, pause, resume};

const A: &str = "queue-0";
const B: &str = "queue-1";
const OWNER: &str = "owner@example.com";
const CODE: &str = "x-tokenswitch-error-code";
const FULL: &str = "tokenswitch_share_concurrency_limit_exceeded";

async fn queued<'a>(
    f: &QueueFixture,
    share: &str,
    request: impl Future<Output = Response> + 'a,
) -> std::pin::Pin<Box<dyn Future<Output = Response> + 'a>> {
    let mut call = Box::pin(request);
    let waiting = || f.state.proxy.share_requests.lock().waiting(share);
    let before = waiting();
    for _ in 0..1000 {
        assert!(futures_util::poll!(&mut call).is_pending(), "early headers");
        if waiting() == before + 1 {
            return call;
        }
        tokio::task::yield_now().await;
    }
    panic!("no ticket for {share}");
}

async fn fixture() -> QueueFixture {
    QueueFixture::new([true; 6], [StatusCode::OK; 6]).await
}

fn empty(f: &QueueFixture) {
    let state = f.state.proxy.share_requests.lock();
    assert_eq!(state.waiting(A) + state.waiting(B), 0);
    assert!(state.running.is_empty());
}

#[tokio::test]
async fn disconnect_removes_the_head_and_the_next_user_sends_once() {
    let f = fixture().await;
    let running = f.occupy_share(A, OWNER).await;
    pause();
    let first = queued(&f, A, direct_attempt(&f, &f.token)).await;
    let second = queued(&f, A, direct_attempt(&f, &f.token)).await;
    advance(Duration::from_secs(10)).await;
    drop(first);
    assert_eq!(f.state.proxy.share_requests.lock().waiting(A), 1);
    assert_eq!(f.counts(), [0; 6]);
    drop(running);
    resume();
    let r = second.await;
    assert_eq!(r.status(), 200);
    axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    empty(&f);
}

#[tokio::test]
async fn timeout_closed_queue_and_per_user_bound_use_the_ordinary_conflict() {
    let f = fixture().await;
    let running = f.occupy_share(A, OWNER).await;
    pause();
    let at = Clock::now();
    let call = || direct_attempt(&f, &f.token);
    let r = share_queue::QUEUE_MS.scope(0, call()).await;
    assert_eq!(r.status(), 409);
    assert!(at.elapsed().is_zero());
    assert_eq!(f.state.proxy.share_requests.lock().waiting(A), 0);
    let mut waiting = Vec::new();
    for _ in 0..8 {
        waiting.push(queued(&f, A, call()).await);
    }
    let r = call().await;
    assert_eq!(r.status(), 409);
    assert!(at.elapsed().is_zero());
    let raw = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    assert!(String::from_utf8_lossy(&raw).contains("at once and is full"));
    let mut last = waiting.pop().unwrap();
    drop(waiting);
    advance(Duration::from_millis(29_999)).await;
    assert!(futures_util::poll!(&mut last).is_pending());
    advance(Duration::from_millis(1)).await;
    let r = last.await;
    assert_eq!(r.status(), 409);
    assert_eq!(r.headers()[CODE], FULL);
    assert!(!r.headers().contains_key(header::RETRY_AFTER));
    assert!(r.extensions().get::<share_queue::Busy>().is_none());
    let raw = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    assert!(String::from_utf8_lossy(&raw).contains("within 30 seconds"));
    assert_eq!(f.counts(), [0; 6]);
    drop(running);
    empty(&f);
}

#[tokio::test]
async fn change_of_route_offline_and_shutdown_end_an_ordinary_wait() {
    for change in ["replace", "offline", "shutdown"] {
        let f = fixture().await;
        let running = f.occupy_share(A, OWNER).await;
        pause();
        let call = queued(&f, A, direct_attempt(&f, &f.token)).await;
        let at = Clock::now();
        match change {
            "replace" => {
                f.state
                    .proxy
                    .set_route(
                        A.into(),
                        "127.0.0.1:1".into(),
                        None,
                        Some(A.into()),
                        None,
                        false,
                        1,
                        None,
                    )
                    .await
            }
            "offline" => f.state.proxy.remove_route(A).await,
            _ => {
                f.state.metrics.run_health.drain.begin();
            }
        }
        assert_eq!(call.await.status(), 503);
        assert!(at.elapsed().is_zero());
        assert_eq!(f.counts(), [0; 6]);
        drop(running);
        empty(&f);
        resume();
    }
}

#[tokio::test]
async fn release_rechecks_key_access_and_model_before_sending() {
    for change in ["key", "permission", "model", "gateway-key"] {
        let f = fixture().await;
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        let running = f.occupy_share(A, OWNER).await;
        pause();
        let host = if change == "gateway-key" { "api" } else { A };
        let call = queued(
            &f,
            A,
            call_with_key(&f, host, "/v1/responses", Some(&f.token)),
        )
        .await;
        let store = &f.state.store;
        match change {
            "model" => {
                store
                    .replace_share_requested_model_blocks(
                        A,
                        OWNER,
                        0,
                        BTreeMap::from([("codex".into(), vec!["test".into()])]),
                    )
                    .await
                    .unwrap();
            }
            "permission" => {
                store.conn.lock().await.execute(
                    "UPDATE shares SET owner_email='seller@example.org' WHERE share_id='queue-0'", []).unwrap();
            }
            _ => {
                store
                    .conn
                    .lock()
                    .await
                    .execute("UPDATE user_api_tokens SET revoked_at=created_at", [])
                    .unwrap();
            }
        }
        drop(running);
        assert!(call.await.status().is_client_error(), "{change}");
        assert_eq!(f.counts(), [0; 6]);
        empty(&f);
        resume();
    }
}

#[tokio::test]
async fn gateway_skips_the_first_wait_and_keeps_the_last_409_without_breaker_failures() {
    let f = fixture().await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    let first = f.occupy_share(A, OWNER).await;
    let second = f.occupy_share(B, OWNER).await;
    pause();
    let at = Clock::now();
    let call = queued(&f, B, f.request()).await;
    assert_eq!(f.state.proxy.share_requests.lock().waiting(A), 0);
    assert!(at.elapsed().is_zero());
    advance(Duration::from_secs(30)).await;
    let r = call.await;
    assert_eq!(r.status(), 409);
    let body = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    assert!(String::from_utf8_lossy(&body).contains("within 30 seconds"));
    assert_eq!(f.counts(), [0; 6]);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts.len(), 2);
    for a in attempts {
        assert_eq!(
            (a.outcome, a.status_code, a.reason),
            ("response", Some(409), Some("busy"))
        );
        assert_eq!(a.duration_ms, 0);
        assert!(
            !f.state
                .store
                .route_breakers
                .is_open(&f.route_id, &a.target_share_id)
        );
        assert!(
            !f.state
                .store
                .route_breakers
                .is_open(&f.target_scope().await, &a.target_share_id)
        );
    }
    drop((first, second));
    empty(&f);
}

async fn client(headers: HeaderMap) -> QueueFixture {
    QueueFixture::with_responses(
        [true; 6],
        [StatusCode::CONFLICT; 6],
        headers,
        "last reply",
        None,
    )
    .await
}

fn full() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(CODE, FULL.parse().unwrap());
    h
}

// Keep advancing explicitly while polling the loopback fixture. Auto-advance
// on an idle runtime could jump straight to the response header timeout.
async fn drive(mut call: impl Future<Output = Response> + Unpin) -> Response {
    for _ in 0..5000 {
        if let std::task::Poll::Ready(r) = futures_util::poll!(&mut call) {
            return r;
        }
        advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
    }
    panic!("Client did not answer");
}

#[tokio::test]
async fn queued_sends_keep_one_slot_and_sign_a_fresh_identity_each_time() {
    use crate::ingress_context::*;
    for succeed in [true, false] {
        let mut h = full();
        if succeed {
            h.insert("x-tokenswitch-upstream-sent", "0".parse().unwrap());
        }
        let f = client(h).await;
        let token = subscription_key(&f, false).await;
        let running = f.occupy_share(A, OWNER).await;
        let installation = f
            .state
            .proxy
            .route_by_share_id(A)
            .await
            .unwrap()
            .installation_id
            .unwrap();
        let secret = f
            .state
            .store
            .ingress_control_secret(&installation, Some(A))
            .await
            .unwrap()
            .unwrap();
        pause();
        let call = queued(&f, A, direct_attempt(&f, &token)).await;
        drop(running);
        let at = Clock::now();
        let call = f.at_target(0, call).await;
        assert_eq!(
            f.state
                .proxy
                .share_request_registry_snapshot()
                .await
                .active_requests,
            1
        );
        if succeed {
            f.primary_status.store(200, AtomicOrdering::SeqCst);
        }
        let r = drive(call).await;
        let expected = if succeed { 2 } else { 4 };
        assert_eq!(r.status(), if succeed { 200 } else { 409 });
        assert!(at.elapsed() >= Duration::from_millis(if succeed { 200 } else { 1400 }));
        assert_eq!(f.counts(), [expected, 0, 0, 0, 0, 0]);
        resume();
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
            "last reply"
        );
        let attempts = f.signed_attempts.lock().unwrap().clone();
        assert_eq!(attempts.len(), expected);
        let mut ids = HashSet::new();
        let mut signatures = HashSet::new();
        for headers in attempts {
            let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(headers[INGRESS_CONTEXT_HEADER].as_bytes())
                .unwrap();
            let ctx: IngressContext = serde_json::from_slice(&raw).unwrap();
            assert_eq!(
                headers.get_all("x-tokenswitch-request-id").iter().count(),
                1
            );
            assert_eq!(headers["x-tokenswitch-request-id"], ctx.request_id);
            assert!(ids.insert(ctx.request_id.clone()));
            assert_eq!(
                ctx.body_sha256,
                body_sha256_hex(br#"{"model":"fixture-model","input":"fixture"}"#)
            );
            let signature = sign(ctx, &secret).unwrap().signature;
            assert_eq!(headers[INGRESS_SIGNATURE_HEADER], signature);
            assert!(signatures.insert(signature));
        }
        let c = f.state.store.conn.lock().await;
        for id in ids {
            let n: i64 = c
                .query_row(
                    "SELECT count(*) FROM share_key_requests WHERE request_id=?1",
                    crate::db::params![id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1);
        }
        drop(c);
        empty(&f);
    }
}

#[tokio::test]
async fn no_retry_for_unqueued_or_ambiguous_or_already_forwarded_responses() {
    for case in ["no-wait", "other", "sent", "duplicate"] {
        let mut h = full();
        match case {
            "other" => {
                h.insert(
                    CODE,
                    "tokenswitch_user_concurrency_limit_exceeded"
                        .parse()
                        .unwrap(),
                );
            }
            "sent" => {
                h.insert("x-tokenswitch-upstream-sent", "1".parse().unwrap());
            }
            "duplicate" => {
                h.append(CODE, "response_in_progress".parse().unwrap());
            }
            _ => {}
        }
        let f = client(h).await;
        let running = f.occupy_share(A, OWNER).await;
        pause();
        let call = direct_attempt(&f, &f.token);
        let r = if case == "no-wait" {
            drop(running);
            drive(Box::pin(call)).await
        } else {
            let call = queued(&f, A, call).await;
            drop(running);
            drive(call).await
        };
        resume();
        assert_eq!(r.status(), 409, "{case}");
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0], "{case}");
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
            "last reply"
        );
        empty(&f);
    }
}

#[tokio::test]
async fn disconnect_during_backoff_releases_the_lease_without_resending() {
    let f = client(full()).await;
    let running = f.occupy_share(A, OWNER).await;
    pause();
    let call = queued(&f, A, direct_attempt(&f, &f.token)).await;
    drop(running);
    let mut call = f.at_target(0, call).await;
    for _ in 0..100 {
        assert!(futures_util::poll!(&mut call).is_pending());
        tokio::task::yield_now().await;
    }
    assert_eq!(
        f.state
            .proxy
            .share_request_registry_snapshot()
            .await
            .active_requests,
        1
    );
    drop(call);
    advance(Duration::from_secs(2)).await;
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    empty(&f);
}

#[tokio::test]
async fn disabled_free_and_non_text_requests_keep_their_original_refusal() {
    let f = fixture().await;
    let running = f.occupy_share(A, OWNER).await;
    let route = f.state.proxy.route_by_share_id(A).await.unwrap();
    pause();
    for (limit, free, path) in [
        (0, false, "/v1/responses"),
        (1, true, "/v1/responses"),
        (1, false, "/v1/images/generations"),
        (1, false, "/v1/responses/input_tokens"),
    ] {
        f.state
            .proxy
            .set_route_with_kind(
                A.into(),
                route.backend.clone(),
                RouteKind::Share,
                route.installation_id.clone(),
                None,
                Some(A.into()),
                None,
                free,
                limit,
                None,
            )
            .await;
        let at = Clock::now();
        let r = call_with_key(&f, A, path, Some(&f.token)).await;
        assert_eq!(r.status(), 409, "{path}");
        assert!(at.elapsed().is_zero());
        let raw = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&raw).contains("Share concurrency limit has been reached"));
    }
    assert_eq!(f.counts(), [0; 6]);
    drop(running);
    empty(&f);
}

#[tokio::test]
async fn a_long_queue_does_not_commit_200_while_waiting_or_lose_the_language() {
    let f = fixture().await;
    let running = f.occupy_share(A, OWNER).await;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("host", "queue-0.router.test")
        .header("x-api-key", &f.token)
        .header(header::ACCEPT_LANGUAGE, "zh-CN")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"model":"fixture-model","input":"hi"}"#))
        .unwrap();
    pause();
    let request = proxy_handler(
        State(f.state.clone()),
        ConnectInfo("127.0.0.1:12345".parse().unwrap()),
        req,
    );
    let mut call = queued(&f, A, share_queue::QUEUE_MS.scope(120_000, request)).await;
    advance(Duration::from_secs(91)).await;
    assert!(futures_util::poll!(&mut call).is_pending());
    advance(Duration::from_secs(29)).await;
    let r = call.await;
    assert_eq!(r.status(), 409);
    let raw = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    assert!(String::from_utf8_lossy(&raw).contains("等了 120 秒还没有空位"));
    drop(running);
    empty(&f);
}

#[tokio::test]
async fn time_in_the_queue_does_not_spend_the_stream_or_repeat_wait_budget() {
    let f = fixture().await;
    for stream in [true, false] {
        let running = f.occupy_share(A, OWNER).await;
        let peer = "127.0.0.1:12345".parse().unwrap();
        let mut req = Request::builder()
            .method("POST")
            .uri("/v1/responses")
            .header("host", "queue-0.router.test")
            .header("x-api-key", &f.token)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(format!(
                r#"{{"model":"fixture-model","input":"hi","stream":{stream}}}"#
            )))
            .unwrap();
        let context = BodyContext::attach(&mut req, peer);
        let wait = context.answer_wait.get_or_init(Default::default);
        let hold = f.primary_headers_gate.write().await;
        pause();
        let received = Clock::now();
        let call = queued(&f, A, proxy_handler_inner(f.state.clone(), peer, req)).await;
        advance(Duration::from_secs(25)).await;
        drop(running);
        let call = f.at_target(0, call).await;
        advance(Duration::from_secs(220)).await;
        let (elapsed, remaining) = wait.budgets(received, &f.state.config.proxy_stream);
        assert_eq!(elapsed, Duration::from_secs(220));
        assert!(elapsed < repeated_wait::FULL_WAIT);
        assert_eq!(remaining, stream.then_some(Duration::from_secs(110)));
        drop(call);
        drop(hold);
        empty(&f);
        resume();
    }
}

#[tokio::test]
async fn an_upstream_send_cannot_be_replayed_on_a_backup() {
    let mut headers = full();
    headers.insert("x-tokenswitch-upstream-sent", "1".parse().unwrap());
    let f = client(headers).await;
    let r = f.request().await;
    assert_eq!(r.status(), 409);
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn unlimited_admission_and_immediate_market_permits_never_create_tickets() {
    let f = fixture().await;
    let proxy = &f.state.proxy;
    let running = proxy
        .try_acquire_share_permit("market-a", A, Some("codex"), 1, Some(OWNER))
        .await
        .unwrap();
    pause();
    let at = Clock::now();
    assert!(
        proxy
            .try_acquire_share_permit("market-b", A, Some("codex"), 1, Some(OWNER))
            .await
            .is_err()
    );
    assert!(at.elapsed().is_zero());
    assert_eq!(proxy.share_requests.lock().waiting(A), 0);
    let mut request = Box::pin(direct_attempt(&f, &f.token));
    let r = drive(&mut request).await;
    assert_eq!(r.status(), 200);
    assert_eq!(proxy.share_requests.lock().waiting(A), 0);
    assert_eq!(f.counts()[0], 1);
    resume();
    axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    drop(running);
    empty(&f);
}
