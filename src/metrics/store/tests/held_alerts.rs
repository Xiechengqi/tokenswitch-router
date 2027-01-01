use super::*;
use crate::alerting::models::{AlertIncident, AlertTransition};
use crate::metrics::llm_held;
use crate::metrics::pool::Guard;
use serde_json::json;
use std::time::Instant;

struct Site {
    c: Guard,
    metrics: MetricsStore,
    alerts: AlertStore,
    _dir: TestDirectory,
}

impl Site {
    async fn new() -> Self {
        let dir = TestDirectory::new().unwrap();
        let path = dir.path().join("metrics.db");
        let metrics = MetricsStore::new(path.clone(), 7);
        let c = metrics.open().unwrap();
        let alerts = AlertStore::new(path);
        alerts.init().await.unwrap();
        Self {
            c,
            metrics,
            alerts,
            _dir: dir,
        }
    }

    fn replies(&self, share: &str, model: &str, start: i64, step: i64, flags: &str) {
        for (i, held) in flags.bytes().enumerate() {
            self.c
                .execute(
                    "INSERT INTO llm_request_metrics
                 (timestamp, service_ended_at, route_type, share_id, subdomain, actual_model,
                  status, stream_status, stream_started, stream_completed, latency_ms, ttft_ms,
                  output_tokens, provider, gateway_id)
                 VALUES (1, ?1, 'gateway', 'id-'||?2, ?2, ?3, 'success','completed',1,1,
                         5000, ?4, 150, 'private provider', 'owner@example.test')",
                    params![
                        start + i as i64 * step,
                        share,
                        model,
                        if held == b'H' { 4750 } else { 4700 }
                    ],
                )
                .unwrap();
        }
    }

    async fn tick(&self, now: i64) -> Vec<AlertTransition> {
        let sample = LlmMetricsSnapshot {
            held: Some(self.metrics.llm_held(now + 1).await.unwrap()),
            ..Default::default()
        };
        target_alerts::tick(&self.alerts, now, &sample).await
    }

    async fn active(&self) -> AlertIncident {
        let mut active = self.alerts.list_incidents(10, true).await.unwrap();
        assert_eq!(active.len(), 1);
        active.pop().unwrap()
    }

    async fn open(&self) {
        self.replies("other", "m", 100, 1, "NNN");
        self.replies("one", "m", 800, 40, "HHHHN");
        assert!(self.tick(1000).await.is_empty());
        assert!(self.tick(1029).await.is_empty());
        let opened = self.tick(1030).await;
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].severity, "warning");
        assert_eq!(
            self.active().await.fingerprint,
            "llm_replies_held:share:one"
        );
        assert_eq!(
            opened[0].details,
            json!({"share":"one","long":5,"held":4,
            "models":["m"],"firstHeldAt":800,"windowSeconds":600,"otherShares":0})
        );
    }
}

#[tokio::test]
async fn only_eligible_long_text_replies_count_and_models_share_one_denominator() {
    let s = Site::new().await;
    s.replies("other", "m", 100, 1, "NNN");
    s.replies("four", "m", 800, 30, "HHHH");
    s.replies("three", "m", 800, 30, "HHHNN");
    s.replies("minute", "m", 900, 10, "HHHHH");
    s.replies("mix", "m", 800, 30, "HHHHH");
    s.replies("mix", "normal", 815, 30, "NNNNN");
    for (i, bad) in [
        "latency_ms=4999",
        "output_tokens=149",
        "request_kind='image'",
        "stream_status='timeout'",
        "ttft_ms=NULL",
        "ttft_ms=0",
    ]
    .iter()
    .enumerate()
    {
        let share = format!("bad{i}");
        s.replies(&share, "m", 800, 30, "HHHHH");
        s.c.execute(
            &format!(
                "UPDATE llm_request_metrics SET {bad}
            WHERE subdomain=?1 AND service_ended_at=800"
            ),
            [&share],
        )
        .unwrap();
    }
    for name in ["sk-secret", "with space", &"a".repeat(251), "a@b.test"] {
        s.replies(name, "m", 800, 30, "HHHHH");
    }
    s.replies("other", "sk-private", 100, 1, "NNN");
    s.replies("secret", "sk-private", 800, 30, "HHHHH");
    assert!(s.tick(1000).await.is_empty());
    assert!(s.tick(1030).await.is_empty());
}

