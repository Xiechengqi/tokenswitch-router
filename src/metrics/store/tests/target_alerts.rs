use super::*;
use crate::alerting::models::{AlertTransition, MetricsSample};
use crate::metrics::pool::Guard;
use crate::metrics::{build_alert_conditions, llm_targets};
use crate::notification_compose::alert_copy;
use serde_json::json;
use std::time::Instant;

const MODEL: &str = "gpt-6.3-astra";

fn database() -> Connection {
    let c = test_connection();
    init_metrics_db(&c).unwrap();
    c
}

async fn site(dir: &TestDirectory) -> (AlertStore, Guard) {
    let path = dir.path().join("metrics.db");
    let store = AlertStore::new(path.clone());
    store.init().await.unwrap();
    (store, MetricsStore::new(path, 7).open().unwrap())
}

fn observed(c: &Connection, end: i64) -> LlmMetricsSnapshot {
    let deadline = Instant::now() + llm_targets::TIMEOUT;
    let mut snapshot = load_llm_snapshot(c, 300, end).unwrap();
    snapshot.targets = Some(llm_targets::sample(c, end, deadline).unwrap());
    snapshot
}

fn record(c: &Connection, share: &str, at: i64, reason: &str, count: usize) {
    record_model(c, share, MODEL, at, reason, count);
}

fn record_model(c: &Connection, share: &str, model: &str, at: i64, reason: &str, count: usize) {
    // Start outside the window. Only completions should count.
    let mut insert = c
        .prepare(
            "INSERT INTO llm_request_metrics
        (timestamp,service_ended_at,route_type,share_id,subdomain,actual_model,requested_model,
         status,terminal_outcome,failure_code,gateway_id,error_kind)
        VALUES (1,?1,'gateway',NULLIF('id-'||?2,'id-'),?2,'alias',?3,?4,?4,?4,
            'private@example.test','private provider message')",
        )
        .unwrap();
    for _ in 0..count {
        insert.execute(params![at, share, model, reason]).unwrap();
    }
}

fn snapshot(c: &Connection, end: i64) -> LlmMetricsSnapshot {
    let mut snapshot = load_llm_snapshot(c, 300, end).unwrap();
    snapshot.targets = Some(llm_targets::load(c, end).unwrap());
    snapshot
}

