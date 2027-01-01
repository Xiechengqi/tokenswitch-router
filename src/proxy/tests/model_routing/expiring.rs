use super::*;
use crate::models::ModelRouteStrategy::{self, *};
use serde_json::json;

type Log = Arc<StdMutex<Vec<String>>>;

async fn observe(f: &QueueFixture, b_used: u8) -> Log {
    let mut c = f.state.store.conn.lock().await;
    let now = Utc::now();
    for (index, days, used) in [(0, 20, 10), (2, 10, b_used)] {
        let runtimes = json!({"codex":{"app":"codex","kind":"codex_oauth","quota":{
            "status":"ok","queriedAt":now.timestamp_millis(),
            "tiers":[{"label":"weekly","utilization":used,"resetsAt":now+chrono::Duration::days(days)}]
        }}});
        c.execute("UPDATE shares SET app_runtimes_json=?1,bindings_json='{\"codex\":\"fixture-provider\"}' WHERE share_id=?2",
            crate::db::params![runtimes.to_string(),format!("queue-{index}")]).unwrap();
    }
    c.query_log.get_or_insert_with(Default::default).clone()
}

fn reads(log: &Log) -> usize {
    log.lock()
        .unwrap()
        .iter()
        .filter(|sql| sql.contains("/* route expiry */"))
        .count()
}

async fn save(f: &QueueFixture, revision: u64, strategy: ModelRouteStrategy, candidates: &[usize]) {
    let p = f
        .state
        .store
        .replace_user_model_routing(
            &f.config,
            "owner@example.com",
            revision,
            vec![UserModelRouteInput {
                strategy,
                app_type: "codex".into(),
                requested_model: "*".into(),
                target_share_id: "queue-0".into(),
                candidates: candidates.iter().map(|i| format!("queue-{i}")).collect(),
            }],
            &HashSet::new(),
        )
        .await
        .unwrap();
    assert_eq!(p.routes[0].id, f.route_id);
    assert_eq!(p.revision, revision + 1);
}

async fn send(f: &QueueFixture, session: Option<&str>) -> Vec<usize> {
    assert_eq!(f.request_in_session(session).await.status(), StatusCode::OK);
    f.take_seen().into_iter().map(|(i, ..)| i).collect()
}

// Saved order A (20 days), C (no data), B (10 days).
#[tokio::test]
async fn expiring_fails_over_in_expiry_order() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::BAD_GATEWAY;
    statuses[2] = StatusCode::BAD_GATEWAY;
    let f = QueueFixture::new([true; 6], statuses).await;
    observe(&f, 20).await;
    save(&f, 1, Expiring, &[1, 2]).await;
    assert_eq!(send(&f, Some("new")).await, [2, 0, 1]);
}

#[tokio::test]
async fn expiring_keeps_pins_skips_breakers_and_refreshes_on_edit() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let log = observe(&f, 20).await;
    assert_eq!(send(&f, Some("warm")).await, [0]);
    save(&f, 1, Expiring, &[1, 2]).await;
    assert_eq!(send(&f, Some("warm")).await, [0]);
    assert_eq!(reads(&log), 0);
    assert_eq!(send(&f, Some("new")).await, [2]);
    assert_eq!(send(&f, None).await, [2]);
    assert_eq!(send(&f, None).await, [2]);
    f.open(2);
    assert_eq!(send(&f, None).await, [0]);
    assert_eq!(reads(&log), 1);
    f.end_cooldown(2);
    observe(&f, 95).await;
    save(&f, 2, Expiring, &[2, 1]).await;
    assert_eq!(send(&f, None).await, [0]);
    assert_eq!(reads(&log), 2);
}

#[tokio::test]
async fn expiring_does_not_query_for_other_strategies_or_one_target() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let log = observe(&f, 20).await;
    assert_eq!(send(&f, None).await, [0]);
    assert_eq!(send(&f, None).await, [0]);
    save(&f, 1, Balanced, &[1, 2]).await;
    assert_eq!(send(&f, None).await, [0]);
    assert_eq!(send(&f, None).await, [1]);
    save(&f, 2, Expiring, &[]).await;
    assert_eq!(send(&f, None).await, [0]);
    assert_eq!(reads(&log), 0);
}

#[tokio::test]
async fn expiring_reader_failure_and_timeout_use_saved_order() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let log = observe(&f, 20).await;
    save(&f, 1, Expiring, &[1, 2]).await;
    let db = &f.state.store.conn;
    let permits = db
        .readers
        .acquire_many(db.readers.available_permits() as u32)
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(2), send(&f, None))
        .await
        .unwrap();
    assert_eq!(reply, [0]);
    drop(permits);
    db.lock().await.local_path = None;
    assert_eq!(send(&f, None).await, [0]);
    assert_eq!(reads(&log), 0);
}