#[tokio::test]
async fn baseline_precedes_window_is_global_and_counts_only_normal_replies() {
    let s = Site::new().await;
    let end = 700_000;
    let start = end - 600;
    s.replies("old", "m", start - 7 * 86400 - 1, 1, "NN");
    s.replies("other", "m", start - 2, 1, "HN");
    s.replies("other", "m", start, 1, "NNN");
    s.replies("one", "m", start, 60, "HHHHH");
    assert!(s.metrics.llm_held(end).await.unwrap().firing.is_empty());
    s.replies("other", "m", start - 3, 1, "N");
    assert_eq!(
        s.metrics.llm_held(end).await.unwrap().firing["one"]["held"],
        5
    );
    s.replies("one", "nonstreaming", start + 10, 60, "HH");
    assert!(s.metrics.llm_held(end).await.unwrap().firing.is_empty());
}

#[tokio::test]
async fn latest_names_merge_ids_and_models_are_ranked_after_baseline() {
    let s = Site::new().await;
    for (model, flags) in [("a", "HH"), ("b", "HHH"), ("c", "HHHH"), ("d", "H")] {
        s.replies("other", model, 10, 1, "NNN");
        s.replies("old", model, 800, 30, flags);
    }
    s.c.execute_batch("UPDATE llm_request_metrics SET subdomain=NULL WHERE service_ended_at=800;
        UPDATE llm_request_metrics SET subdomain='one' WHERE service_ended_at=890;
        UPDATE llm_request_metrics SET requested_model=actual_model,actual_model='' WHERE actual_model='c';").unwrap();
    s.replies("one", "a", 940, 1, "H");
    let result = s.metrics.llm_held(1000).await.unwrap();
    assert_eq!(result.firing.len(), 1);
    assert_eq!(result.firing["one"]["held"], 11);
    assert_eq!(result.firing["one"]["models"], json!(["c", "a", "b"]));
}

#[tokio::test]
async fn silence_restart_and_rename_never_prove_recovery() {
    let mut s = Site::new().await;
    s.open().await;
    let id = s.active().await.id;
    s.alerts = AlertStore::new(s.metrics.path().clone());
    assert!(s.tick(1060).await.is_empty());
    assert!(s.tick(1030 + 3 * 3600).await.is_empty());
    let waiting = s.active().await;
    assert_eq!(waiting.id, id);
    assert_eq!(waiting.details["evaluation"], "awaiting_traffic");
    assert_eq!(s.alerts.pending_in_app_events().await.unwrap().len(), 1);

    s.replies("one", "m", 20_000, 40, "NNNNNNNNNN");
    s.c.execute(
        "UPDATE llm_request_metrics SET subdomain='renamed' WHERE service_ended_at>=20000",
        [],
    )
    .unwrap();
    assert!(s.tick(1030 + 86400 - 1).await.is_empty());
    let closed = s.tick(1030 + 86400).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].incident_id, id);
    assert_eq!(closed[0].details["reason"], "no_long_replies");
    let event = s.metrics.events(1, true).await.unwrap().pop().unwrap();
    assert_eq!(event.details["reason"], "no_long_replies");
    let copy = event.copy.unwrap();
    assert_eq!(
        copy.summary_zh,
        "Share one 已经 24 小时没有长回复，不确定是否恢复。"
    );
    assert_eq!(
        copy.summary_en,
        "Share one has had no long replies for 24 hours, so we can't tell if it's fixed."
    );
    assert!(!copy.summary_zh.contains("已恢复") && !copy.summary_en.contains("streaming again"));
}

#[tokio::test]
async fn a_rename_cannot_erase_the_last_long_reply_under_the_old_name() {
    let s = Site::new().await;
    s.open().await;
    s.replies("one", "m", 2100, 1, "N");
    s.replies("one", "m", 1030 + 86400 - 10, 1, "N");
    s.c.execute(
        "UPDATE llm_request_metrics SET subdomain='new' WHERE service_ended_at>2100",
        [],
    )
    .unwrap();
    assert!(s.tick(1030 + 86400).await.is_empty());
    assert_eq!(s.active().await.details["evaluation"], "awaiting_traffic");
    assert_eq!(
        s.tick(2100 + 86400).await[0].details["reason"],
        "no_long_replies"
    );
}