pub(super) async fn tick(
    store: &AlertStore,
    now: i64,
    snapshot: &LlmMetricsSnapshot,
) -> Vec<AlertTransition> {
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
        (Ok(None), None),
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
async fn share_rankings_unserved_and_both_alerts_group_the_same_requests() {
    let dir = TestDirectory::new().unwrap();
    let store = MetricsStore::new(dir.path().join("metrics.db"), 7);
    let c = store.open().unwrap();
    let end = chrono::Utc::now().timestamp();
    // One measured success on the named half, three on the unnamed half.
    for i in 1..=20 {
        let at = end - 240 + i * 10;
        let success = matches!(i, 1 | 11..=13);
        c.execute(
            "INSERT INTO llm_request_metrics
             (timestamp,service_ended_at,route_type,share_id,subdomain,actual_model,status,
              stream_started,stream_completed,stream_status,latency_ms,ttft_ms,
              usage_state,total_tokens,output_tokens,usage_estimated)
             VALUES (?1-2,?1,'direct','id-night',?2,?3,?4,1,?5,?6,?7*100,?7*10,'observed',?7*?7,?7*?7,0)",
            params![at, (i <= 10).then_some("night--node"), MODEL,
                if success { "success" } else { "error" }, success,
                if success { "completed" } else { "timeout" }, i],
        ).unwrap();
    }
    record(&c, "night", end, "timeout", 1); // Future name outside the half-open window.
    for (change, name) in [
        ("", "night--node"),
        // Only a success knows the new name. Later failures have no name.
        (
            "UPDATE llm_request_metrics SET subdomain='new--node' WHERE latency_ms=1300",
            "new--node",
        ),
        (
            "UPDATE llm_request_metrics SET subdomain='' WHERE subdomain IS NOT NULL",
            "id-night",
        ),
        (
            "UPDATE llm_request_metrics SET subdomain='reused', share_id=CASE WHEN latency_ms>1000
          THEN 'new-id' ELSE 'old-id' END",
            "reused",
        ),
    ] {
        c.execute_batch(change).unwrap();
        store.invalidate_llm_windows(); // Fixture changed the same window directly.
        for by in ["share", "shares", "share-performance"] {
            let top = load_llm_top(&c, end - 600, end, by, 10).unwrap();
            assert_eq!(top.len(), 1);
            let row = &top[0];
            assert_eq!(row.key, name);
            assert_eq!(
                (row.requests, row.errors, row.error_rate),
                (20, 16, Some(0.8))
            );
            assert_eq!(row.total_tokens, Some(2870));
            assert_eq!(row.p95_latency_ms, Some(1900));
            assert_eq!(
                (row.ttft_sample_count, row.average_ttft_ms),
                (4, Some(92.5))
            );
            assert_eq!((row.tps_sample_count, row.average_tps), (4, Some(92.5)));
        }
        let page = json!(
            store
                .llm_unserved("10m".into(), 20, Some(end))
                .await
                .unwrap()
        );
        assert_eq!(page["totalGroups"], 1);
        assert_eq!(page["items"][0]["share"], name);
        assert_eq!(page["items"][0]["requests"], 16);
        let targets = llm_targets::load(&c, end).unwrap();
        let expected =
            json!({"share":name,"model":MODEL,"failed":16,"eligible":20,"reason":"timeout"});
        assert_eq!(targets.worst, vec![expected.clone()]);
        assert_eq!(targets.failing.len(), 1);
        assert_eq!(targets.failing[name]["targets"], json!([expected]));
    }
}

#[tokio::test]
async fn three_named_and_two_unnamed_failures_open_one_alert_and_an_unnamed_success_settles_it() {
    let dir = TestDirectory::new().unwrap();
    let (store, c) = site(&dir).await;
    record(&c, "healthy", 930, "success", 500);
    record(&c, "night--node", 810, "timeout", 3);
    record(&c, "night--node", 910, "timeout", 2);
    record(&c, "night--node", 1005, "success", 1);
    c.execute(
        "UPDATE llm_request_metrics SET subdomain=NULL
               WHERE share_id='id-night--node' AND service_ended_at>=910",
        [],
    )
    .unwrap();

    assert!(tick(&store, 970, &snapshot(&c, 970)).await.is_empty());
    let opened = tick(&store, 1000, &snapshot(&c, 1000)).await;
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].details["failed"], 5);
    let incidents = store.list_incidents(10, true).await.unwrap();
    assert_eq!(incidents.len(), 1);
    assert_eq!(
        incidents[0].fingerprint,
        "llm_target_failing:share:night--node"
    );
    for t in (1030..1330).step_by(30) {
        assert!(tick(&store, t, &observed(&c, t)).await.is_empty());
    }
    let closed = tick(&store, 1330, &observed(&c, 1330)).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].incident_id, opened[0].incident_id);
    assert_eq!(closed[0].transition, "resolved");
    assert_eq!(closed[0].details["allSucceeded"], true);
    let copy = alert_copy("llm_target_failing", "", "resolved", &closed[0].details);
    assert!(copy.summary_zh.contains("已有请求成功"));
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
            assert!(llm_targets::load(&c, 1900).unwrap().failing.is_empty());
        }
        let sample = snapshot(&c, 1000);
        if reason == "upstream_limit" {
            assert_eq!(sample.service.succeeded, 11);
            assert!(sample.targets.as_ref().unwrap().failing.is_empty());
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
fn upgrading_v3_reclassifies_only_upstream_failures_with_429() {
    let c = database();
    c.execute_batch(
        "DROP VIEW llm_analytics;
        DROP VIEW llm_service_observations_v4;
        CREATE VIEW llm_analytics AS SELECT * FROM llm_service_observations_v3;",
    )
    .unwrap();
    let report = |status, stream: &str, outcome: &str, count| {
        for i in 0..count {
            c.execute("INSERT INTO llm_request_metrics
                (timestamp,route_type,share_id,subdomain,actual_model,status,http_status,stream_status,terminal_outcome)
                VALUES (?1,'direct','id-a','a',?2,'error',?3,?4,?5)",
                params![800 + i % 2 * 100, MODEL, status, stream, outcome]).unwrap();
        }
    };
    report(429, "upstream_error", "", 100);
    report(429, "", "upstream_error", 29);
    report(429, "rate_limited", "rate_limited", 1);
    for _ in 0..2 {
        init_metrics_db(&c).unwrap();
        let old: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM llm_service_observations_v3
            WHERE service_reason='upstream_error'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old, 129);
        let sample = snapshot(&c, 1000);
        assert_eq!((sample.service.failed, sample.service.unknown), (129, 1));
        let targets = sample.targets.unwrap();
        assert_eq!(targets.worst[0]["reason"], "upstream_limit");
        assert!(targets.failing.is_empty());
    }
    report(502, "upstream_error", "upstream_error", 5);
    let failing = llm_targets::load(&c, 1000).unwrap().failing;
    assert_eq!(failing["a"]["targets"][0]["reason"], "service_error");
    assert_eq!(failing["a"]["targets"][0]["eligible"], 5);
    report(504, "timeout", "timeout", 5);
    assert_eq!(
        llm_targets::load(&c, 1000).unwrap().failing["a"]["targets"][0]["failed"],
        10
    );
}

