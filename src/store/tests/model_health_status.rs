use super::*;
use crate::models::{
    ShareManualModelHealthObservation, ShareModelHealthStatus, ShareProviderModelPolicy,
};

const HEALTH_FINGERPRINT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[test]
fn model_health_runtime_control_rejects_cross_share_responses_and_accepts_old_server_fields() {
    let legacy: ShareRuntimeSnapshotResponse = serde_json::from_value(serde_json::json!({
        "shareId": "health-share",
        "queriedAt": 1,
        "support": {"claude": false, "codex": true, "gemini": false}
    }))
    .unwrap();
    assert!(legacy.manual_model_health.is_empty());
    assert_eq!(legacy.model_health_degraded_threshold_ms, None);
    assert!(validate_share_runtime_snapshot_target(&legacy, "health-share").is_ok());
    assert!(validate_share_runtime_snapshot_target(&legacy, "another-share").is_err());
}

fn health_result(status: &str, checked_at: i64) -> ShareModelHealthSlotResult {
    let mut result =
        model_health_slot_result(status, checked_at, "health-installation", "health-share");
    result.health_fingerprint = Some(HEALTH_FINGERPRINT.into());
    result
}

struct Fixture {
    store: AppStore,
    start: i64,
    epoch: String,
    runtimes: ShareAppRuntimes,
    support: ShareSupport,
    bindings: BTreeMap<String, String>,
}

impl Fixture {
    fn manual(&self, status: &str, checked_at: i64) -> ShareManualModelHealthObservation {
        ShareManualModelHealthObservation {
            observation_id: Uuid::new_v4().to_string(),
            app_type: "codex".into(),
            provider_id: "provider-test".into(),
            health_fingerprint: HEALTH_FINGERPRINT.into(),
            requested_model: "server-test-model@low".into(),
            actual_model: "server-test-model".into(),
            status: status.into(),
            status_code: Some(if status == "failed" { 429 } else { 200 }),
            latency_ms: if status == "degraded" { 11321 } else { 120 },
            checked_at,
        }
    }

    async fn ingest_manual(&self, evidence: ShareManualModelHealthObservation) {
        self.store
            .record_share_runtime_snapshot(ShareRuntimeSnapshotResponse {
                share_id: "health-share".into(),
                queried_at: Utc::now().timestamp(),
                token_limit: None,
                tokens_used: None,
                requests_count: None,
                share_status: None,
                support: self.support.clone(),
                app_runtimes: Box::new(self.runtimes.clone()),
                app_providers: Default::default(),
                model_health: Default::default(),
                manual_model_health: vec![evidence],
                model_health_degraded_threshold_ms: Some(6000),
            })
            .await
            .unwrap();
    }

    async fn live_at(&self, now: DateTime<Utc>) -> ShareModelHealthStatus {
        let conn = self.store.conn.lock().await;
        let canonical = model_health::current_status(
            &conn,
            "health-share",
            &self.support,
            &self.runtimes,
            &self.bindings,
            now,
        )
        .unwrap();
        model_health::live_status(
            &conn,
            "health-share",
            &self.support,
            &self.runtimes,
            &self.bindings,
            now,
            &canonical,
        )
        .unwrap()
    }

    async fn new() -> Self {
        Self::new_at(Utc::now().timestamp() / 1800 * 1800 - 18000).await
    }

    async fn new_at(start: i64) -> Self {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        insert_installation(&store, "health-installation").await;
        insert_share(
            &store,
            "health-installation",
            "health-share",
            "health-sub",
            "active",
        )
        .await;
        let input = model_probe_epoch_input("health-share", HEALTH_FINGERPRINT);
        let epoch = store
            .sync_share_model_probe_epoch("health-share", start, Some(&input))
            .await
            .unwrap()
            .unwrap();
        let mut probe = test_provider_model_probe("openai", "server-test-model");
        probe.requested_model = "server-test-model@low".into();
        probe.health_fingerprint = HEALTH_FINGERPRINT.into();
        let runtime = ShareUpstreamProvider {
            model_probe: Some(probe),
            model_policy: Some(ShareProviderModelPolicy::Single {
                upstream_model: "server-test-model".into(),
            }),
            ..Default::default()
        };
        let runtimes = ShareAppRuntimes {
            codex: Some(runtime),
            ..Default::default()
        };
        let support = ShareSupport {
            claude: true,
            codex: true,
            gemini: false,
        };
        let bindings = BTreeMap::from([
            ("claude".into(), "primary-provider".into()),
            ("codex".into(), "provider-test".into()),
        ]);
        set_share_bindings(&store, "health-share", &["claude", "codex"]).await;
        {
            let conn = store.conn.lock().await;
            conn.execute(
                "UPDATE shares SET app_type='claude', provider_id='primary-provider',
                    enabled_gemini=0, bindings_json=?2, app_runtimes_json=?1,
                    expires_at='2099-12-31T00:00:00Z' WHERE share_id='health-share'",
                params![
                    serde_json::to_string(&runtimes).unwrap(),
                    serde_json::to_string(&bindings).unwrap()
                ],
            )
            .unwrap();
            conn.execute(
                "UPDATE share_bindings SET provider_id='primary-provider'
                WHERE share_id='health-share' AND app_type='claude'",
                [],
            )
            .unwrap();
        }
        Self {
            store,
            start,
            epoch,
            runtimes,
            support,
            bindings,
        }
    }

    async fn claim(&self, offset: i64) -> String {
        let slot = self.start + offset * 1800;
        self.store
            .claim_share_model_health_slot(
                "health-share",
                slot,
                &self.epoch,
                "codex",
                "openai",
                "server-test-model@low",
                &format!("tokenswitch-router-cycle:utc-{slot}"),
                slot,
            )
            .await
            .unwrap()
            .unwrap()
    }

    async fn push(&self, offset: i64, status: &str) {
        let slot = self.start + offset * 1800;
        let claim = self.claim(offset).await;
        let mut result = health_result(status, slot + 10);
        result.source = format!("tokenswitch-router-cycle:utc-{slot}");
        if status == "failed" {
            result.status_code = Some(429);
            result.reason_code = Some("upstream_rate_limited".into());
            result.error_message =
                Some("fixture-secret: upstream account private@example.test".into());
        } else if status == "degraded" {
            result.reason_code = Some("probe_degraded".into());
        }
        self.store
            .finish_share_model_health_slot("health-share", slot, &claim, result)
            .await
            .unwrap();
    }

    async fn status(&self, offset: i64) -> ShareModelHealthStatus {
        let conn = self.store.conn.lock().await;
        model_health::current_status(
            &conn,
            "health-share",
            &self.support,
            &self.runtimes,
            &self.bindings,
            Utc.timestamp_opt(self.start + offset * 1800 + 11, 0)
                .unwrap(),
        )
        .unwrap()
    }
}

#[tokio::test]
async fn a_block_only_explains_the_current_limited_app_and_leaves_history_alone() {
    let mut f = Fixture::new().await;
    f.push(0, "failed").await;
    f.runtimes.claude = Some(ShareUpstreamProvider {
        quota_blocked: Some(true),
        ..Default::default()
    });
    assert_eq!(f.status(0).await.reason_code, "upstream_rate_limited");
    f.runtimes.codex.as_mut().unwrap().quota_blocked = Some(true);
    let status = f.status(0).await;
    assert_eq!(status.reason_code, "quota_blocked");
    assert_eq!(status.state, "degraded");
    assert_eq!(status.status_code, Some(429));
    f.runtimes.codex.as_mut().unwrap().quota_blocked = Some(false);
    assert_eq!(f.status(0).await.reason_code, "upstream_rate_limited");
    f.runtimes.codex.as_mut().unwrap().quota_blocked = Some(true);
    f.push(1, "success").await;
    assert_eq!(f.status(1).await.reason_code, "probe_recovering");
}