#[tokio::test]
async fn only_the_last_ten_after_opening_can_start_five_uninterrupted_minutes() {
    let s = Site::new().await;
    s.open().await;
    s.replies("one", "m", 1030, 60, "NNNNNNNNNN");
    assert!(s.tick(1570).await.is_empty()); // First reply coincides with opening.
    assert_eq!(s.active().await.details["evaluation"], "awaiting_traffic");
    s.replies("one", "m", 1630, 1, "H");
    for now in [1630, 1660, 1690] {
        assert!(s.tick(now).await.is_empty());
    }
    assert_eq!(s.active().await.details["recoveryMinutes"], 5);
    s.replies("one", "m", 1700, 20, "HH");
    for now in (1720..=2020).step_by(30) {
        assert!(s.tick(now).await.is_empty());
    }
    assert_eq!(s.active().await.details["evaluation"], "awaiting_traffic");
    assert_eq!(s.alerts.pending_in_app_events().await.unwrap().len(), 1);

    // Ten replies spanning exactly five minutes, two held. Some completions
    // have left the trigger window by the time recovery is confirmed.
    s.replies("one", "m", 2021, 1, "HHNNNNNNN");
    assert!(s.tick(2320).await.is_empty());
    s.replies("one", "m", 2321, 1, "N");
    for now in (2321..=2591).step_by(30) {
        assert!(s.tick(now).await.is_empty());
    }
    let timeout = llm_held::load(&s.c, 2622, Instant::now());
    assert!(timeout.is_err());
    let unavailable = LlmMetricsSnapshot {
        held: timeout.ok(),
        ..Default::default()
    };
    assert!(
        target_alerts::tick(&s.alerts, 2621, &unavailable)
            .await
            .is_empty()
    );
    assert_eq!(s.active().await.details["evaluation"], "unavailable");
    for now in (2651..=2921).step_by(30) {
        assert!(s.tick(now).await.is_empty());
    }
    let closed = s.tick(2951).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].transition, "resolved");
    let copy = s
        .metrics
        .events(1, true)
        .await
        .unwrap()
        .pop()
        .unwrap()
        .copy
        .unwrap();
    assert_eq!(copy.summary_zh, "Share one 的长回复又能边写边出现了。");
    assert_eq!(
        copy.summary_en,
        "Long replies on Share one are streaming again."
    );
}

#[tokio::test]
async fn replies_bunched_inside_five_minutes_do_not_confirm_recovery() {
    let s = Site::new().await;
    s.open().await;
    s.replies("one", "m", 1500, 33, "NNNNNNNNNN");
    for now in (1800..=2100).step_by(30) {
        assert!(s.tick(now).await.is_empty());
    }
    assert_eq!(s.active().await.details["evaluation"], "awaiting_traffic");
}

#[tokio::test]
async fn continuous_replies_every_four_seconds_recover_once_in_ten_minutes() {
    let s = Site::new().await;
    s.replies("other", "m", 100, 1, "NNN");
    s.replies("one", "m", 434, 4, &"H".repeat(150)); // Through 1030.
    s.replies("one", "m", 1034, 4, &"N".repeat(166));
    assert!(s.tick(1000).await.is_empty());
    let opened = s.tick(1030).await;
    assert_eq!(opened.len(), 1);
    for now in (1064..1634).step_by(30) {
        assert!(s.tick(now).await.is_empty());
    }
    let closed = s.tick(1634).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].incident_id, opened[0].incident_id);
    assert_eq!(closed[0].transition, "resolved");
    let event = s.metrics.events(1, true).await.unwrap().pop().unwrap();
    assert_eq!(
        event.copy.unwrap().summary_zh,
        "Share one 的长回复又能边写边出现了。"
    );
    for now in [1664, 1694] {
        assert!(s.tick(now).await.is_empty());
    }
}

#[tokio::test]
async fn dense_recovery_counts_exactly_twenty_percent_but_not_twenty_one() {
    let s = Site::new().await;
    s.open().await;
    // Each five-minute span contains 100 replies. The next one displaces a held reply.
    s.replies("one", "m", 1100, 3, &"H".repeat(21));
    s.replies("one", "m", 1166, 3, &"N".repeat(80));
    assert!(s.tick(1400).await.is_empty());
    assert_eq!(s.active().await.details["evaluation"], "awaiting_traffic");
    assert!(s.tick(1403).await.is_empty());
    assert_eq!(s.active().await.details["evaluation"], "verifying_recovery");
}