#[test]
fn target_thresholds_and_window_edges_exclude_limits_and_ineligible_requests() {
    let c = database();
    let failing = |end| !llm_targets::load(&c, end).unwrap().failing.is_empty();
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
        rows.failing["a"]["targets"][0],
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
    assert!(llm_targets::load(&c, 1000).unwrap().failing.is_empty());
    record(&c, "a", 540, "upstream_error", 1);
    assert!(!llm_targets::load(&c, 1000).unwrap().failing.is_empty());
    record(&c, "a", 479, "success", 1);
    assert!(!llm_targets::load(&c, 1000).unwrap().failing.is_empty());
    record(&c, "a", 479, "success", 1);
    assert!(llm_targets::load(&c, 1000).unwrap().failing.is_empty());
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
    assert_eq!(rows.failing.len(), 6);
    assert_eq!(rows.failing["share-1"]["failed"], 5);
    assert_eq!(rows.failing["share-6"]["failed"], 10);
    c.execute("UPDATE llm_request_metrics SET requested_model=subdomain, subdomain='one' WHERE share_id IS NOT NULL", []).unwrap();
    let combined = llm_targets::load(&c, 1000).unwrap();
    let facts = &combined.failing["one"];
    assert_eq!(facts["failed"], 45);
    assert_eq!(facts["targetCount"], 6);
    assert_eq!(facts["targets"].as_array().unwrap().len(), 5);
    assert_eq!(facts["targets"][0]["failed"], 10);
    assert_eq!(facts["targets"][4]["failed"], 6);
    assert!(!facts.to_string().contains("private"));
    c.execute("UPDATE llm_request_metrics SET requested_model='sk-private', subdomain='private@example.test'", []).unwrap();
    let hidden = llm_targets::load(&c, 1000).unwrap();
    assert!(!json!(hidden.worst).to_string().contains("private"));
    assert!(hidden.failing.is_empty());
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
    assert_eq!(active.details["targetCount"], 1);
    assert_eq!(active.details["targets"][0]["share"], "night-pro");
    assert_eq!(active.details["failed"], 11);
    assert_eq!(active.severity, "warning");
}

