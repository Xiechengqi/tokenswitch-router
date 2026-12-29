use super::*;

const OWNER: &str = "owner@example.com";
const ID: &str = "queue-0";

pub(super) fn rule(model: &str, backup: bool) -> UserModelRouteInput {
    UserModelRouteInput {
        strategy: Default::default(),
        app_type: "codex".into(),
        requested_model: model.into(),
        target_share_id: ID.into(),
        candidates: if backup {
            vec!["queue-1".into()]
        } else {
            vec![]
        },
    }
}

pub(crate) async fn fixture(backup: StatusCode, overflow_enabled: bool) -> QueueFixture {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static(overflow::CODE),
    );
    let mut statuses = [backup; 6];
    statuses[0] = StatusCode::FORBIDDEN;
    let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
    enable_outage(&f).await;
    if !overflow_enabled {
        f.state
            .store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE share_daily_subscriptions SET overflow_key_id=NULL",
                [],
            )
            .unwrap();
    }
    f
}

impl QueueFixture {
    pub(super) async fn exhaust_share(&self, index: usize) {
        let store = &self.state.store;
        let user = store.ensure_user_by_email(OWNER).await.unwrap();
        store
            .model_route_runtime
            .quotas
            .refused(store, &user.id, &format!("queue-{index}"), async { None })
            .await;
    }

    /// The rules page lists a Share only once its Client is activated and has
    /// reported bindings. The queue itself does not need either.
    async fn list_on_rules_page(&self) {
        self.state
            .store
            .conn
            .lock()
            .await
            .execute_batch(
                r#"UPDATE installations SET client_activated_at=created_at;
                UPDATE shares SET bindings_json='{"codex":"fixture-provider"}' WHERE bindings_json IS NULL;"#,
            )
            .unwrap();
    }

    pub(super) async fn quota_profile(&self) -> crate::models::UserModelRoutingResponse {
        self.list_on_rules_page().await;
        let profile = self
            .state
            .store
            .get_user_model_routing(&self.config, OWNER, &HashSet::new())
            .await
            .unwrap();
        assert_eq!(profile.eligible_shares.len(), 6);
        profile
    }

    /// The meter of the only subscribed Share. No other Share may have one.
    pub(super) async fn my_quota(&self) -> Option<crate::models::ModelRouteQuota> {
        let mut meters = self
            .quota_profile()
            .await
            .eligible_shares
            .into_iter()
            .filter_map(|s| Some((s.share_id, s.my_quota?)));
        let (share, meter) = meters.next()?;
        assert_eq!(share, ID);
        assert!(meters.next().is_none());
        Some(meter)
    }

    pub(super) async fn quota_attempts(&self) -> Vec<crate::models::ModelRouteAttempt> {
        self.state
            .store
            .get_user_model_routing_traffic(OWNER, None, None)
            .await
            .unwrap()
            .events
            .pop()
            .unwrap()
            .attempts
    }
}

#[tokio::test]
async fn a_lone_share_keeps_its_quota_explanation_and_both_breakers_closed() {
    let f = fixture(StatusCode::OK, false).await;
    let store = &f.state.store;
    let profile = store
        .replace_user_model_routing(&f.config, OWNER, 1, vec![rule("*", false)], &HashSet::new())
        .await
        .unwrap();
    for _ in 0..5 {
        let r = f.request().await;
        assert_eq!(r.status(), 403);
        assert_eq!(r.headers()["x-tokenswitch-error-code"], overflow::CODE);
        assert_eq!(r.headers()["x-should-retry"], "false");
        assert!(!r.headers().contains_key(header::RETRY_AFTER));
        let body: Value =
            serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 8192).await.unwrap())
                .unwrap();
        assert_eq!(body["code"], overflow::CODE);
        assert!(body["message"].as_str().unwrap().contains("00:00 UTC"));
        assert!(
            body["details"]["url"]
                .as_str()
                .unwrap()
                .ends_with("/share-market/?view=mine&daily=sub")
        );
    }
    assert_eq!(f.counts(), [5, 0, 0, 0, 0, 0]);
    assert!(!store.route_breakers.is_open(&profile.routes[0].id, ID));
    assert!(!store.route_breakers.is_open(&f.target_scope().await, ID));
    assert!(f.quota_profile().await.route_cooldowns.is_empty());
    let meter = f.my_quota().await.unwrap();
    assert!(meter.exhausted);
    assert_eq!(meter.used_picos, "0"); // Client refused before its first report.
}