#[tokio::test]
async fn canonical_health_is_yellow_then_red_and_recovers_without_using_primary_app() {
    let f = Fixture::new().await;
    assert_eq!(f.status(0).await.state, "unknown");
    for offset in 0..3 {
        f.push(offset, "failed").await;
        let status = f.status(offset).await;
        assert_eq!(status.app_type.as_deref(), Some("codex"));
        assert_eq!(status.status_code, Some(429));
        assert_eq!(
            status.state,
            if offset < 2 {
                "degraded"
            } else {
                "unavailable"
            }
        );
    }
    for offset in 3..6 {
        f.push(offset, "success").await;
        let status = f.status(offset).await;
        assert_eq!(
            status.state,
            if offset < 5 { "degraded" } else { "healthy" }
        );
        if offset < 5 {
            assert_eq!(status.reason_code, "probe_recovering");
        }
    }
    f.push(6, "degraded").await;
    let status = f.status(6).await;
    assert_eq!(status.state, "degraded");
    assert_eq!(status.reason_code, "probe_degraded");
}

#[tokio::test]
async fn model_routing_health_is_protocol_scoped_authorized_read_only_and_configuration_bound() {
    let mut f = Fixture::new().await;
    let config = test_config("model-routing-health");
    let mut claude_probe = test_provider_model_probe("anthropic", "claude-test");
    claude_probe.health_fingerprint = "b".repeat(64);
    f.runtimes.claude = Some(ShareUpstreamProvider {
        account_email: Some("claude-only@example.test".into()),
        model_probe: Some(claude_probe),
        ..Default::default()
    });
    f.runtimes.codex.as_mut().unwrap().account_email = Some("codex-only@example.test".into());
    f.ingest_manual(f.manual("success", Utc::now().timestamp() - 1))
        .await;
    let observation_count = || async {
        let conn = f.store.conn.lock().await;
        conn.query_row(
            "SELECT COUNT(*) FROM share_model_live_observations",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };
    let before = observation_count().await;
    let routing = f
        .store
        .get_user_model_routing(&config, "owner@example.com", &HashSet::new())
        .await
        .unwrap();
    let share = &routing.eligible_shares[0];
    assert_eq!(share.live_model_health_status.state, "healthy");
    assert_eq!(
        share.live_model_health_status.app_type.as_deref(),
        Some("codex")
    );
    assert_eq!(
        serde_json::to_value(&share.live_model_health_status).unwrap(),
        serde_json::to_value(f.live_at(Utc::now()).await).unwrap(),
        "routing exposes the same Share-level account health as the All view"
    );
    let wire = serde_json::to_value(share).unwrap();
    assert_eq!(wire["liveModelHealthStatus"]["state"], "healthy");
    assert!(wire.get("modelHealthStatus").is_some());
    assert!(
        !share.is_online,
        "offline authorized Shares can still be configured"
    );
    let codex = share
        .app_capabilities
        .iter()
        .find(|cap| cap.app == "codex")
        .unwrap();
    let claude = share
        .app_capabilities
        .iter()
        .find(|cap| cap.app == "claude")
        .unwrap();
    assert_eq!(
        codex.account_email.as_deref(),
        Some("codex-only@example.test")
    );
    assert_eq!(
        codex.live_model_health_status.as_ref().unwrap().state,
        "healthy"
    );
    assert_eq!(
        claude.account_email.as_deref(),
        Some("claude-only@example.test")
    );
    assert!(claude.model_health_status.is_none());
    assert!(
        claude.live_model_health_status.is_none(),
        "Share background may be shared, but per-App evidence must not pretend Claude was tested"
    );
    let denied = f
        .store
        .get_user_model_routing(&config, "outsider@example.test", &HashSet::new())
        .await
        .unwrap();
    assert!(denied.eligible_shares.is_empty());
    assert_eq!(
        observation_count().await,
        before,
        "reading routing must not launch or synthesize probes"
    );

    // Incomplete metadata still exposes the current capability fingerprint.
    // Removing the execution policy must invalidate prior green evidence even
    // when the runtime still reports the same fingerprint.
    f.runtimes.codex = Some(ShareUpstreamProvider {
        model_probe: f.runtimes.codex.as_ref().unwrap().model_probe.clone(),
        ..Default::default()
    });
    {
        let conn = f.store.conn.lock().await;
        conn.execute(
            "UPDATE shares SET app_runtimes_json=?1 WHERE share_id='health-share'",
            params![serde_json::to_string(&f.runtimes).unwrap()],
        )
        .unwrap();
    }
    let partial = f
        .store
        .get_user_model_routing(&config, "owner@example.com", &HashSet::new())
        .await
        .unwrap();
    let codex = partial.eligible_shares[0]
        .app_capabilities
        .iter()
        .find(|cap| cap.app == "codex")
        .unwrap();
    assert_eq!(
        partial.eligible_shares[0].live_model_health_status.state,
        "unknown"
    );
    assert_eq!(
        codex.live_model_health_status.as_ref().unwrap().state,
        "unknown"
    );
    assert_eq!(
        codex.health_fingerprint.as_deref(),
        Some(HEALTH_FINGERPRINT)
    );

    f.runtimes
        .codex
        .as_mut()
        .unwrap()
        .model_probe
        .as_mut()
        .unwrap()
        .health_fingerprint = "c".repeat(64);
    {
        let conn = f.store.conn.lock().await;
        conn.execute(
            "UPDATE shares SET app_runtimes_json=?1 WHERE share_id='health-share'",
            params![serde_json::to_string(&f.runtimes).unwrap()],
        )
        .unwrap();
    }
    let changed = f
        .store
        .get_user_model_routing(&config, "owner@example.com", &HashSet::new())
        .await
        .unwrap();
    let codex = changed.eligible_shares[0]
        .app_capabilities
        .iter()
        .find(|cap| cap.app == "codex")
        .unwrap();
    assert_eq!(
        changed.eligible_shares[0].live_model_health_status.state,
        "unknown"
    );
    assert_eq!(
        codex.health_fingerprint.as_deref(),
        Some("c".repeat(64).as_str())
    );
    assert!(
        codex
            .live_model_health_status
            .as_ref()
            .is_none_or(|status| status.state == "unknown")
    );
    assert!(
        codex
            .model_health_status
            .as_ref()
            .is_none_or(|status| status.state == "unknown")
    );
}

#[tokio::test]
async fn canonical_health_is_unknown_when_stale_or_provider_model_fingerprint_changes() {
    let mut f = Fixture::new().await;
    f.push(0, "success").await;
    assert_eq!(f.status(0).await.state, "healthy");
    assert_eq!(f.status(3).await.reason_code, "probe_stale");
    f.runtimes
        .codex
        .as_mut()
        .unwrap()
        .model_probe
        .as_mut()
        .unwrap()
        .health_fingerprint = "new-profile".into();
    assert_eq!(f.status(0).await.reason_code, "awaiting_probe");
    f.runtimes
        .codex
        .as_mut()
        .unwrap()
        .model_probe
        .as_mut()
        .unwrap()
        .health_fingerprint = HEALTH_FINGERPRINT.into();
    let original = f.runtimes.codex.as_ref().unwrap().clone();
    f.runtimes
        .codex
        .as_mut()
        .unwrap()
        .model_probe
        .as_mut()
        .unwrap()
        .requested_model = "new-model".into();
    assert_eq!(f.status(0).await.state, "unknown");
    f.runtimes.codex = Some(original.clone());
    f.runtimes.codex.as_mut().unwrap().model_policy = Some(ShareProviderModelPolicy::Passthrough {
        request_filter: None,
    });
    assert_eq!(f.status(0).await.state, "unknown");
    f.runtimes.codex = Some(original);
    f.bindings.insert("codex".into(), "another-provider".into());
    assert_eq!(f.status(0).await.state, "unknown");
    f.support.codex = false;
    assert_eq!(f.status(0).await.reason_code, "not_monitored");
}

#[tokio::test]
async fn canonical_health_ignores_runtime_success_overwrite_and_repairs_historical_read_projection()
{
    let f = Fixture::new().await;
    for offset in 0..3 {
        f.push(offset, "failed").await;
    }
    let checked_at = f.start + 2 * 1800 + 10;
    let snapshot = ShareRuntimeSnapshotResponse {
        manual_model_health: Vec::new(),
        model_health_degraded_threshold_ms: None,
        share_id: "health-share".into(),
        queried_at: checked_at + 20,
        token_limit: None,
        tokens_used: None,
        requests_count: None,
        share_status: None,
        support: f.support.clone(),
        app_runtimes: Default::default(),
        app_providers: ShareAppProviders::default(),
        model_health: ShareModelHealthSummary {
            codex: vec![ModelHealthSummary {
                app_type: "codex".into(),
                requested_model: "server-test-model@low".into(),
                actual_model: "server-test-model".into(),
                status: "success".into(),
                last_checked_at: Some(checked_at),
                recent_results: vec!["success".into(); 3],
                status_code: Some(429),
                source: Some(format!("tokenswitch-router-cycle:utc-{}", checked_at - 10)),
                last_success_at: None,
                last_failed_at: None,
                error_message: None,
                latency_ms: 0,
                provider_id: None,
                provider_name: None,
            }],
            ..Default::default()
        },
    };
    {
        let conn = f.store.conn.lock().await;
        record_runtime_model_health_snapshot_conn(&conn, &snapshot).unwrap();
        let last: String = conn
            .query_row(
                "SELECT last_status FROM share_model_health_state WHERE share_id='health-share'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(last, "failed");
        // Simulate the already-deployed bug. The new read projection must use
        // the immutable observation without rewriting the historical evidence.
        conn.execute(
            "UPDATE share_model_health_checks SET status='success', source='tokenswitch-scheduled'
             WHERE checked_at=?1",
            params![checked_at],
        )
        .unwrap();
        let checks = list_recent_share_model_health_checks(&conn, 10).unwrap();
        assert_eq!(checks[0].status, "failed");
        assert_eq!(checks[0].status_code, Some(429));
        assert_eq!(
            checks[0].source,
            format!("tokenswitch-router-cycle:utc-{}", checked_at - 10)
        );
        let mut empty = snapshot.clone();
        empty.model_health = ShareModelHealthSummary::default();
        record_runtime_model_health_snapshot_conn(&conn, &empty).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM share_model_health_state WHERE share_id='health-share'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }
    assert_eq!(f.status(2).await.state, "unavailable");
}

#[tokio::test]
async fn canonical_health_current_epoch_does_not_reuse_earlier_same_config_failures() {
    let f = Fixture::new().await;
    f.push(0, "failed").await;
    f.store
        .sync_share_model_probe_epoch("health-share", f.start + 1800, None)
        .await
        .unwrap();
    f.store
        .sync_share_model_probe_epoch(
            "health-share",
            f.start + 3600,
            Some(&model_probe_epoch_input("health-share", HEALTH_FINGERPRINT)),
        )
        .await
        .unwrap();
    assert_eq!(f.status(2).await.reason_code, "awaiting_probe");
}

#[tokio::test]
async fn canonical_health_expires_at_the_exact_freshness_boundary() {
    let f = Fixture::new().await;
    f.push(0, "success").await;
    let checked_at = f.start + 10;
    let conn = f.store.conn.lock().await;
    for (age, expected) in [(3899, "healthy"), (3900, "unknown"), (3901, "unknown")] {
        let status = model_health::current_status(
            &conn,
            "health-share",
            &f.support,
            &f.runtimes,
            &f.bindings,
            Utc.timestamp_opt(checked_at + age, 0).unwrap(),
        )
        .unwrap();
        assert_eq!(status.state, expected);
        assert_eq!(status.stale_at, Some(checked_at + 3900));
    }
}

#[tokio::test]
async fn canonical_health_does_not_count_monitoring_gaps_or_pending_claims() {
    let f = Fixture::new().await;
    f.push(0, "failed").await;
    f.push(1, "failed").await;
    let claim = f.claim(2).await;
    let mut gap = health_result("failed", f.start + 3610);
    gap.observation_id = None;
    gap.outcome = "unobserved".into();
    gap.failure_domain = Some("control_transport".into());
    gap.reason_code = Some("control_transport_failed".into());
    gap.evidence_scope = "share_projection".into();
    f.store
        .finish_share_model_health_slot("health-share", f.start + 3600, &claim, gap)
        .await
        .unwrap();
    let pending = f.claim(3).await;
    let status = f.status(3).await;
    assert_eq!(status.state, "degraded");
    assert_eq!(status.recent_results, ["failed", "failed"]);
    let mut failure = health_result("failed", f.start + 5410);
    failure.source = format!("tokenswitch-router-cycle:utc-{}", f.start + 5400);
    f.store
        .finish_share_model_health_slot("health-share", f.start + 5400, &pending, failure)
        .await
        .unwrap();
    assert_eq!(f.status(3).await.state, "unavailable");
}

#[tokio::test]
async fn canonical_health_does_not_inherit_late_results_from_a_closed_epoch() {
    let mut f = Fixture::new().await;
    let old_claim = f.claim(0).await;
    let input = model_probe_epoch_input("health-share", "new-profile");
    f.store
        .sync_share_model_probe_epoch("health-share", f.start + 1800, Some(&input))
        .await
        .unwrap();
    f.runtimes
        .codex
        .as_mut()
        .unwrap()
        .model_probe
        .as_mut()
        .unwrap()
        .health_fingerprint = "new-profile".into();
    let mut late = health_result("failed", f.start + 1810);
    late.source = format!("tokenswitch-router-cycle:utc-{}", f.start);
    f.store
        .finish_share_model_health_slot("health-share", f.start, &old_claim, late)
        .await
        .unwrap();
    assert_eq!(f.status(1).await.reason_code, "awaiting_probe");
    assert!(f.status(1).await.recent_results.is_empty());
}

#[tokio::test]
async fn canonical_history_and_snapshot_guard_respect_permitted_pre_slot_clock_skew() {
    let f = Fixture::new().await;
    let claim = f.claim(0).await;
    let mut result = health_result("failed", f.start - 120);
    result.source = format!("tokenswitch-router-cycle:utc-{}", f.start);
    f.store
        .finish_share_model_health_slot("health-share", f.start, &claim, result)
        .await
        .unwrap();
    let conn = f.store.conn.lock().await;
    let check = list_recent_share_model_health_checks(&conn, 10)
        .unwrap()
        .remove(0);
    assert!(model_health::has_canonical_check(&conn, &check).unwrap());
    conn.execute("UPDATE share_model_health_checks SET status='success'", [])
        .unwrap();
    let restored = list_recent_share_model_health_checks(&conn, 10).unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].status, "failed");
}