#[tokio::test]
async fn one_warning_survives_traffic_dilution_and_requires_five_observed_minutes() {
    let dir = TestDirectory::new().unwrap();
    let (store, c) = site(&dir).await;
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
        "llm_target_failing:share:night-pro"
    );
    // More models on the same Share and the repeat deadline stay quiet.
    for model in ["a", "b"] {
        record_model(&c, "night-pro", model, 810, "timeout", 4);
        record_model(&c, "night-pro", model, 910, "timeout", 1);
    }
    let three = snapshot(&c, 1000);
    assert!(tick(&store, 1315, &three).await.is_empty());
    let active = current().await.unwrap().unwrap();
    assert_eq!(active.details["targetCount"], 3);
    assert_eq!(active.severity, "warning");

    // Only the original model was named when the incident opened.
    record(&c, "night-pro", 1320, "success", 1);
    let ready = observed(&c, 1600);
    for start in [1330, 1645] {
        for now in (start..start + 300).step_by(30) {
            assert!(tick(&store, now, &ready).await.is_empty());
        }
        assert_eq!(
            current().await.unwrap().unwrap().details["recoveryMinutes"],
            5
        );
        if start == 1330 {
            let broken = MetricsStore::new(dir.path().to_owned(), 7);
            let mut missing = ready.clone();
            missing.targets = broken.llm_targets(1630).await.ok();
            assert!(tick(&store, 1630, &missing).await.is_empty());
            assert_eq!(
                current().await.unwrap().unwrap().details["evaluation"],
                "unavailable"
            );
        }
    }
    let closed = tick(&store, 1945, &ready).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].transition, "resolved");
    assert_eq!(&closed[0].incident_id, id);
    assert_eq!(closed[0].details["trigger"], opened[0].details);
    assert_eq!(closed[0].details["allSucceeded"], true);
    assert!(tick(&store, 1960, &ready).await.is_empty());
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
            plan.contains("SEARCH")
                && plan.contains("idx_llm_service_time")
                && !plan.contains("SCAN llm_request_metrics"),
            "{plan}"
        );
    }
}

#[tokio::test]
async fn shares_fire_and_recover_independently_and_actions_use_incident_ids() {
    let dir = TestDirectory::new().unwrap();
    let (store, c) = site(&dir).await;
    record(&c, "healthy", 930, "success", 500);
    record(&c, "healthy", 1200, "success", 500);
    record(&c, "a", 810, "timeout", 4);
    record(&c, "a", 910, "timeout", 1);
    let a = snapshot(&c, 970);
    assert!(tick(&store, 970, &a).await.is_empty());
    let first = tick(&store, 1000, &a).await.remove(0);
    record(&c, "b", 1001, "timeout", 4);
    record(&c, "b", 1025, "timeout", 1);
    let both = snapshot(&c, 1030);
    assert!(tick(&store, 1030, &both).await.is_empty());
    let opened = tick(&store, 1060, &both).await;
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].transition, "firing");
    assert_eq!(opened[0].details["targets"][0]["share"], "b");
    let b_id = opened[0].incident_id.clone();
    store
        .acknowledge(b_id.clone(), "owner".into(), None, 1061)
        .await
        .unwrap();
    assert_eq!(
        store
            .incident(first.incident_id.clone())
            .await
            .unwrap()
            .unwrap()
            .status,
        "firing"
    );
    store
        .silence(b_id.clone(), "owner".into(), None, 1062, 3600)
        .await
        .unwrap();
    assert_eq!(
        store
            .incident(first.incident_id.clone())
            .await
            .unwrap()
            .unwrap()
            .status,
        "firing"
    );

    record(&c, "a", 1070, "success", 1);
    for t in (1080..1380).step_by(30) {
        assert!(tick(&store, t, &observed(&c, t)).await.is_empty());
    }
    let closed = tick(&store, 1380, &observed(&c, 1380)).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].incident_id, first.incident_id);
    assert_eq!(closed[0].transition, "resolved");
    assert_eq!(closed[0].details["trigger"], first.details);
    assert_eq!(closed[0].details["allSucceeded"], true);
    let active = store.list_incidents(10, true).await.unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, b_id);
    assert_eq!(active[0].status, "silenced");
}

