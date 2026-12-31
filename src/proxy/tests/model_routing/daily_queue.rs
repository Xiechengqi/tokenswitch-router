use super::*;

const SHARE: &str = "queue-0";

async fn occupied(backup: bool) -> (QueueFixture, ShareConcurrencyPermit) {
    occupied_by(backup.then_some(StatusCode::OK), "other@example.com").await
}

async fn occupied_by(
    backup: Option<StatusCode>,
    email: &str,
) -> (QueueFixture, ShareConcurrencyPermit) {
    let mut statuses = [StatusCode::OK; 6];
    statuses[1] = backup.unwrap_or(StatusCode::OK);
    let f = QueueFixture::new(
        [true, backup.is_some(), false, false, false, false],
        statuses,
    )
    .await;
    let permit = occupy_daily(&f, email).await;
    tokio::time::pause();
    (f, permit)
}

pub(super) async fn occupy_daily(f: &QueueFixture, email: &str) -> ShareConcurrencyPermit {
    enable_outage(f).await;
    let grant = |email: &str, id: &str| {
        serde_json::json!({
            "email":email, "role":"shareto", "manager":"routerShareMarket", "entitlementId":id,
            "policy":{"tokenPeriod":"day", "dailyQuota":true, "parallelLimit":1,
                "valueQuota":{"limitUsdMicros":"30000000","tariffPolicyId":crate::share_value_pricing::TARIFF_POLICY}}
        })
    };
    let grants = serde_json::json!({
        "owner@example.com":grant("owner@example.com","ent"),
        "other@example.com":grant("other@example.com","other"),
    });
    f.state.store.conn.lock().await.execute(
        "UPDATE shares SET owner_email='seller@example.org',user_grants_json=?1,parallel_limit=1 WHERE share_id='queue-0'",
        crate::db::params![grants.to_string()]).unwrap();
    f.occupy_share(SHARE, email).await
}

async fn queued<'a>(
    f: &'a QueueFixture,
    request: impl Future<Output = Response> + 'a,
) -> std::pin::Pin<Box<dyn Future<Output = Response> + 'a>> {
    let mut call = Box::pin(request);
    for _ in 0..100 {
        assert!(
            futures_util::poll!(&mut call).is_pending(),
            "headers sent before admission"
        );
        if f.state.proxy.share_requests.lock().waiting(SHARE) == 1 {
            return call;
        }
        tokio::task::yield_now().await;
    }
    panic!("request did not join the daily queue");
}

#[tokio::test]
async fn gateway_gives_a_busy_share_two_seconds_without_opening_either_breaker() {
    for (email, reason) in [
        ("other@example.com", "busy"),
        ("owner@example.com", "own_limit"),
    ] {
        let (f, _running) = occupied_by(Some(StatusCode::OK), email).await;
        let mut call = queued(&f, f.request()).await;
        tokio::time::advance(Duration::from_millis(1999)).await;
        assert!(futures_util::poll!(&mut call).is_pending());
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::time::resume();
        assert_eq!(call.await.status(), 200);
        assert_eq!(f.counts(), vec![0, 1, 0, 0, 0, 0]);
        let attempt = &f.quota_attempts().await[0];
        assert_eq!((attempt.outcome, attempt.reason), ("busy", Some(reason)));
        assert!(!f.state.store.route_breakers.is_open(&f.route_id, SHARE));
        assert!(
            !f.state
                .store
                .route_breakers
                .is_open(&f.target_scope().await, SHARE)
        );
    }
}

#[tokio::test]
async fn a_final_502_keeps_the_daily_queue_timeout_and_retry_after() {
    let (f, _running) = occupied_by(Some(StatusCode::BAD_GATEWAY), "other@example.com").await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    let call = queued(&f, f.request()).await;
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    let r = call.await;
    assert_eq!(r.status(), 429);
    assert_eq!(r.headers()[header::RETRY_AFTER], "5");
    assert_eq!(f.counts(), [0, 1, 0, 0, 0, 0]);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts[0].outcome, "busy");
    assert_eq!(attempts[1].status_code, Some(502));
}

#[tokio::test]
async fn leaving_the_queue_neither_publishes_a_waiting_share_nor_defers_it() {
    let (f, _running) = occupied(false).await;
    let call = queued(&f, f.stream_in("ours")).await;
    tokio::time::advance(Duration::from_secs(60)).await;
    drop(call);
    tokio::time::resume();
    assert!(f.quota_attempts().await.is_empty());
    assert_eq!(f.counts(), vec![0; 6]);
    assert_eq!(f.stops(), 0);
}

#[tokio::test]
async fn cancelling_or_timing_out_never_sends_or_buys_a_request() {
    let (f, _running) = occupied(false).await;
    drop(queued(&f, direct_attempt(&f, &f.token)).await);
    assert_eq!(f.state.proxy.share_requests.lock().waiting(SHARE), 0);
    let call = queued(&f, direct_attempt(&f, &f.token)).await;
    tokio::time::advance(Duration::from_secs(30)).await;
    let response = call.await;
    assert_eq!(response.status(), 429);
    assert_eq!(response.headers()[header::RETRY_AFTER], "5");
    assert!(response.extensions().get::<overflow::Pending>().is_none());
    assert_eq!(f.counts(), vec![0; 6]);
}