#[tokio::test]
async fn dashboard_market_and_share_url_expose_the_same_health_without_public_error_bodies() {
    let start = (Utc::now().timestamp() - 11) / 1800 * 1800 - 3600;
    let f = Fixture::new_at(start).await;
    let config = test_config("model-health-projections");
    insert_public_listing(
        &f.store,
        "health-listing",
        "health-share",
        "health-installation",
        "active",
    )
    .await;
    {
        let conn = f.store.conn.lock().await;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO share_market_seats (id, listing_id, position, status, token_period_json, created_at, updated_at)
             VALUES ('health-seat', 'health-listing', 0, 'available', ?1, ?2, ?2)",
            params![serde_json::to_string(&ShareTokenPeriod::Day).unwrap(), now],
        ).unwrap();
    }
    let proxy = ProxyRegistry::default();
    proxy
        .set_route(
            "health-sub".into(),
            "http://127.0.0.1:1".into(),
            None,
            Some("health-share".into()),
            Some("Share".into()),
            false,
            -1,
            None,
        )
        .await;
    f.push(0, "failed").await;
    for offset in 1..3 {
        f.push(offset, "failed").await;
        f.ingest_manual(f.manual("success", Utc::now().timestamp() - 1))
            .await;
        let dashboard = f
            .store
            .dashboard_snapshot(
                &config,
                &ServerGeo {
                    lat: None,
                    lon: None,
                },
                &proxy,
                Some("owner@example.com"),
            )
            .await
            .unwrap();
        let share = &dashboard.shares[0];
        let routing = f
            .store
            .get_user_model_routing(
                &config,
                "owner@example.com",
                &HashSet::from(["health-sub".into()]),
            )
            .await
            .unwrap();
        let capability = routing.eligible_shares[0]
            .app_capabilities
            .iter()
            .find(|capability| capability.app == "codex")
            .unwrap();
        assert_eq!(
            capability.model_health_status.as_ref(),
            Some(&share.model_health_status)
        );
        assert_eq!(
            capability.live_model_health_status.as_ref(),
            Some(&share.live_model_health_status)
        );
        assert_eq!(
            capability.health_fingerprint.as_deref(),
            Some(HEALTH_FINGERPRINT)
        );
        assert_eq!(share.live_model_health_status.state, "degraded");
        assert_eq!(
            share.live_model_health_status.reason_code,
            "probe_recovering"
        );
        assert_eq!(
            share.live_model_health_status.source.as_deref(),
            Some("server_manual")
        );
        let catalog = f
            .store
            .share_market_catalog(None, &["health-sub".into()])
            .await
            .unwrap();
        assert_eq!(catalog.listings.len(), 1);
        assert_eq!(
            catalog.listings[0].model_health_status,
            share.model_health_status
        );
        let direct = f
            .store
            .share_view_for_share_url(
                "health-share",
                &HashSet::from(["health-sub".into()]),
                &HashMap::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(direct.model_health_status, share.model_health_status);
        assert_eq!(
            direct.live_model_health_status,
            share.live_model_health_status
        );
        assert_eq!(
            catalog.listings[0].live_model_health_status,
            share.live_model_health_status
        );
        let expected_reason = if offset < 2 {
            "provider_degraded"
        } else {
            "provider_unavailable"
        };
        let reason = share.operational_summary.primary_reason.as_ref().unwrap();
        assert_eq!(reason.code, expected_reason);
        assert_eq!(reason.entity_id.as_deref(), Some("provider-test"));
        assert_eq!(share.service_readiness.ready, offset < 2);
        let public = serde_json::to_string(&catalog.listings[0].model_health_status).unwrap();
        assert!(!public.contains("fixture-secret"));
        assert!(!public.contains("private@example.test"));
    }
}