#[tokio::test]
async fn ranking_never_evicts_an_open_share_and_the_waiting_share_fills_a_free_slot() {
    let dir = TestDirectory::new().unwrap();
    let (store, c) = site(&dir).await;
    record(&c, "healthy", 910, "success", 1000);
    for n in 1..=6 {
        let share = format!("s{n}");
        record(&c, &share, 800, "timeout", 4);
        record(&c, &share, 900, "timeout", n);
    }
    let six = snapshot(&c, 970);
    assert!(tick(&store, 970, &six).await.is_empty());
    let opened = tick(&store, 1000, &six).await;
    assert_eq!(opened.len(), 5);
    for (i, t) in opened.iter().enumerate() {
        assert_eq!(t.details["targets"][0]["share"], format!("s{}", 6 - i));
    }
    record(&c, "s1", 1005, "timeout", 20);
    let reordered = snapshot(&c, 1010);
    for t in (1010..=1310).step_by(30) {
        assert!(tick(&store, t, &reordered).await.is_empty());
    }
    let active = store.list_incidents(10, true).await.unwrap();
    assert_eq!(active.len(), 5);
    assert!(
        active
            .iter()
            .all(|i| i.last_seen_at == 1310 && i.details["evaluation"].is_null())
    );
    let mut missing = reordered.clone();
    missing.targets = None;
    assert!(tick(&store, 1320, &missing).await.is_empty());
    let held = store.list_incidents(10, true).await.unwrap();
    assert_eq!(held.len(), 5);
    assert!(
        held.iter()
            .all(|i| i.details["evaluation"] == "unavailable")
    );

    record(&c, "s6", 1321, "success", 1);
    let remaining = observed(&c, 1330);
    for t in (1330..1630).step_by(30) {
        assert!(tick(&store, t, &remaining).await.is_empty());
    }
    let changes = tick(&store, 1630, &remaining).await;
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].transition, "resolved");
    assert_eq!(changes[0].incident_id, opened[0].incident_id);
    assert_eq!(changes[1].transition, "firing");
    assert_eq!(changes[1].details["targets"][0]["share"], "s1");
    assert_eq!(store.list_incidents(10, true).await.unwrap().len(), 5);
}

#[tokio::test]
async fn site_coverage_uses_the_original_worst_and_the_start_of_continuous_failures() {
    let dir = TestDirectory::new().unwrap();
    let store = AlertStore::new(dir.path().join("alerts.db"));
    let c = database();
    record(&c, "named", 810, "timeout", 4);
    record(&c, "named", 910, "timeout", 1);
    let sample = snapshot(&c, 970);
    assert!(tick(&store, 970, &sample).await.is_empty());
    let site = tick(&store, 1000, &sample).await;
    assert_eq!(site.len(), 1);
    assert_eq!(site[0].details["worst"][0]["share"], "named");
    for t in (1040..=1700).step_by(60) {
        record(&c, "early", t, "timeout", 4);
    }
    for share in ["named", "late"] {
        record(&c, share, 1610, "timeout", 5);
        record(&c, share, 1670, "timeout", 4);
    }
    for t in (1030..=1690).step_by(30) {
        let changes = tick(&store, t, &snapshot(&c, t)).await;
        assert!(
            changes
                .iter()
                .all(|e| e.transition == "reminder" && e.incident_id == site[0].incident_id),
            "{t}"
        );
    }
    let late = tick(&store, 1720, &snapshot(&c, 1720)).await;
    assert_eq!(late.len(), 1);
    assert_eq!(late[0].details["targets"][0]["share"], "late");
    record(&c, "healthy", 1730, "success", 1000);
    for t in [1750, 1780] {
        assert!(tick(&store, t, &snapshot(&c, t)).await.is_empty());
    }
    let resolved = tick(&store, 1810, &snapshot(&c, 1810)).await;
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].incident_id, site[0].incident_id);
    assert_eq!(resolved[0].details["trigger"], site[0].details);
    assert_eq!(tick(&store, 1840, &snapshot(&c, 1840)).await.len(), 2);

    // The site-wide alert fires again and reopens the same incident. What it
    // names now counts, not what it named at its first firing.
    record(&c, "again", 2050, "timeout", 4);
    record(&c, "again", 2110, "timeout", 1);
    assert!(tick(&store, 2120, &snapshot(&c, 2120)).await.is_empty());
    let refired = tick(&store, 2150, &snapshot(&c, 2150)).await;
    assert_eq!(refired.len(), 1);
    assert_eq!(refired[0].incident_id, site[0].incident_id);
    assert_eq!(refired[0].details["worst"][0]["share"], "again");
    for t in (2180..=2300).step_by(30) {
        // A quiet reopening does not reset the reminder clock, so one is due.
        let changes = tick(&store, t, &snapshot(&c, t)).await;
        assert!(
            changes
                .iter()
                .all(|e| e.transition == "reminder" && e.incident_id == site[0].incident_id),
            "{t}"
        );
    }
}

