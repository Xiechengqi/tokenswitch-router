use super::*;
use crate::{alerting::store::AlertStore, test_support::TestDirectory};

const FAILED: &str = "public_probe_failed_backend_reachable";

fn online(name: &str) -> ClientMetricsItem {
    ClientMetricsItem {
        installation_id: name.into(),
        client_label: name.into(),
        status: "online".into(),
        monitoring_enabled: true,
        entry_enabled: true,
        ..Default::default()
    }
}

fn conditions(clock: &ClientClock, items: &[ClientMetricsItem], now: i64) -> AlertConditions {
    let mut conditions = AlertConditions::default();
    clock.add_conditions(&mut conditions, Some(items), now);
    conditions
}

async fn sample(
    store: &AlertStore,
    conditions: AlertConditions,
    now: i64,
) -> Vec<crate::alerting::models::AlertTransition> {
    store
        .reconcile_conditions("metrics".into(), conditions, now, 86400, Default::default())
        .await
        .unwrap()
}

#[test]
fn only_success_resets_the_streak_and_unknown_results_are_neutral() {
    let clock = ClientClock::default();
    let items = [online("a")];
    for reason in [
        "probe_busy",
        "route_changed",
        "probe_unavailable",
        crate::client_web_probe::ENTRY_FAILURE,
    ] {
        clock.record_probe("a", reason, 10);
        assert_eq!(clock.entry_failure("a"), None);
    }
    clock.record_probe("a", "route_reconnecting", 100);
    clock.record_probe("a", "route_offline", 120);
    clock.record_probe("a", "probe_busy", 650);
    clock.record_probe("a", crate::client_web_probe::ENTRY_FAILURE, 660);
    assert_eq!(clock.entry_failure("a"), Some((100, "route_offline")));
    assert!(conditions(&clock, &items, 699).firing.is_empty());
    let row = conditions(&clock, &items, 700).firing.pop().unwrap();
    assert_eq!(
        row.details,
        serde_json::json!({"name":"a","failedSecs":600,"reason":"tunnel"})
    );
    clock.record_probe("a", "probe_succeeded", 720);
    assert_eq!(clock.entry_failure("a"), None);
    clock.record_probe("a", "probe_failure_confirmed", 730);
    assert!(conditions(&clock, &items, 1329).firing.is_empty());
    assert_eq!(
        clock.entry_failure("a"),
        Some((730, "probe_failure_confirmed"))
    );
    assert_eq!(conditions(&clock, &items, 1330).firing.len(), 1);
}

#[tokio::test]
async fn short_production_streak_and_long_outage_open_only_one_then_survive_restart() {
    let dir = TestDirectory::new().unwrap();
    let store = AlertStore::new(dir.path().join("alerts.db"));
    let clock = ClientClock::default();
    let items = [online("production"), online("henlagoon")];
    // Reconstruct the reported counts and durations without private probe logs.
    for i in 0..16 {
        clock.record_probe("production", FAILED, 100 + i * 28);
    }
    assert!(
        sample(&store, conditions(&clock, &items, 520), 520)
            .await
            .is_empty()
    );
    clock.record_probe("production", "probe_succeeded", 530);
    for i in 0..2881 {
        let reason = if matches!(i, 100 | 2000) {
            "route_reconnecting"
        } else {
            FAILED
        };
        clock.record_probe("henlagoon", reason, 600 + i * 30);
        if matches!(i, 19 | 20 | 100 | 2000 | 2880) {
            let now = 600 + i * 30;
            let events = sample(&store, conditions(&clock, &items, now), now).await;
            assert_eq!(
                events.iter().filter(|e| e.transition == "firing").count(),
                usize::from(i == 20)
            );
        }
    }
    let row = store.list_incidents(10, false).await.unwrap().remove(0);
    assert_eq!(row.entity_id.as_deref(), Some("henlagoon"));
    assert_eq!(row.entity_kind, "client");
    assert_eq!(row.severity, "warning");
    let clock = ClientClock::default();
    let mut missing = AlertConditions::default();
    clock.add_conditions(&mut missing, None, 87001);
    assert!(missing.unavailable_kinds.contains(KIND));
    assert!(sample(&store, missing, 87001).await.is_empty());
    for now in [87010, 87070] {
        assert!(
            sample(&store, conditions(&clock, &items, now), now)
                .await
                .is_empty()
        );
        assert_eq!(
            store.list_incidents(10, true).await.unwrap()[0].details["evaluation"],
            "unavailable"
        );
        clock.record_probe("henlagoon", FAILED, now);
    }
    clock.record_probe("henlagoon", "probe_succeeded", 87080);
    let done = sample(&store, conditions(&clock, &items, 87080), 87080).await;
    assert_eq!(done[0].transition, "resolved");
    let history = store.list_incidents(10, false).await.unwrap();
    assert_eq!(history.len(), 1);
    assert!(
        history[0]
            .copy
            .summary_zh
            .starts_with("henlagoon 又能打开了。")
    );
}