#[tokio::test]
async fn a_wait_ends_on_route_rotation_or_subscription_revocation() {
    for rotate in [true, false] {
        let (f, _running) = occupied(false).await;
        let call = queued(&f, direct_attempt(&f, &f.token)).await;
        if rotate {
            f.state
                .proxy
                .set_route(
                    SHARE.into(),
                    "127.0.0.1:1".into(),
                    None,
                    Some(SHARE.into()),
                    None,
                    false,
                    1,
                    None,
                )
                .await;
        } else {
            f.state
                .store
                .conn
                .lock()
                .await
                .execute(
                    "UPDATE share_daily_subscriptions SET status='closing' WHERE id='sub'",
                    [],
                )
                .unwrap();
            crate::share_daily::concurrency::REVOKED.send_replace(());
        }
        let response = call.await;
        assert_eq!(response.status(), if rotate { 503 } else { 403 });
        assert!(response.extensions().get::<overflow::Pending>().is_none());
        assert_eq!(f.state.proxy.share_requests.lock().waiting(SHARE), 0);
        tokio::time::resume();
    }
}

#[tokio::test]
async fn adding_a_limit_while_waiting_blocks_wallet_fallback_on_both_hosts() {
    for host in ["queue-0", "api"] {
        let (f, running) = occupied(false).await;
        let token = subscription_key(&f, false).await;
        let call = queued(&f, call_with_key(&f, host, "/v1/responses", Some(&token))).await;
        f.state.store.conn.lock().await.execute_batch(
            "UPDATE user_api_tokens SET daily_limit_picos='1000000000000' WHERE name='Codex';
             INSERT INTO share_daily_usage(subscription_id,day,used_picos,watermark,final,received_ms)
             VALUES('sub',unixepoch()/86400,'30000000000000',1,0,1);").unwrap();
        drop(running);
        let response = call.await;
        assert_eq!(response.status(), 403);
        assert_eq!(
            response.headers()["x-tokenswitch-error-code"],
            "value_quota_exhausted"
        );
        if host == "api" {
            assert_eq!(f.quota_attempts().await[0].reason, Some("quota"));
        }
        assert_eq!(f.counts(), vec![0; 6]);
        tokio::time::resume();
    }
}

#[tokio::test]
async fn released_slot_rechecks_the_key_and_current_daily_quota() {
    for revoke in [false, true] {
        let (f, running) = occupied(false).await;
        let call = queued(&f, direct_attempt(&f, &f.token)).await;
        let c = f.state.store.conn.lock().await;
        if revoke {
            c.execute("UPDATE user_api_tokens SET revoked_at=created_at", [])
                .unwrap();
        } else {
            c.execute("INSERT INTO share_daily_usage(subscription_id,day,used_picos,watermark,final,received_ms)
                VALUES('sub',unixepoch()/86400,'30000000000000',1,0,1)", []).unwrap();
        }
        drop(c);
        drop(running);
        let response = call.await;
        assert_eq!(
            response.extensions().get::<overflow::Pending>().is_some(),
            !revoke
        );
        assert_eq!(f.counts(), vec![0; 6]);
        assert_eq!(
            f.state
                .proxy
                .share_request_registry_snapshot()
                .await
                .active_requests,
            0
        );
        tokio::time::resume();
    }
}

#[tokio::test]
async fn busy_gateway_summary_preserves_the_queue_retry_advice() {
    let (f, _running) = occupied(false).await;
    let call = queued(&f, f.request()).await;
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    let r = call.await;
    assert_eq!(r.status(), 429);
    let attempt = &f.quota_attempts().await[0];
    assert_eq!((attempt.outcome, attempt.reason), ("busy", Some("busy")));
    assert_eq!(r.headers()[header::RETRY_AFTER], "5");
    let code = r.headers()["x-tokenswitch-error-code"]
        .to_str()
        .unwrap()
        .to_owned();
    let v: Value =
        serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(v["error"]["code"], code);
    assert_eq!(v["error"]["details"]["retryable"], true);
    assert_eq!(
        v["details"]["url"],
        format!("{}/share-market/?view=mine", f.config.web_origin())
    );
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("queue-0 繁忙")
    );
}

#[tokio::test]
async fn shutdown_releases_daily_waiters_immediately() {
    let (f, _running) = occupied(false).await;
    let call = queued(&f, direct_attempt(&f, &f.token)).await;
    let start = tokio::time::Instant::now();
    f.state.metrics.run_health.drain.begin();
    assert_eq!(call.await.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(start.elapsed().is_zero());
    assert_eq!(f.state.proxy.share_requests.lock().waiting(SHARE), 0);
    assert_eq!(f.counts(), [0; 6]);
}