#[tokio::test]
async fn success_requires_each_named_model_after_the_trigger_even_in_a_success_only_window() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join("metrics.db");
    let store = AlertStore::new(path.clone());
    store.init().await.unwrap();
    let metrics = MetricsStore::new(path.clone(), 7);
    let c = Connection::open(path).unwrap();
    init_metrics_db(&c).unwrap();
    for model in ["one", "two"] {
        record_model(&c, "a", model, 500, "timeout", 4);
        record_model(&c, "a", model, 620, "timeout", 1);
    }
    let sample = snapshot(&c, 970);
    assert!(tick(&store, 970, &sample).await.is_empty());
    let trigger = tick(&store, 1000, &sample).await.remove(0).details;
    assert_eq!(trigger["targetCount"], 2);
    record_model(&c, "a", "one", 1050, "success", 1);
    record_model(&c, "a", "two", 1000, "success", 1);
    record_model(&c, "b", "two", 1060, "success", 1);
    use crate::metrics::llm_held::Recovery;
    let partial = metrics.llm_targets(1300).await.unwrap();
    assert!(matches!(
        partial.recovery("a", 1000, 1300),
        Some(Recovery::Waiting)
    ));
    let idle = metrics.llm_targets(87401).await.unwrap();
    assert!(matches!(
        idle.recovery("a", 1000, 87400),
        Some(Recovery::Inactive)
    ));
    record_model(&c, "a", "two", 1350, "success", 1);
    for end in [1400, 2000] {
        let complete = metrics.llm_targets(end).await.unwrap();
        assert!(matches!(
            complete.recovery("a", 1000, end),
            Some(Recovery::Verifying)
        ));
    }
}

#[test]
fn substitutions_and_failures_share_the_requested_model_in_both_alerts() {
    let c = database();
    record_model(&c, "one", "A", 810, "timeout", 4);
    record_model(&c, "one", "A", 910, "timeout", 1);
    c.execute("UPDATE llm_request_metrics SET actual_model=NULL", [])
        .unwrap();
    let failures = llm_targets::load(&c, 1000).unwrap();
    assert_eq!(failures.failing["one"]["targets"][0]["model"], "A");
    record_model(&c, "one", "A", 820, "success", 100);
    c.execute(
        "UPDATE llm_request_metrics SET actual_model='B' WHERE status='success'",
        [],
    )
    .unwrap();
    let mixed = llm_targets::load(&c, 1000).unwrap();
    assert!(mixed.failing.is_empty());
    assert_eq!(
        mixed.worst,
        vec![json!({"share":"one","model":"A","failed":5,"eligible":105,"reason":"timeout"})]
    );
    assert_eq!(
        load_llm_top(&c, 0, 1000, "requests", 10).unwrap()[0].key,
        "B"
    );
}

async fn open_targets(dir: &TestDirectory, models: &[&str]) -> (AlertStore, Guard, String) {
    let (alerts, c) = site(dir).await;
    for model in models {
        record_model(&c, "one", model, 500, "timeout", 4);
        record_model(&c, "one", model, 620, "timeout", 1);
    }
    assert!(tick(&alerts, 970, &observed(&c, 970)).await.is_empty());
    let opened = tick(&alerts, 1000, &observed(&c, 1000)).await;
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].details["targetCount"], models.len());
    (alerts, c, opened[0].incident_id.clone())
}