#[tokio::test]
async fn replies_two_minutes_apart_still_need_ten_to_start_recovery() {
    let s = Site::new().await;
    s.open().await;
    s.replies("one", "m", 1150, 120, "NNNNNNNNNN");
    assert!(s.tick(2110).await.is_empty());
    assert_eq!(s.active().await.details["evaluation"], "awaiting_traffic");
    assert!(s.tick(2230).await.is_empty());
    assert_eq!(s.active().await.details["evaluation"], "verifying_recovery");
}

#[tokio::test]
async fn replies_before_opening_cannot_complete_the_five_minute_span() {
    let s = Site::new().await;
    s.open().await;
    s.replies("one", "m", 1040, 4, &"N".repeat(75)); // Only 296 seconds.
    assert!(s.tick(1360).await.is_empty());
    assert_eq!(s.active().await.details["evaluation"], "awaiting_traffic");
}

#[tokio::test]
async fn six_shares_fill_five_slots_by_count_then_promote_the_waiting_share() {
    let s = Site::new().await;
    s.replies("other", "m", 100, 1, "NNN");
    for i in 1..=6 {
        s.replies(&format!("s{i}"), "m", 800, 15, &"H".repeat(i + 4));
    }
    assert!(s.tick(1000).await.is_empty());
    let opened = s.tick(1030).await;
    assert_eq!(opened.len(), 5);
    for (index, t) in opened.iter().enumerate() {
        assert_eq!(t.details["share"], format!("s{}", 6 - index));
        assert_eq!(t.details["otherShares"], 5);
    }
    s.replies("s6", "m", 1040, 40, "NNNNNNNNNN");
    for i in 1..=5 {
        s.replies(&format!("s{i}"), "m", 1090, 60, "HHHHHHHHHH");
    }
    for now in (1040..1700).step_by(30) {
        assert!(s.tick(now).await.is_empty());
    }
    let changes = s.tick(1700).await;
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].incident_id, opened[0].incident_id);
    assert_eq!(changes[0].transition, "resolved");
    assert_eq!(changes[1].details["share"], "s1");
    assert_eq!(changes[1].details["otherShares"], 4);
}

#[tokio::test]
async fn snapshot_counts_raw_long_replies_with_the_same_share_and_model_filters() {
    let s = Site::new().await;
    let end = chrono::Utc::now().timestamp();
    s.replies("one", "a", end - 100, 10, "HNH");
    s.replies("one", "b", end - 60, 10, "NN");
    s.replies("two", "a", end - 30, 10, "HHHH"); // Last completion outside.
    s.c.execute_batch("UPDATE llm_request_metrics SET requested_model='b',actual_model=NULL WHERE actual_model='b'").unwrap();
    for (share, model, long, held) in [
        (None, None, 8, 5),
        (Some("one"), None, 5, 2),
        (None, Some("a"), 6, 5),
        (Some("one"), Some("b"), 2, 0),
        (Some("two"), Some("a"), 3, 3),
        (Some("absent"), None, 0, 0),
    ] {
        let snap = s
            .metrics
            .llm_snapshot_filtered(
                7 * 86400,
                Some(end),
                share.map(str::to_owned),
                model.map(str::to_owned),
            )
            .await
            .unwrap();
        assert_eq!(snap.service.succeeded, long);
        assert_eq!(json!(snap)["longReplies"], long);
        assert_eq!(json!(snap)["heldReplies"], held);
    }
}

#[tokio::test]
async fn both_queries_seek_by_completion_time_and_only_the_baseline_reads_history() {
    let s = Site::new().await;
    for sql in [llm_held::REPLIES, llm_held::BASELINE] {
        let plan =
            s.c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(params![400, 1000, 400], |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("\n");
        assert!(
            plan.contains("SEARCH") && plan.contains("idx_llm_service_time"),
            "{plan}"
        );
        assert!(!plan.contains("SCAN llm_request_metrics"), "{plan}");
    }
    assert!(llm_held::BASELINE.contains("LIMIT 3"));
}

#[tokio::test]
async fn older_readers_can_load_an_unregistered_warning_without_a_schema_change() {
    let s = Site::new().await;
    s.open().await;
    // Simulate a reader whose kind catalog predates the warning.
    s.c.execute("UPDATE alert_incidents SET kind='unknown_llm_warning'", [])
        .unwrap();
    let reader = AlertStore::new(s.metrics.path().clone());
    let row = reader.list_incidents(1, true).await.unwrap().pop().unwrap();
    assert_eq!(row.title, "Replies arrive all at once");
    assert_eq!(reader.pending_in_app_events().await.unwrap().len(), 1);
}