#[tokio::test]
async fn offline_removed_and_unmonitored_are_closed_without_claiming_recovery() {
    let dir = TestDirectory::new().unwrap();
    let store = AlertStore::new(dir.path().join("closed.db"));
    let clock = ClientClock::default();
    let mut items = [online("a"), online("b"), online("c"), online("d")];
    for item in &items {
        clock.record_probe(&item.installation_id, FAILED, 1);
    }
    assert_eq!(
        sample(&store, conditions(&clock, &items, 601), 601)
            .await
            .len(),
        4
    );
    items[0].status = "offline".into();
    items[1].monitoring_enabled = false;
    items[2].entry_enabled = false;
    let done = sample(&store, conditions(&clock, &items[..3], 610), 610).await;
    assert_eq!(done.len(), 4);
    for row in store.list_incidents(10, false).await.unwrap() {
        assert_eq!(row.status, "resolved");
        assert!(row.copy.summary_zh.ends_with("已离线或下架，不再跟踪。"));
        assert!(!row.copy.summary_en.contains("again"));
        assert_eq!(clock.entry_failure(row.entity_id.as_ref().unwrap()), None);
    }
}

#[tokio::test]
async fn site_incident_blocks_new_openings_and_ranking_never_evicts_open_clients() {
    let dir = TestDirectory::new().unwrap();
    let store = AlertStore::new(dir.path().join("rank.db"));
    let clock = ClientClock::default();
    let items = ["a", "b", "c", "d", "e", "f"].map(online);
    for (i, item) in items.iter().enumerate() {
        clock.record_probe(&item.installation_id, FAILED, 10 - i as i64);
    }
    let site = AlertCondition {
        fingerprint: format!("{}:entry:web", crate::entry_health::KIND),
        kind: crate::entry_health::KIND.into(),
        scope: "metrics".into(),
        entity_kind: "entry".into(),
        entity_id: Some("web".into()),
        severity: "critical".into(),
        title: "Website".into(),
        message: "Unreachable".into(),
        details: serde_json::json!({}),
    };
    let mut batch = conditions(&clock, &items, 610);
    batch.firing.push(site.clone());
    assert_eq!(sample(&store, batch, 610).await.len(), 1);
    let mut batch = conditions(&clock, &items, 620);
    batch.unavailable.insert(site.fingerprint.clone());
    assert!(sample(&store, batch, 620).await.is_empty());
    sample(&store, conditions(&clock, &items, 630), 630).await;
    let open = store.list_incidents(10, true).await.unwrap();
    assert_eq!(open.len(), 5);
    assert!(
        open.iter()
            .all(|i| i.entity_id.as_deref() != Some("a") && i.kind == KIND)
    );
    assert!(
        sample(&store, conditions(&clock, &items, 640), 640)
            .await
            .is_empty()
    );
    clock.record_probe("f", "probe_succeeded", 650);
    let changed = sample(&store, conditions(&clock, &items, 650), 650).await;
    assert_eq!(changed.len(), 2);
    let after = store.list_incidents(10, true).await.unwrap();
    assert_eq!(after.len(), 5);
    assert!(after.iter().any(|i| i.entity_id.as_deref() == Some("a")));
    assert_eq!(
        open.iter()
            .filter(|i| after.iter().any(|j| i.id == j.id))
            .count(),
        4
    );
}

#[test]
fn only_the_admin_snapshot_exposes_available_clock_and_entry_readings() {
    let clock = ClientClock::default();
    let mut row = online("alpha");
    clock.describe(&mut row, 900_000);
    let empty = serde_json::to_value(&row).unwrap();
    for key in ["clockOffsetMs", "entryFailingSince", "entryEnabled"] {
        assert!(empty.get(key).is_none());
    }
    clock.record_tunnel("alpha", 888_800, 900_000);
    clock.record_probe("alpha", FAILED, 120);
    clock.describe(&mut row, 900_000);
    let seen = serde_json::to_value(&row).unwrap();
    assert_eq!(seen["clockOffsetMs"], -11_200);
    assert_eq!(seen["entryFailingSince"], 120);
    row.status = "offline".into();
    clock.describe(&mut row, 1_201_000);
    assert_eq!(
        serde_json::to_value(&row).unwrap().get("entryFailingSince"),
        None
    );
    assert!(row.clock_offset_ms.is_none());
}