#[tokio::test]
async fn target_summary_tracks_the_current_window_after_a_pause_in_requests() {
    let dir = TestDirectory::new().unwrap();
    let (alerts, c, id) = open_targets(&dir, &[MODEL]).await;
    let current = || alerts.incident(id.clone());
    let opened = current().await.unwrap().unwrap();
    assert_eq!(
        opened.copy.summary_zh,
        format!("最近 10 分钟，Share one 的 {MODEL} 失败 5 次，没有成功过。")
    );

    assert!(tick(&alerts, 1600, &observed(&c, 1600)).await.is_empty());
    let waiting = current().await.unwrap().unwrap();
    assert_eq!(waiting.details["evaluation"], "awaiting_traffic");
    assert_eq!(
        waiting.copy.summary_zh,
        format!("Share one 的 {MODEL} 之前连续失败，还没有确认修好。")
    );

    // Keep these failures inside the target window but outside the site-wide window.
    record(&c, "one", 1620, "timeout", 5);
    record(&c, "one", 1740, "timeout", 1);
    assert!(tick(&alerts, 2050, &observed(&c, 2050)).await.is_empty());
    let again = current().await.unwrap().unwrap();
    assert!(again.details.get("evaluation").is_none());
    assert_eq!(
        again.copy.summary_zh,
        format!("最近 10 分钟，Share one 的 {MODEL} 失败 6 次，没有成功过。")
    );
    let events = alerts.pending_in_app_events().await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].details, opened.details);
}

#[tokio::test]
async fn only_eligible_post_trigger_completions_count_and_restart_does_not_notify_again() {
    let dir = TestDirectory::new().unwrap();
    let (alerts, c, id) = open_targets(&dir, &[MODEL]).await;
    record(&c, "one", 1000, "success", 1);
    record(&c, "one", 1100, "upstream_limit", 1);
    record(&c, "one", 1200, "policy_rejected", 1);
    record(&c, "one", 1300, "cancelled", 1);
    assert!(tick(&alerts, 1600, &observed(&c, 1601)).await.is_empty());
    let alerts = AlertStore::new(dir.path().join("metrics.db"));
    for now in [1000 + 3 * 3600, 1000 + 86400 - 1] {
        assert!(tick(&alerts, now, &observed(&c, now + 1)).await.is_empty());
        let current = alerts.incident(id.clone()).await.unwrap().unwrap();
        assert_eq!(current.details["evaluation"], "awaiting_traffic");
        assert!(current.details["recoveryMinutes"].is_null());
    }
    assert_eq!(alerts.pending_in_app_events().await.unwrap().len(), 1);
    let closed = tick(&alerts, 87400, &observed(&c, 87401)).await;
    assert_eq!(closed[0].details["reason"], "no_requests");
    assert_eq!(closed[0].details["allSucceeded"], false);
    assert!(tick(&alerts, 87430, &observed(&c, 87431)).await.is_empty());
}

#[tokio::test]
async fn recovery_uses_the_latest_success_or_three_of_five_and_resets_on_timeout() {
    let dir = TestDirectory::new().unwrap();
    let (alerts, c, id) = open_targets(&dir, &[MODEL]).await;
    let current = || alerts.incident(id.clone());
    // Separate from the firing window. Background successes avoid a site-wide alert.
    record(&c, "busy", 2000, "success", 200);
    record(&c, "busy", 2200, "success", 200);
    record(&c, "one", 2000, "timeout", 4);
    record(&c, "one", 2001, "success", 1);
    assert!(tick(&alerts, 2010, &observed(&c, 2011)).await.is_empty());
    assert_eq!(
        current().await.unwrap().unwrap().details["recoveryMinutes"],
        5
    );
    record(&c, "one", 2015, "success", 1);
    record(&c, "one", 2016, "timeout", 1);
    assert!(tick(&alerts, 2040, &observed(&c, 2041)).await.is_empty());
    assert_eq!(
        current().await.unwrap().unwrap().details["evaluation"],
        "awaiting_traffic"
    );
    record(&c, "one", 2045, "success", 1);
    record(&c, "one", 2046, "timeout", 1);
    record(&c, "one", 2047, "upstream_limit", 4);
    for now in (2070..2370).step_by(30) {
        assert!(tick(&alerts, now, &observed(&c, now + 1)).await.is_empty());
    }
    assert_eq!(
        current().await.unwrap().unwrap().details["evaluation"],
        "recovering"
    );
    let mut missing = observed(&c, 2371);
    missing.targets = llm_targets::sample(&c, 2371, Instant::now()).ok();
    assert!(tick(&alerts, 2370, &missing).await.is_empty());
    assert_eq!(
        current().await.unwrap().unwrap().details["evaluation"],
        "unavailable"
    );
    for now in (2400..2700).step_by(30) {
        assert!(tick(&alerts, now, &observed(&c, now + 1)).await.is_empty());
    }
    let closed = tick(&alerts, 2700, &observed(&c, 2701)).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].details["allSucceeded"], true);
}

