use super::*;
use crate::alerting::models::{AlertTransition, MetricsSample};
use crate::metrics::{build_alert_conditions, llm_targets};
use crate::notification_compose::alert_copy;
use serde_json::json;

const MODEL: &str = "gpt-6.3-astra";

fn database() -> Connection {
    let c = test_connection();
    init_metrics_db(&c).unwrap();
    c
}

fn record(c: &Connection, share: &str, at: i64, reason: &str, count: usize) {
    // Start outside the window. Only completions should count.
    let mut insert = c
        .prepare(
            "INSERT INTO llm_request_metrics
        (timestamp,service_ended_at,route_type,share_id,subdomain,actual_model,requested_model,
         status,terminal_outcome,failure_code,gateway_id,error_kind)
        VALUES (1,?1,'gateway',NULLIF('id-'||?2,'id-'),?2,?3,'alias',?4,?4,?4,
            'private@example.test','private provider message')",
        )
        .unwrap();
    for _ in 0..count {
        insert.execute(params![at, share, MODEL, reason]).unwrap();
    }
}

fn snapshot(c: &Connection, end: i64) -> LlmMetricsSnapshot {
    let mut snapshot = load_llm_snapshot(c, 300, end).unwrap();
    snapshot.targets = Some(llm_targets::load(c, end).unwrap());
    snapshot
}