#[tokio::test]
async fn quota_falls_back_across_rules_but_not_buyers_and_rechecks_the_subscription() {
    let f = fixture(StatusCode::OK, false).await;
    let store = &f.state.store;
    store
        .replace_user_model_routing(
            &f.config,
            OWNER,
            1,
            vec![rule("*", true), rule("test", true)],
            &HashSet::new(),
        )
        .await
        .unwrap();
    assert_eq!(f.request().await.status(), 200);
    let attempts = f.quota_attempts().await;
    assert_eq!(
        (attempts[0].reason, attempts[0].status_code),
        (Some("quota"), Some(403))
    );
    assert!(
        serde_json::to_value(&attempts[1])
            .unwrap()
            .get("reason")
            .is_none()
    );
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(
        call_with_key(&f, "api", "/v1/responses", Some(&f.token))
            .await
            .status(),
        200
    );
    assert_eq!(f.counts(), [1, 3, 0, 0, 0, 0]);

    let other = "other@example.com";
    let token = store
        .legacy_api_token(other)
        .await
        .unwrap()
        .api_token
        .unwrap();
    store
        .conn
        .lock()
        .await
        .execute("UPDATE shares SET free_access=1", [])
        .unwrap();
    f.list_on_rules_page().await;
    let profile = store
        .replace_user_model_routing(&f.config, other, 0, vec![rule("*", true)], &HashSet::new())
        .await
        .unwrap();
    assert_eq!(profile.eligible_shares.len(), 6);
    assert!(profile.eligible_shares.iter().all(|s| s.my_quota.is_none()));
    assert_eq!(
        call_with_key(&f, "api", "/v1/responses", Some(&token))
            .await
            .status(),
        200
    );
    assert_eq!(f.counts(), [2, 4, 0, 0, 0, 0]);

    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE share_daily_subscriptions SET current_daily_usd=35",
            [],
        )
        .unwrap();
    assert_eq!(f.request().await.status(), 200); // receives another refusal at $35
    assert_eq!(f.counts(), [3, 5, 0, 0, 0, 0]);
    store.conn.lock().await.execute_batch(
        "UPDATE share_daily_subscriptions SET status='ended';
         INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,
             provider_user_id,entitlement_id,status,current_daily_usd,period_first_day,created_ms,updated_ms)
         SELECT 'next',kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,provider_user_id,
             'new-ent','active',current_daily_usd,period_first_day,2,2 FROM share_daily_subscriptions WHERE id='sub';").unwrap();
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), [4, 5, 0, 0, 0, 0]);
}

#[tokio::test]
async fn balanced_and_sticky_picks_yield_but_the_last_share_is_still_tried() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.set_strategy(crate::models::ModelRouteStrategy::Balanced)
        .await;
    assert_eq!(f.request_in_session(Some("pinned")).await.status(), 200);
    f.exhaust_share(0).await;
    assert_eq!(f.request_in_session(Some("pinned")).await.status(), 200);
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    f.exhaust_share(1).await;
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), [1, 1, 1, 0, 0, 0]);
    for i in 2..6 {
        f.exhaust_share(i).await;
    }
    assert_eq!(f.request_in_session(Some("pinned")).await.status(), 200);
    assert_eq!(f.counts(), [1, 2, 1, 0, 0, 0]);
}

#[tokio::test]
async fn quota_continuation_waits_for_every_backup_and_also_defers_the_share() {
    let f = fixture(StatusCode::OK, true).await;
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.quota_attempts().await[0].reason, Some("quota"));
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), [1, 2, 0, 0, 0, 0]);

    // No supplier in the fixture. Only after the last 502 does the purchase
    // handler return the original quota refusal with its explanation.
    let f = fixture(StatusCode::BAD_GATEWAY, true).await;
    let response = f.request().await;
    assert_eq!(f.counts(), [1; 6]);
    assert_eq!(response.status(), 403);
    assert_eq!(
        response.headers()["x-tokenswitch-error-code"],
        overflow::CODE
    );
    assert!(response.extensions().get::<overflow::Pending>().is_none());
}

#[tokio::test]
async fn my_quota_is_today_only_and_excludes_trials_whole_and_ended_subscriptions() {
    let f = fixture(StatusCode::OK, false).await;
    let sql = |s: &'static str| async { f.state.store.conn.lock().await.execute_batch(s).unwrap() };
    let meter = f.my_quota().await.unwrap();
    assert_eq!(
        (
            meter.subscription_id.as_str(),
            meter.limit_usd,
            meter.used_picos.as_str(),
            meter.exhausted
        ),
        ("sub", 30, "0", false)
    );
    assert_eq!(meter.resets_at_ms % 86_400_000, 0);
    sql("INSERT INTO share_daily_usage(subscription_id,day,used_picos,watermark,final,received_ms)
        VALUES('sub',unixepoch()/86400-1,'25000000000000',1,1,1),('sub',unixepoch()/86400,'30000000000000',2,0,2)").await;
    let meter = f.my_quota().await.unwrap();
    assert!(meter.exhausted);
    assert_eq!(meter.used_picos, "30000000000000");
    // A reported total alone never changes execution order.
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts()[0], 1);
    for change in [
        "UPDATE share_daily_subscriptions SET whole=1",
        "UPDATE share_daily_subscriptions SET whole=0,kind='trial'",
        "UPDATE share_daily_subscriptions SET kind='paid',status='ended'",
    ] {
        sql(change).await;
        assert!(f.my_quota().await.is_none(), "{change}");
    }
}

#[tokio::test]
async fn a_token_count_does_not_prove_that_quota_is_left() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            r#"UPDATE installations SET client_activated_at=created_at;
            UPDATE shares SET enabled_claude=1,
                bindings_json='{"claude":"fixture-provider","codex":"fixture-provider"}' WHERE share_id='queue-0';
            INSERT INTO share_bindings(share_id,app_type,provider_id) VALUES('queue-0','claude','fixture-provider');"#,
        )
        .unwrap();
    let mut route = rule("*", false);
    route.app_type = "claude".into();
    let store = &f.state.store;
    store
        .replace_user_model_routing(&f.config, OWNER, 1, vec![route], &HashSet::new())
        .await
        .unwrap();
    let user = store.ensure_user_by_email(OWNER).await.unwrap();
    f.exhaust_share(0).await;
    for (path, marked) in [("/v1/messages/count_tokens", 1), ("/v1/messages", 0)] {
        assert_eq!(f.send_with_headers(path, &[]).await.status(), 200);
        let quotas = &store.model_route_runtime.quotas;
        let left = quotas
            .deferred(store, &user.id, [ID, "queue-1"].into_iter())
            .await;
        assert_eq!(left.len(), marked, "{path}");
    }
    assert_eq!(f.counts()[0], 2);
}