#[tokio::test]
async fn an_occasional_failure_does_not_restart_five_minutes_on_a_busy_share() {
    let dir = TestDirectory::new().unwrap();
    let (alerts, c, _) = open_targets(&dir, &[MODEL]).await;
    record(&c, "busy", 2000, "success", 500);
    record(&c, "busy", 2200, "success", 500);
    record(&c, "one", 2000, "timeout", 4);
    record(&c, "one", 2001, "success", 1);
    for now in (2010..2310).step_by(30) {
        if now > 2010 {
            record(&c, "one", now - 2, "success", 4);
            record(&c, "one", now - 1, "timeout", 1);
        }
        assert!(tick(&alerts, now, &observed(&c, now + 1)).await.is_empty());
    }
    let closed = tick(&alerts, 2310, &observed(&c, 2311)).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].details["allSucceeded"], true);
    assert!(
        alert_copy("llm_target_failing", "", "resolved", &closed[0].details)
            .summary_zh
            .contains("已有请求成功")
    );
}

#[tokio::test]
async fn inactivity_is_per_named_model_and_a_rename_cannot_prove_success() {
    let dir = TestDirectory::new().unwrap();
    let (alerts, c, id) = open_targets(&dir, &["a", "b"]).await;
    record_model(&c, "one", "a", 1500, "success", 1);
    record_model(&c, "one", "b", 1700, "timeout", 1);
    record_model(&c, "one", "b", 87300, "success", 1);
    c.execute(
        "UPDATE llm_request_metrics SET subdomain='renamed' WHERE service_ended_at=87300",
        [],
    )
    .unwrap();
    // A is healthy under its original name. B has not been served since 1700.
    record_model(&c, "one", "a", 87500, "success", 1);
    for now in [1600, 1600 + 3600, 87400, 88099] {
        assert!(tick(&alerts, now, &observed(&c, now + 1)).await.is_empty());
        assert_eq!(
            alerts.incident(id.clone()).await.unwrap().unwrap().details["evaluation"],
            "awaiting_traffic"
        );
    }
    let closed = tick(&alerts, 88100, &observed(&c, 88101)).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].details["reason"], "no_requests");
    let event = MetricsStore::new(dir.path().join("metrics.db"), 7)
        .events(1, true)
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(event.details["reason"], "no_requests");
    let copy = event.copy.unwrap();
    assert!(
        copy.summary_zh
            .contains("等 2 个模型里，有的已经 24 小时没有请求")
    );
    assert!(copy.summary_en.contains("At least one of the 2 models"));
    assert!(!copy.summary_zh.contains("已有请求成功") && !copy.summary_en.contains("successful"));
}

#[tokio::test]
async fn legacy_incident_without_opening_facts_keeps_the_old_timer() {
    let dir = TestDirectory::new().unwrap();
    let (alerts, c, _) = open_targets(&dir, &[MODEL]).await;
    c.execute(
        "UPDATE alert_transitions SET details_json='{}' WHERE transition='firing'",
        [],
    )
    .unwrap();
    for now in (2000..2300).step_by(30) {
        assert!(tick(&alerts, now, &observed(&c, now + 1)).await.is_empty());
    }
    let closed = tick(&alerts, 2300, &observed(&c, 2301)).await;
    assert_eq!(closed[0].details["reason"], "condition_cleared");
    assert_eq!(closed[0].details["allSucceeded"], false);
}

#[test]
fn recovery_seeks_the_completion_index_in_reverse_without_sorting() {
    let c = database();
    let plan = c
        .prepare(&format!("EXPLAIN QUERY PLAN {}", llm_targets::RECENT))
        .unwrap()
        .query_map(params![400, 1000, 200, r#"["one"]"#], |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .join(" ");
    assert!(
        plan.contains("idx_llm_service_time") && !plan.contains("SCAN llm_request_metrics"),
        "{plan}"
    );
    assert!(!plan.contains("TEMP B-TREE FOR ORDER BY"), "{plan}");
}