async fn tick(store: &AlertStore, now: i64, snapshot: &LlmMetricsSnapshot) -> Vec<AlertTransition> {
    let conditions = build_alert_conditions(
        &host_sample(now, 0),
        Some(25.0),
        &Default::default(),
        None,
        snapshot,
        Some(&[]),
        None,
        &Default::default(),
        Default::default(),
    );
    store
        .reconcile_samples(
            "metrics".into(),
            conditions,
            now,
            300,
            Default::default(),
            Some(MetricsSample {
                snapshot: Some(snapshot.clone()),
                interval: 15,
                fd_usage_percent: Some(10.0),
                has_previous_process_sample: true,
                system_file_slots_available: Some(true),
            }),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn december_failures_name_the_affected_share_only_on_active_notices() {
    for (share, reason, zh) in [
        ("night-pro", "upstream_limit", "上游限流"),
        ("studio-pro", "upstream_auth", "上游鉴权失败"),
    ] {
        let c = database();
        record(&c, share, 800, reason, 3);
        record(&c, share, 900, reason, 3);
        if share == "night-pro" {
            record(&c, "studio-pro", 901, "success", 10);
            record(&c, "", 902, "success", 1);
            // 22 limits by 07:39. Later completions must not enter the 07:24 alert.
            for t in [1100, 1300, 1500, 1800] {
                record(&c, share, t, reason, 4);
            }
            assert_eq!(
                load_llm_snapshot(&c, 1200, 1900).unwrap().service.failed,
                22
            );
            assert!(llm_targets::load(&c, 1900).unwrap().failing.is_none());
        }
        let sample = snapshot(&c, 1000);
        if reason == "upstream_limit" {
            assert_eq!(sample.service.succeeded, 11);
            assert!(sample.targets.as_ref().unwrap().failing.is_none());
        }
        let dir = TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("alerts.db"));
        assert!(tick(&store, 970, &sample).await.is_empty());
        let opened = tick(&store, 1000, &sample).await;
        assert_eq!(opened.len(), 1);
        let facts = &opened[0].details;
        assert_eq!(
            facts["worst"],
            json!([{"share":share,"model":MODEL,
            "failed":6,"eligible":6,"reason":reason}])
        );
        assert!(!facts.to_string().contains("private"));
        for state in ["firing", "escalated", "reminder"] {
            let copy = alert_copy("llm_error_rate", "", state, facts);
            assert!(copy.summary_zh.ends_with(&format!(
                "{zh} 6 次。主要是 Share {share} 的 {MODEL}，6 次里失败 6 次。"
            )));
            assert!(
                copy.summary_en
                    .contains(&format!("{MODEL} on Share {share}"))
            );
        }
        let resolved = alert_copy("llm_error_rate", "", "resolved", facts);
        assert!(!resolved.summary_zh.contains(share) && !resolved.summary_en.contains(share));
        // Still covered by the site-wide incident after another full warning period.
        assert!(tick(&store, 1030, &sample).await.is_empty());
        assert!(tick(&store, 1060, &sample).await.is_empty());
        assert_eq!(store.list_incidents(10, true).await.unwrap().len(), 1);
    }
}

#[test]
fn target_thresholds_and_window_edges_exclude_limits_and_ineligible_requests() {
    let c = database();
    let failing = |end| llm_targets::load(&c, end).unwrap().failing.is_some();
    record(&c, "a", 400, "upstream_error", 4);
    assert!(!failing(1000));
    record(&c, "a", 405, "upstream_auth", 1);
    assert!(!failing(1000)); // five in one minute
    record(&c, "a", 500, "upstream_auth", 1);
    assert!(failing(1000));
    assert!(!failing(1001)); // the four completions at 400 expired
    record(&c, "a", 420, "success", 2);
    assert!(!failing(1000)); // 6/8
    record(&c, "a", 501, "upstream_auth", 2);
    record(&c, "a", 700, "upstream_limit", 10);
    record(&c, "a", 800, "policy_rejected", 2);
    record(&c, "a", 810, "cancelled", 1);
    record(&c, "a", 1000, "success", 1);
    let rows = llm_targets::load(&c, 1000).unwrap();
    assert_eq!(
        rows.failing.unwrap()["targets"][0],
        json!({"share":"a","model":MODEL,
        "failed":8,"eligible":10,"reason":"upstream_auth"})
    );
    assert_eq!(rows.worst[0]["failed"], 10);
    record(&c, "a", 999, "success", 1);
    record(&c, "a", 600, "upstream_error", 6); // still over 80%, but a later success
    assert!(!failing(1000));

    let c = database();
    record(&c, "a", 480, "upstream_error", 3);
    record(&c, "a", 540, "upstream_error", 1);
    assert!(llm_targets::load(&c, 1000).unwrap().failing.is_none());
    record(&c, "a", 540, "upstream_error", 1);
    assert!(llm_targets::load(&c, 1000).unwrap().failing.is_some());
    record(&c, "a", 479, "success", 1);
    assert!(llm_targets::load(&c, 1000).unwrap().failing.is_some());
    record(&c, "a", 479, "success", 1);
    assert!(llm_targets::load(&c, 1000).unwrap().failing.is_none());
}

#[test]
fn ranking_is_bounded_and_only_uses_public_group_fields() {
    let c = database();
    for n in 1..=6 {
        let share = format!("share-{n}");
        record(&c, &share, 800, "upstream_auth", 4);
        record(&c, &share, 900, "upstream_error", n);
    }
    record(&c, "", 800, "upstream_auth", 20);
    record(&c, "", 900, "upstream_error", 4);
    c.execute("UPDATE llm_request_metrics SET actual_model='',requested_model='fallback' WHERE share_id IS NULL", []).unwrap();
    let rows = llm_targets::load(&c, 1000).unwrap();
    assert_eq!(rows.worst.len(), 3);
    assert_eq!(
        rows.worst[0],
        json!({"share":null,"model":"fallback","failed":24,
        "eligible":24,"reason":"upstream_auth"})
    );
    assert_eq!(rows.worst[1]["share"], "share-6");
    let facts = rows.failing.unwrap();
    assert_eq!(facts["targetCount"], 6);
    assert_eq!(facts["targets"].as_array().unwrap().len(), 5);
    assert_eq!(facts["targets"][0]["failed"], 10);
    assert_eq!(facts["targets"][4]["failed"], 6);
    assert!(!facts.to_string().contains("private"));
    c.execute("UPDATE llm_request_metrics SET actual_model='sk-private', subdomain='private@example.test'", []).unwrap();
    let hidden = llm_targets::load(&c, 1000).unwrap();
    assert!(!json!(hidden.worst).to_string().contains("private"));
    assert!(hidden.failing.is_none());
}

#[tokio::test]
async fn an_open_target_keeps_updating_during_a_site_wide_incident() {
    let dir = TestDirectory::new().unwrap();
    let store = AlertStore::new(dir.path().join("alerts.db"));
    let c = database();
    record(&c, "night-pro", 500, "timeout", 4);
    record(&c, "night-pro", 620, "timeout", 1);
    let one = snapshot(&c, 1000);
    assert!(tick(&store, 970, &one).await.is_empty());
    let opened = tick(&store, 1000, &one).await;
    assert_eq!(opened.len(), 1);
    for name in ["night-pro", "studio-pro"] {
        record(&c, name, 900, "upstream_auth", 4);
        record(&c, name, 960, "upstream_auth", 2);
    }
    let two = snapshot(&c, 1030);
    assert!(tick(&store, 1015, &two).await.is_empty());
    let site = tick(&store, 1045, &two).await;
    assert_eq!(site.len(), 1);
    let facts = &site[0].details;
    let copy = alert_copy("llm_error_rate", "", "firing", facts);
    assert!(copy.summary_zh.ends_with("失败分布在多个 Share 或模型。"));
    assert!(copy.summary_en.contains("several Shares or models"));
    assert!(!copy.summary_zh.contains("-pro") && !copy.summary_en.contains("-pro"));
    assert!(tick(&store, 1060, &two).await.is_empty());
    let active = store
        .incident(opened[0].incident_id.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(active.last_seen_at, 1060);
    assert_eq!(active.details["targetCount"], 2);
    assert_eq!(active.severity, "warning");
}

#[tokio::test]
async fn one_warning_survives_traffic_dilution_and_requires_five_observed_minutes() {
    let dir = TestDirectory::new().unwrap();
    let store = AlertStore::new(dir.path().join("alerts.db"));
    let c = database();
    record(&c, "studio-pro", 810, "success", 370);
    record(&c, "night-pro", 800, "upstream_auth", 15);
    record(&c, "night-pro", 900, "upstream_error", 15);
    let sample = snapshot(&c, 1000);
    assert_eq!(sample.service.error_rate, Some(30.0 / 400.0));
    assert!(tick(&store, 970, &sample).await.is_empty());
    let opened = tick(&store, 1000, &sample).await;
    assert_eq!(opened.len(), 1);
    let id = &opened[0].incident_id;
    let current = || store.incident(id.clone());
    assert_eq!(
        current().await.unwrap().unwrap().fingerprint,
        "llm_target_failing:router:router"
    );
    // Two more groups, still below 10%. Changes and the repeat deadline stay quiet.
    for share in ["a", "b"] {
        record(&c, share, 810, "timeout", 4);
        record(&c, share, 910, "timeout", 1);
    }
    let three = snapshot(&c, 1000);
    assert!(tick(&store, 1315, &three).await.is_empty());
    let active = current().await.unwrap().unwrap();
    assert_eq!(active.details["targetCount"], 3);
    assert_eq!(active.severity, "warning");

    let empty = snapshot(&c, 1600);
    for start in [1330, 1645] {
        for now in (start..start + 300).step_by(30) {
            assert!(tick(&store, now, &empty).await.is_empty());
        }
        assert_eq!(
            current().await.unwrap().unwrap().details["recoveryMinutes"],
            5
        );
        if start == 1330 {
            let broken = MetricsStore::new(dir.path().to_owned(), 7);
            let mut missing = empty.clone();
            missing.targets = broken.llm_targets(1630).await.ok();
            assert!(tick(&store, 1630, &missing).await.is_empty());
            assert_eq!(
                current().await.unwrap().unwrap().details["evaluation"],
                "unavailable"
            );
        }
    }
    let closed = tick(&store, 1945, &empty).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].transition, "resolved");
    assert_eq!(&closed[0].incident_id, id);
    assert!(tick(&store, 1960, &empty).await.is_empty());
    assert_eq!(store.list_incidents(10, false).await.unwrap().len(), 1);
}

#[test]
fn both_target_queries_search_the_service_time_index() {
    let c = database();
    assert_eq!(llm_targets::TIMEOUT, std::time::Duration::from_secs(2));
    for sql in [llm_targets::HAS_FAILURE, llm_targets::GROUPS] {
        let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let plan = stmt
            .query_map([400, 1000], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join(" ");
        assert!(
            plan.contains("SEARCH") && plan.contains("idx_llm_service_time"),
            "{plan}"
        );
    }
}