#[tokio::test]
async fn live_health_accepts_server_manual_success_before_first_cycle_without_inventing_history() {
    let f = Fixture::new().await;
    let now = Utc::now();
    f.ingest_manual(f.manual("success", now.timestamp() - 1))
        .await;
    let status = f.live_at(now).await;
    assert_eq!(status.state, "healthy");
    assert_eq!(status.source.as_deref(), Some("server_manual"));
    assert_eq!(status.reason_code, "manual_probe_verified");
    let conn = f.store.conn.lock().await;
    for table in ["share_model_health_slots", "share_model_probe_observations"] {
        let count: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
    }
    assert_eq!(
        model_health::current_status(
            &conn,
            "health-share",
            &f.support,
            &f.runtimes,
            &f.bindings,
            now
        )
        .unwrap()
        .state,
        "unknown"
    );
}

#[tokio::test]
async fn live_health_acknowledges_manual_success_during_next_slot_configuration_transition() {
    let now = Utc::now();
    let mut f = Fixture::new_at(now.timestamp().div_euclid(1800) * 1800).await;
    f.push(0, "failed").await;
    let mut changed = f.runtimes.clone();
    changed
        .codex
        .as_mut()
        .unwrap()
        .model_probe
        .as_mut()
        .unwrap()
        .health_fingerprint = "b".repeat(64);
    f.runtimes = changed;
    let mut evidence = f.manual("success", now.timestamp());
    evidence.health_fingerprint = "b".repeat(64);
    f.ingest_manual(evidence).await;
    let live = f.live_at(now).await;
    assert_eq!(live.state, "healthy");
    let conn = f.store.conn.lock().await;
    let starts: i64 = conn
        .query_row(
            "SELECT starts_at_slot FROM share_model_probe_epochs WHERE ends_at_slot IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(starts, f.start + 1800);
    let canonical = model_health::current_status(
        &conn,
        "health-share",
        &f.support,
        &f.runtimes,
        &f.bindings,
        now,
    )
    .unwrap();
    assert_eq!(canonical.reason_code, "awaiting_probe");
    let old: String = conn
        .query_row("SELECT status FROM share_model_health_slots", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(old, "failed");
}

#[tokio::test]
async fn live_health_preserves_cycle_failure_window_and_repeated_clicks_cannot_clear_recovery() {
    let now = Utc::now();
    let f = Fixture::new_at(now.timestamp().div_euclid(1800) * 1800 - 5400).await;
    for offset in 0..3 {
        f.push(offset, "failed").await;
    }
    // Ensure the latest cycle timestamp is before the current manual result.
    let now = Utc.timestamp_opt(f.start + 3612, 0).unwrap();
    for _ in 0..4 {
        f.ingest_manual(f.manual("success", now.timestamp())).await;
    }
    let live = f.live_at(now).await;
    assert_eq!(live.state, "degraded");
    assert_eq!(live.reason_code, "probe_recovering");
    assert_eq!(f.status(2).await.state, "unavailable");
    assert_eq!(live.recent_results, ["failed", "failed", "failed"]);
}

#[tokio::test]
async fn live_health_preserves_manual_failures_across_repeated_successful_tests() {
    let f = Fixture::new().await;
    let now = Utc::now();
    f.ingest_manual(f.manual("failed", now.timestamp() - 2))
        .await;
    assert_eq!(f.live_at(now).await.state, "degraded");
    for _ in 0..3 {
        f.ingest_manual(f.manual("success", now.timestamp() - 1))
            .await;
    }
    let live = f.live_at(now).await;
    assert_eq!(live.state, "degraded");
    assert_eq!(live.reason_code, "probe_recovering");
}

#[tokio::test]
async fn live_health_newer_cycle_success_supersedes_manual_failures_and_clears_their_guard() {
    let now = Utc::now();
    let f = Fixture::new_at(now.timestamp().div_euclid(1800) * 1800 - 3600).await;
    let failure_at = f.start + 1805;
    f.ingest_manual(f.manual("failed", failure_at)).await;
    assert_eq!(f.live_at(now).await.state, "degraded");
    f.push(1, "success").await;
    let live = f.live_at(now).await;
    assert_eq!(live.state, "healthy");
    assert_eq!(live.source.as_deref(), Some("periodic"));
    assert_eq!(live.checked_at, Some(f.start + 1810));
    f.ingest_manual(f.manual("success", now.timestamp() - 1))
        .await;
    let live = f.live_at(now).await;
    assert_eq!(live.state, "healthy");
    assert_eq!(live.source.as_deref(), Some("server_manual"));
}

#[tokio::test]
async fn live_health_expired_cycle_failure_does_not_poison_a_new_manual_success() {
    let now = Utc::now();
    let f = Fixture::new_at(now.timestamp().div_euclid(1800) * 1800 - 5400).await;
    f.push(0, "failed").await;
    assert_eq!(f.live_at(now).await.reason_code, "probe_stale");
    f.ingest_manual(f.manual("success", now.timestamp() - 1))
        .await;
    let live = f.live_at(now).await;
    assert_eq!(live.state, "healthy");
    assert_eq!(live.reason_code, "manual_probe_verified");
    assert_eq!(live.recent_results, ["failed"]);
}

#[tokio::test]
async fn live_health_rejects_mismatched_expired_future_and_invalid_server_evidence() {
    let now = Utc::now();
    let mut f = Fixture::new().await;
    for variant in 0..9 {
        let mut evidence = f.manual("success", now.timestamp() - 1);
        match variant {
            0 => evidence.app_type = "claude".into(),
            1 => evidence.provider_id = "other".into(),
            2 => evidence.health_fingerprint = "other".into(),
            3 => evidence.requested_model = "other".into(),
            4 => evidence.actual_model = "other".into(),
            5 => evidence.checked_at = now.timestamp() - 3900,
            6 => evidence.checked_at = now.timestamp() + 3600,
            7 => evidence.status_code = Some(429),
            _ => evidence.observation_id.clear(),
        }
        f.ingest_manual(evidence).await;
    }
    assert_eq!(f.live_at(now).await.state, "unknown");
    let evidence = f.manual("degraded", now.timestamp() - 1);
    f.ingest_manual(evidence.clone()).await;
    let live = f.live_at(now).await;
    assert_eq!(live.state, "degraded");
    assert_eq!(live.reason_code, "probe_slow");
    assert_eq!(live.status_code, Some(200));
    assert_eq!(
        f.live_at(Utc.timestamp_opt(evidence.checked_at + 3900, 0).unwrap())
            .await
            .state,
        "unknown"
    );
    f.runtimes.codex.as_mut().unwrap().model_policy = Some(ShareProviderModelPolicy::Passthrough {
        request_filter: None,
    });
    assert_eq!(f.live_at(now).await.state, "unknown");
}

#[tokio::test]
async fn live_health_deduplicates_replays_and_late_results_never_replace_newer_evidence() {
    let f = Fixture::new().await;
    let now = Utc::now();
    let evidence = f.manual("success", now.timestamp() - 1);
    f.ingest_manual(evidence.clone()).await;
    let mut drifted = evidence.clone();
    drifted.status = "failed".into();
    drifted.status_code = Some(429);
    f.ingest_manual(drifted).await;
    f.ingest_manual(f.manual("failed", now.timestamp() - 5))
        .await;
    let live = f.live_at(now).await;
    assert_eq!(live.checked_at, Some(evidence.checked_at));
    assert_eq!(live.status_code, Some(200));
    assert_eq!(live.reason_code, "probe_recovering");
    let conn = f.store.conn.lock().await;
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM share_model_live_observations",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 2);
}

#[tokio::test]
async fn live_health_connection_tests_honor_dynamic_threshold_and_configuration_races() {
    let f = Fixture::new().await;
    f.ingest_manual(f.manual("success", Utc::now().timestamp() - 1))
        .await;
    let probe = f
        .runtimes
        .codex
        .as_ref()
        .unwrap()
        .model_probe
        .as_ref()
        .unwrap();
    assert!(
        f.store
            .prepare_connection_test_health("health-share", "claude", probe)
            .await
            .unwrap()
            .is_none()
    );
    let context = f
        .store
        .prepare_connection_test_health("health-share", "codex", probe)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(context.degraded_threshold_ms, Some(6000));
    assert!(
        f.store
            .finish_connection_test_health(&context, "degraded", 200, 11321)
            .await
            .unwrap()
    );
    let live = f.live_at(Utc::now()).await;
    assert_eq!(live.source.as_deref(), Some("router_connection_test"));
    assert_eq!(live.reason_code, "probe_slow");
    f.store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET model_health_degraded_threshold_ms=15000",
            [],
        )
        .unwrap();
    assert!(
        !f.store
            .finish_connection_test_health(&context, "success", 200, 100)
            .await
            .unwrap()
    );
    let context = f
        .store
        .prepare_connection_test_health("health-share", "codex", probe)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(context.degraded_threshold_ms, Some(15000));
    f.store
        .conn
        .lock()
        .await
        .execute("UPDATE shares SET config_revision=config_revision+1", [])
        .unwrap();
    assert!(
        !f.store
            .finish_connection_test_health(&context, "success", 200, 100)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn live_health_reopened_epochs_cannot_reuse_cached_manual_results() {
    let f = Fixture::new().await;
    let evidence = f.manual("success", Utc::now().timestamp() - 1);
    f.ingest_manual(evidence.clone()).await;
    let slot = Utc::now().timestamp().div_euclid(1800) * 1800;
    f.store
        .sync_share_model_probe_epoch("health-share", slot, None)
        .await
        .unwrap();
    f.ingest_manual(evidence).await;
    assert_eq!(f.live_at(Utc::now()).await.state, "unknown");
}

#[tokio::test]
async fn live_health_replacing_empty_epochs_preserves_replay_guards_without_restoring_old_color() {
    let mut f = Fixture::new_at(Utc::now().timestamp().div_euclid(1800) * 1800).await;
    let old = f.manual("success", Utc::now().timestamp() - 5);
    f.ingest_manual(old.clone()).await;
    f.runtimes
        .codex
        .as_mut()
        .unwrap()
        .model_probe
        .as_mut()
        .unwrap()
        .health_fingerprint = "b".repeat(64);
    let mut changed = f.manual("success", Utc::now().timestamp() - 4);
    changed.health_fingerprint = "b".repeat(64);
    f.ingest_manual(changed).await;
    f.runtimes
        .codex
        .as_mut()
        .unwrap()
        .model_probe
        .as_mut()
        .unwrap()
        .health_fingerprint = HEALTH_FINGERPRINT.into();
    f.ingest_manual(old.clone()).await;
    let mut undelivered = old;
    undelivered.observation_id = "earlier-undelivered-check".into();
    f.ingest_manual(undelivered).await;
    assert_eq!(f.live_at(Utc::now()).await.state, "unknown");
    {
        let conn = f.store.conn.lock().await;
        let retained: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM share_model_live_observations WHERE probe_epoch_id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(retained, 2);
        let epochs: i64 = conn
            .query_row("SELECT COUNT(*) FROM share_model_probe_epochs", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(epochs, 1);
    }
    f.ingest_manual(f.manual("success", Utc::now().timestamp()))
        .await;
    assert_eq!(f.live_at(Utc::now()).await.state, "healthy");
}

// ---- Request health evidence (`store::request_health`) ----

fn request_evidence(at: i64, id: &str) -> request_health::RequestHealthEvidence {
    request_health::RequestHealthEvidence {
        share_id: "health-share".into(),
        at,
        request_id: id.into(),
        app_type: Some("claude".into()),
        model: Some("claude-sonnet".into()),
        source: request_health::RequestHealthSource::RouterProxy,
    }
}

impl Fixture {
    async fn record_request(&self, at: i64, id: &str, now: i64) -> request_health::RecordOutcome {
        let conn = self.store.conn.lock().await;
        request_health::record_request_health_tx(&conn, &request_evidence(at, id), now, true)
            .unwrap()
    }

    async fn status_at(&self, now: i64) -> ShareModelHealthStatus {
        let conn = self.store.conn.lock().await;
        model_health::current_status(
            &conn,
            "health-share",
            &self.support,
            &self.runtimes,
            &self.bindings,
            Utc.timestamp_opt(now, 0).unwrap(),
        )
        .unwrap()
    }

    async fn slot_row(
        &self,
        offset: i64,
    ) -> (String, Option<String>, Option<String>, Option<String>) {
        let slot = self.start + offset * 1800;
        let conn = self.store.conn.lock().await;
        conn.query_row(
            "SELECT s.outcome, s.reason_code, o.evidence_kind, s.superseded_observation_id
             FROM share_model_health_slots s
             LEFT JOIN share_model_probe_observations o ON o.observation_id = s.observation_id
             WHERE s.share_id='health-share' AND s.slot_start=?1",
            params![slot],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap()
    }
}

#[tokio::test]
async fn first_request_success_closes_the_slot_and_cold_epoch_warms_after_three() {
    let f = Fixture::new().await;
    let slot = f.start;
    let outcome = f.record_request(slot + 60, "r1", slot + 61).await;
    assert!(outcome.slot_written);
    assert_eq!(outcome.settled_slot, Some(slot));
    let (slot_outcome, reason, kind, superseded) = f.slot_row(0).await;
    assert_eq!(slot_outcome, "success");
    assert_eq!(reason.as_deref(), Some("request_verified"));
    assert_eq!(kind.as_deref(), Some("request"));
    assert_eq!(superseded, None);
    // The scheduled probe cannot claim a closed slot.
    let claim = f
        .store
        .claim_share_model_health_slot(
            "health-share",
            slot,
            &f.epoch,
            "codex",
            "openai",
            "server-test-model@low",
            &format!("tokenswitch-router-cycle:utc-{slot}"),
            slot + 1200,
        )
        .await
        .unwrap();
    assert!(claim.is_none());

    // Cold epoch: one success is yellow, three are green.
    let one = f.status_at(slot + 70).await;
    assert_eq!(one.state, "degraded");
    assert_eq!(one.reason_code, "request_warming");
    assert_eq!(one.source.as_deref(), Some("request"));
    // The probe App/model stay, so the card's fingerprint check still matches.
    assert_eq!(one.app_type.as_deref(), Some("codex"));
    assert_eq!(one.model.as_deref(), Some("server-test-model"));
    // Duplicate request ids do not count twice.
    f.record_request(slot + 80, "r1", slot + 81).await;
    assert_eq!(f.status_at(slot + 90).await.recent_results.len(), 1);
    f.record_request(slot + 100, "r2", slot + 101).await;
    assert_eq!(f.status_at(slot + 110).await.state, "degraded");
    f.record_request(slot + 120, "r3", slot + 121).await;
    let three = f.status_at(slot + 130).await;
    assert_eq!(three.state, "healthy");
    assert_eq!(three.reason_code, "request_verified");
    // Warmed: the slot rules take over, the request slot counts as success.
    let conn = f.store.conn.lock().await;
    assert!(request_health::epoch_is_warm(&conn, "health-share", &f.epoch).unwrap());
}

#[tokio::test]
async fn cold_request_evidence_expires_after_sixty_five_minutes() {
    let f = Fixture::new().await;
    let slot = f.start;
    f.record_request(slot + 60, "r1", slot + 61).await;
    let expired = f.status_at(slot + 60 + 65 * 60).await;
    assert_ne!(expired.source.as_deref(), Some("request"));
}

#[tokio::test]
async fn request_success_overrides_a_failed_probe_and_keeps_the_failure_as_history() {
    let f = Fixture::new().await;
    f.push(0, "failed").await;
    let failed_observation = {
        let conn = f.store.conn.lock().await;
        conn.query_row(
            "SELECT observation_id FROM share_model_health_slots
             WHERE share_id='health-share' AND slot_start=?1",
            params![f.start],
            |row| row.get::<_, String>(0),
        )
        .unwrap()
    };
    assert_eq!(f.status(0).await.state, "degraded");
    let outcome = f.record_request(f.start + 600, "r1", f.start + 601).await;
    assert!(outcome.slot_written);
    let (slot_outcome, _, kind, superseded) = f.slot_row(0).await;
    assert_eq!(slot_outcome, "success");
    assert_eq!(kind.as_deref(), Some("request"));
    assert_eq!(superseded.as_deref(), Some(failed_observation.as_str()));
    // The probe ran, so the epoch is warm and normal slot rules apply.
    let status = f.status_at(f.start + 610).await;
    assert_eq!(status.state, "healthy");
    assert_eq!(status.reason_code, "request_verified");
    // Retention keeps the superseded probe observation.
    f.store
        .prune_share_model_health_slots(f.start)
        .await
        .unwrap();
    let conn = f.store.conn.lock().await;
    let kept: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM share_model_probe_observations WHERE observation_id=?1)",
            params![failed_observation],
            |row| row.get(0),
        )
        .unwrap();
    assert!(kept);
}

#[tokio::test]
async fn only_the_newest_finished_check_tells_whether_an_epoch_met_a_limit() {
    let f = Fixture::new().await;
    let limited = |epoch: String| {
        let store = f.store.clone();
        async move {
            store
                .share_model_probe_was_limited("health-share", &epoch)
                .await
                .unwrap()
        }
    };
    assert!(!limited(f.epoch.clone()).await);
    f.push(0, "failed").await;
    assert!(limited(f.epoch.clone()).await);
    assert!(!limited("another-epoch".into()).await);
    // A check that is still running does not hide the last answer.
    let claim = f.claim(1).await;
    assert!(limited(f.epoch.clone()).await);
    let slot = f.start + 1800;
    let mut timeout = health_result("failed", slot + 10);
    timeout.source = format!("tokenswitch-router-cycle:utc-{slot}");
    timeout.status_code = None;
    f.store
        .finish_share_model_health_slot("health-share", slot, &claim, timeout)
        .await
        .unwrap();
    assert!(!limited(f.epoch.clone()).await);
    f.push(2, "success").await;
    assert!(!limited(f.epoch.clone()).await);
}

#[tokio::test]
async fn a_late_probe_result_is_kept_as_history_without_reopening_the_slot() {
    let f = Fixture::new().await;
    f.push(0, "success").await;
    let claim = f.claim(1).await;
    let slot = f.start + 1800;
    f.record_request(slot + 30, "r1", slot + 31).await;
    let mut late = health_result("failed", slot + 40);
    late.source = format!("tokenswitch-router-cycle:utc-{slot}");
    let applied = f
        .store
        .finish_share_model_health_slot("health-share", slot, &claim, late)
        .await
        .unwrap();
    assert!(!applied);
    let (slot_outcome, _, kind, displaced) = f.slot_row(1).await;
    assert_eq!(slot_outcome, "success");
    assert_eq!(kind.as_deref(), Some("request"));
    // The probe that was in flight is kept and marks the epoch as probed.
    assert_eq!(displaced, Some(format!("{:064x}", slot + 40)));
    {
        let conn = f.store.conn.lock().await;
        let kept: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM share_model_probe_observations
                 WHERE observation_id=?1 AND evidence_kind='probe')",
                params![format!("{:064x}", slot + 40)],
                |row| row.get(0),
            )
            .unwrap();
        assert!(kept);
    }
    // A second success in the settled slot changes nothing.
    let again = f.record_request(slot + 50, "r2", slot + 51).await;
    assert!(!again.slot_written);
    assert_eq!(again.settled_slot, Some(slot));
}

#[tokio::test]
async fn request_evidence_only_settles_current_or_recent_slots() {
    let f = Fixture::new().await;
    let slot = f.start;
    // Previous slot, still inside the late-log grace.
    let late = f.record_request(slot + 1700, "r1", slot + 1800 + 600).await;
    assert!(late.slot_written);
    // Fresh (under 65 minutes) but past the 15-minute late-log grace of its
    // slot: counted for the display only, slot untouched.
    let too_late = f.record_request(slot + 1800 + 100, "r2", slot + 5000).await;
    assert!(!too_late.slot_written);
    assert_eq!(too_late.settled_slot, None);
    let conn = f.store.conn.lock().await;
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM share_model_health_slots
             WHERE share_id='health-share' AND slot_start=?1",
            params![slot + 1800],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn disabled_slot_evidence_still_feeds_the_cold_display() {
    let f = Fixture::new().await;
    let slot = f.start;
    {
        let conn = f.store.conn.lock().await;
        let outcome = request_health::record_request_health_tx(
            &conn,
            &request_evidence(slot + 60, "r1"),
            slot + 61,
            false,
        )
        .unwrap();
        assert!(!outcome.slot_written);
        let slots: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM share_model_health_slots WHERE share_id='health-share'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(slots, 0);
    }
    assert_eq!(f.status_at(slot + 70).await.reason_code, "request_warming");
    // Reaching three warms the epoch, but with no slot rows the card stays
    // green from the requests instead of falling back to gray.
    for (at, id) in [(slot + 80, "r2"), (slot + 90, "r3")] {
        let conn = f.store.conn.lock().await;
        request_health::record_request_health_tx(&conn, &request_evidence(at, id), at + 1, false)
            .unwrap();
    }
    let green = f.status_at(slot + 100).await;
    assert_eq!(green.state, "healthy");
    assert_eq!(green.reason_code, "request_verified");
}

#[tokio::test]
async fn share_without_a_probe_uses_request_evidence_for_its_card() {
    let f = Fixture::new().await;
    insert_share(
        &f.store,
        "health-installation",
        "plain-share",
        "plain-sub",
        "active",
    )
    .await;
    let now = Utc::now().timestamp();
    for (offset, id) in [(30, "a"), (20, "b"), (10, "c")] {
        let mut evidence = request_evidence(now - offset, id);
        evidence.share_id = "plain-share".into();
        let conn = f.store.conn.lock().await;
        let outcome =
            request_health::record_request_health_tx(&conn, &evidence, now, true).unwrap();
        // No probe epoch: nothing to close.
        assert!(!outcome.slot_written);
    }
    let conn = f.store.conn.lock().await;
    let status = model_health::current_status(
        &conn,
        "plain-share",
        &ShareSupport::default(),
        &ShareAppRuntimes::default(),
        &BTreeMap::new(),
        Utc.timestamp_opt(now, 0).unwrap(),
    )
    .unwrap();
    assert_eq!(status.state, "healthy");
    assert_eq!(status.reason_code, "request_verified");
    assert_eq!(status.recent_results.len(), 3);
}

#[tokio::test]
async fn inactive_share_records_no_request_evidence() {
    let f = Fixture::new().await;
    {
        let conn = f.store.conn.lock().await;
        conn.execute(
            "UPDATE shares SET share_status='paused' WHERE share_id='health-share'",
            [],
        )
        .unwrap();
    }
    let outcome = f.record_request(f.start + 60, "r1", f.start + 61).await;
    assert_eq!(outcome, request_health::RecordOutcome::default());
}

#[test]
fn server_logs_count_only_completed_successes() {
    let base = test_share_request_log_entry("req", "health-share", 1_000);
    assert!(request_health::server_log_evidence(&base).is_some());
    let mut health_check = base.clone();
    health_check.is_health_check = true;
    assert!(request_health::server_log_evidence(&health_check).is_some());
    let mut failed = base.clone();
    failed.status_code = 429;
    assert!(request_health::server_log_evidence(&failed).is_none());
    let mut pending = base.clone();
    pending.usage_state = "pending".into();
    assert!(request_health::server_log_evidence(&pending).is_none());
    let mut open_stream = base.clone();
    open_stream.is_streaming = true;
    assert!(request_health::server_log_evidence(&open_stream).is_none());
    let mut completed_stream = open_stream.clone();
    completed_stream.stream_status = Some("completed".into());
    assert!(request_health::server_log_evidence(&completed_stream).is_some());
    let mut cancelled = completed_stream.clone();
    cancelled.stream_status = Some("client_cancelled".into());
    assert!(request_health::server_log_evidence(&cancelled).is_none());
    let mut terminal_failed = base.clone();
    terminal_failed.service_terminal = Some(crate::models::ShareServiceTerminal {
        outcome: "upstream_error".into(),
        failure_kind: None,
        completed_at_ms: 1_001_000,
    });
    assert!(request_health::server_log_evidence(&terminal_failed).is_none());
    let mut terminal_ok = base;
    terminal_ok.service_terminal = Some(crate::models::ShareServiceTerminal {
        outcome: "success".into(),
        failure_kind: None,
        completed_at_ms: 1_005_000,
    });
    assert_eq!(
        request_health::server_log_evidence(&terminal_ok)
            .unwrap()
            .at,
        1_005
    );
}

#[tokio::test]
async fn retention_checks_displaced_probes_once_and_keeps_only_referenced_observations() {
    let f = Fixture::new().await;
    {
        let conn = f.store.conn.lock().await;
        // Exercise a history the size of the incident, plus one displaced
        // observation and an orphan. A timing threshold would be host-dependent.
        conn.execute_batch(
            "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<4202)
             INSERT INTO share_model_probe_observations (
                observation_id, installation_id, cycle_id, slot_start, capacity_pool_id,
                app_type, api_type, provider_id, health_fingerprint, requested_model,
                actual_model, status, outcome, latency_ms, checked_at, created_at
             )
             SELECT 'o-'||n,'health-installation','c-'||n,n*1800,'pool','codex','openai',
                    'provider','fingerprint','model','model','success','success',1,n*1800,n*1800
             FROM ids;
             INSERT INTO share_model_health_slots (
                share_id, slot_start, claim_token, claimed_at, app_type, api_type,
                requested_model, source, updated_at, observation_id, superseded_observation_id
             )
             SELECT 'health-share',slot_start,'claim',slot_start,app_type,api_type,
                    requested_model,'test',slot_start,observation_id,
                    CASE WHEN slot_start=3600 THEN 'o-4201' END
             FROM share_model_probe_observations WHERE slot_start<=4200*1800;",
        )
        .unwrap();
        let plan = conn
            .prepare(&format!(
                "EXPLAIN QUERY PLAN {PRUNE_MODEL_OBSERVATIONS_SQL}"
            ))
            .unwrap()
            .query_map(params![3600], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .join("\n");
        assert!(!plan.contains("SCAN slots"), "{plan}");
        assert!(
            plan.contains("idx_share_model_health_slots_observation"),
            "{plan}"
        );
        // The displaced ID list is independent of the outer observation.
        // Only the indexed primary lookup may run once per observation.
        assert!(plan.contains("LIST SUBQUERY"), "{plan}");
        assert_eq!(plan.matches("CORRELATED").count(), 1, "{plan}");
    }
    assert_eq!(
        f.store.prune_share_model_health_slots(3600).await.unwrap(),
        1
    );
    assert_eq!(
        f.store.prune_share_model_health_slots(3600).await.unwrap(),
        0
    );
    let conn = f.store.conn.lock().await;
    let remaining = conn
        .query_row(
            "SELECT count(*),sum(observation_id IN ('o-1','o-4202')),sum(observation_id='o-4201')
         FROM share_model_probe_observations",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(remaining, (4200, 0, 1));
}

#[tokio::test]
async fn route_verdict_is_independent_of_the_successful_model_check_and_matches_direct_view() {
    let start = (Utc::now().timestamp() - 11).div_euclid(1800) * 1800;
    let f = Fixture::new_at(start).await;
    f.push(0, "success").await;
    let proxy = ProxyRegistry::default();
    proxy
        .set_route(
            "health-sub".into(),
            "127.0.0.1:1".into(),
            None,
            Some("health-share".into()),
            None,
            false,
            -1,
            None,
        )
        .await;
    let cfg = test_config("route-health-projections");
    use RouteHealthStatus::*;
    for (status, reason, ready, count) in [
        (Healthy, "probe_succeeded", true, 0),
        (Unknown, "probe_router_busy", true, 0),
        (Unknown, "probe_public_timeout", true, 1),
        (Unhealthy, "probe_public_timeout", false, 2),
        (Unhealthy, "probe_client_unreachable", false, 3),
        (Unknown, "probe_busy", false, 0),
        (Unknown, "probe_router_busy", false, 0),
        (Healthy, "probe_succeeded", true, 0),
    ] {
        f.store
            .record_share_route_health("health-share", status, reason, "epoch")
            .await
            .unwrap();
        let dashboard = f
            .store
            .dashboard_snapshot(
                &cfg,
                &ServerGeo {
                    lat: None,
                    lon: None,
                },
                &proxy,
                Some("owner@example.com"),
            )
            .await
            .unwrap();
        let direct = f
            .store
            .share_view_for_share_url(
                "health-share",
                &HashSet::from(["health-sub".into()]),
                &HashMap::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            dashboard.shares[0].recent_model_health_checks[0].status_code,
            Some(200)
        );
        for share in [&dashboard.shares[0], &direct] {
            let latest = share.route_health.as_ref().unwrap();
            assert_eq!(latest.reason, reason);
            assert_eq!(latest.status, status.as_str());
            assert_eq!(latest.consecutive_failures, count);
            let previous = (!ready && status == Unknown).then_some("probe_client_unreachable");
            assert_eq!(latest.previous_failure_reason.as_deref(), previous);
            assert_eq!(share.model_health_status.state, "healthy");
            assert_eq!(share.service_readiness.ready, ready, "{reason}");
            assert_eq!(share.health_checks.last().unwrap().is_healthy, ready);
            if !ready {
                let blocker = share.service_readiness.primary_blocker.as_ref().unwrap();
                assert_eq!(blocker.code, "health_check_failed");
                assert_eq!(blocker.current_value.as_deref(), previous.or(Some(reason)));
            }
        }
    }
}

#[tokio::test]
async fn route_history_expires_failures_and_only_publishes_known_diagnostics() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let conn = store.conn.lock().await;
    conn.execute_batch(
        "INSERT INTO share_health_checks(share_id, checked_at, is_healthy, status, reason)
         VALUES ('test', 1000, 0, 'unhealthy', 'probe_client_rejected'),
                ('test', 1010, 0, 'unknown', 'private legacy details'),
                ('test', 1610, 1, 'healthy', 'probe_succeeded')",
    )
    .unwrap();
    let mut checks = list_health_checks(&conn, Some("test"), 1600).unwrap();
    let check = checks.remove("test").unwrap();
    assert_eq!(check.confirmed.len(), 1);
    let latest = check.latest.unwrap();
    assert_eq!(latest.reason, "unknown");
    assert_eq!(
        latest.previous_failure_reason.as_deref(),
        Some("probe_client_rejected")
    );
    let mut expired = list_health_checks(&conn, None, 1601).unwrap();
    let check = expired.remove("test").unwrap();
    assert!(check.confirmed.is_empty());
    assert_eq!(check.latest.unwrap().previous_failure_reason, None);
    assert!(list_health_checks(&conn, None, 2211).unwrap().is_empty());
}

#[tokio::test]
async fn share_probe_confirms_public_failure_on_the_same_transport_with_fresh_signatures() {
    use crate::proxy::RouteKind;
    use crate::share_route_probe::observe;
    use RouteHealthStatus::*;
    use axum::http::HeaderMap;
    use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};

    let fixture = Fixture::new().await;
    let proxy = Arc::new(ProxyRegistry::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut cfg = test_config("share-route-probe");
    cfg.use_localhost = true;
    cfg.tunnel_domain = format!("0.0.1:{}", addr.port());
    let mut target = fixture
        .store
        .list_share_route_targets()
        .await
        .unwrap()
        .remove(0);
    target.subdomain = "127".into();
    let rotate = || {
        proxy.set_route_with_kind(
            "127".into(),
            addr.to_string(),
            RouteKind::Share,
            Some("health-installation".into()),
            Some(Uuid::new_v4().to_string()),
            Some("health-share".into()),
            None,
            false,
            -1,
            None,
        )
    };
    rotate().await;
    let public_status = Arc::new(AtomicU16::new(504));
    let direct_status = Arc::new(AtomicU16::new(200));
    let verified = Arc::new(AtomicBool::new(false));
    let rechecking = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let nonces = Arc::new(std::sync::Mutex::new(HashSet::new()));
    let app = Router::new().route(
        "/_share-router/health",
        axum::routing::get({
            let seen = nonces.clone();
            let public = public_status.clone();
            let direct = direct_status.clone();
            let verified = verified.clone();
            let registry = proxy.clone();
            let rechecking = rechecking.clone();
            let release = release.clone();
            move |h: HeaderMap| {
                let nonce = h["x-ctl-nonce"].to_str().unwrap().to_owned();
                assert!(seen.lock().unwrap().insert(nonce.clone()));
                assert_eq!(h["x-ctl-installation-id"], "health-installation");
                assert!(crate::ctl_client::verify_control_request_signature(
                    "GET",
                    "/_share-router/health",
                    "control-health-installation",
                    &[],
                    h["x-ctl-timestamp-ms"].to_str().unwrap().parse().unwrap(),
                    &nonce,
                    h["x-ctl-signature"].to_str().unwrap(),
                    Utc::now().timestamp_millis()
                ));
                let local = h.get("connection").is_some_and(|v| v == "close");
                let code = if local { &direct } else { &public }.load(Ordering::Relaxed);
                let verified = verified.load(Ordering::Relaxed);
                let registry = registry.clone();
                let rechecking = rechecking.clone();
                let release = release.clone();
                async move {
                    if local && code == 502 {
                        rechecking.notify_one();
                        release.notified().await;
                    }
                    if verified && !local && code == 200 {
                        let (route, _guard) = registry.share_probe_target("127").await.unwrap();
                        route.record_probe_success();
                    }
                    StatusCode::from_u16(code).unwrap()
                }
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let check = || observe(&fixture.store, &proxy, &cfg, &target);
    assert_eq!(check().await, Some((Unknown, "probe_public_timeout")));
    assert_eq!(check().await, Some((Unhealthy, "probe_public_timeout")));
    rotate().await;
    assert_eq!(check().await, Some((Unknown, "probe_public_timeout")));
    public_status.store(429, Ordering::Relaxed);
    assert_eq!(check().await, Some((Unknown, "probe_busy")));
    public_status.store(200, Ordering::Relaxed);
    assert_eq!(check().await, Some((Unknown, "probe_public_unverified")));
    public_status.store(503, Ordering::Relaxed);
    direct_status.store(403, Ordering::Relaxed);
    assert_eq!(check().await, Some((Unhealthy, "probe_client_rejected")));
    assert_eq!(nonces.lock().unwrap().len(), 11);
    direct_status.store(504, Ordering::Relaxed);
    assert_eq!(check().await, Some((Unhealthy, "probe_client_timeout")));
    direct_status.store(200, Ordering::Relaxed);
    assert_eq!(check().await, Some((Unknown, "probe_public_http_error")));
    public_status.store(200, Ordering::Relaxed);
    verified.store(true, Ordering::Relaxed);
    assert_eq!(check().await, Some((Healthy, "probe_succeeded")));
    public_status.store(504, Ordering::Relaxed);
    assert_eq!(check().await, Some((Unknown, "probe_public_timeout")));
    assert_eq!(nonces.lock().unwrap().len(), 18);
    direct_status.store(502, Ordering::Relaxed);
    let (stale, _) = tokio::join!(check(), async {
        tokio::time::timeout(StdDuration::from_secs(4), rechecking.notified())
            .await
            .unwrap();
        rotate().await;
        release.notify_one();
    });
    assert_eq!(stale, None);
    direct_status.store(200, Ordering::Relaxed);
    assert_eq!(check().await, Some((Unknown, "probe_public_timeout")));
    assert!(proxy.inflight_by_share().await.is_empty());
    task.abort();
}
