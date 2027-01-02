use std::fs;

use super::*;
use crate::alerting::store::AlertStore;
use crate::metrics::{models::MetricEvent, store::MetricsStore};
use crate::test_support::TestDirectory;

fn event(timestamp: i64) -> MetricEvent {
    MetricEvent {
        id: None,
        timestamp,
        severity: "info".into(),
        kind: "test".into(),
        message: "sample".into(),
        copy: None,
        details: serde_json::Value::Null,
    }
}

fn counts(pool: &Pool) -> (usize, usize) {
    let state = pool.file.state.lock().unwrap();
    assert_eq!(state.active, 0);
    (state.opens, state.idle.iter().flatten().count())
}

fn number(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn consecutive_metrics_jobs_reuse_one_connection_and_reset_read_settings() {
    let dir = TestDirectory::new().unwrap();
    let store = MetricsStore::new(dir.path().join("metrics.db"), 7);
    for i in 1..=100 {
        store.insert_event(event(i)).await.unwrap();
        assert_eq!(store.events(1, false).await.unwrap()[0].timestamp, i);
    }
    store
        .timed_read(Duration::from_secs(5), |c| {
            c.busy_timeout(Duration::from_millis(200))?;
            c.pragma_update(None, "query_only", true)
        })
        .await
        .unwrap();
    store.insert_event(event(101)).await.unwrap();
    store
        .routes(|c| {
            assert_eq!(number(c, "PRAGMA busy_timeout"), 5000);
            assert_eq!(number(c, "PRAGMA synchronous"), 1);
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(counts(&store.pool), (1, 1));
}

#[tokio::test]
async fn overlapping_jobs_keep_one_idle_connection_per_schema_and_isolate_foreign_keys() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join("shared.db");
    let metrics = MetricsStore::new(path.clone(), 7);
    let alerts = AlertStore::new(path.clone());
    alerts.init().await.unwrap();
    metrics.init().await.unwrap();
    let alert_pool = Pool::new(path, Schema::Alerts);
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let mut jobs = Vec::new();
    for i in 0..8 {
        let barrier = barrier.clone();
        let alert = i % 2 == 0;
        jobs.push(run(
            if alert { &alert_pool } else { &metrics.pool },
            move |c| {
                barrier.wait();
                assert_eq!(number(c, "PRAGMA foreign_keys"), i64::from(alert));
                assert_eq!(number(c, "PRAGMA synchronous"), if alert { 2 } else { 1 });
                Ok(())
            },
        ));
    }
    for job in jobs {
        job.await.unwrap().unwrap();
    }
    assert_eq!(counts(&metrics.pool), (8, 2));
    let err = run(&alert_pool, |c| {
        c.execute(
            "INSERT INTO alert_transitions(id,incident_id,transition,severity,message,occurred_at)
                   VALUES('t','missing','firing','warning','x',1)",
            [],
        )
        .map_err(metrics_error)
    })
    .await
    .unwrap()
    .unwrap_err();
    assert!(err.to_string().contains("FOREIGN KEY"));
    assert_eq!(counts(&metrics.pool), (8, 1));
    assert_eq!(number(&metrics.open().unwrap(), "PRAGMA foreign_keys"), 0);
}

#[tokio::test]
async fn failed_panicking_and_unfinished_jobs_never_return_a_connection() {
    let dir = TestDirectory::new().unwrap();
    let store = MetricsStore::new(dir.path().join("jobs.db"), 7);
    let pool = &store.pool;
    let error = store
        .routes(|c| {
            let tx = c.transaction()?;
            tx.execute("INSERT INTO missing VALUES(1)", [])
        })
        .await;
    assert!(error.is_err());
    assert_eq!(counts(pool), (1, 0));
    assert!(
        run::<()>(pool, |_| panic!("failed job"))
            .await
            .unwrap_err()
            .is_panic()
    );
    assert_eq!(counts(pool), (2, 0));
    store
        .routes(|c| c.execute_batch("BEGIN IMMEDIATE"))
        .await
        .unwrap();
    assert_eq!(counts(pool), (3, 0));
    store.insert_event(event(1)).await.unwrap();
    assert_eq!(counts(pool), (4, 1));
}

#[tokio::test]
async fn deleted_and_replaced_files_restart_both_schemas_without_replaying_the_old_wal() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join("metrics.db");
    let metrics = MetricsStore::new(path.clone(), 7);
    let alerts = AlertStore::new(path.clone());
    alerts.init().await.unwrap();
    metrics.insert_event(event(1)).await.unwrap();
    fs::remove_file(&path).unwrap();
    assert!(metrics.events(1, false).await.unwrap().is_empty());
    assert!(alerts.list_deliveries(1).await.unwrap().is_empty());
    metrics.insert_event(event(2)).await.unwrap();

    let new = dir.path().join("new.db");
    MetricsStore::new(new.clone(), 7)
        .insert_event(event(3))
        .await
        .unwrap();
    fs::rename(new, path).unwrap();
    assert!(alerts.list_deliveries(1).await.unwrap().is_empty());
    let value = metrics
        .routes(|c| Ok(number(c, "SELECT sum(timestamp) FROM metric_events")))
        .await
        .unwrap();
    assert_eq!(value, 3);
}

#[tokio::test]
async fn wal_is_reused_and_automatically_checkpointed_after_a_reader_finishes() {
    let dir = TestDirectory::new().unwrap();
    let wal = dir.path().join("metrics.db-wal");
    let store = MetricsStore::new(dir.path().join("metrics.db"), 7);
    store.init().await.unwrap();
    let reader = store.open().unwrap();
    reader
        .execute_batch("BEGIN; SELECT * FROM metric_events")
        .unwrap();
    for i in 0..500 {
        store.insert_event(event(i)).await.unwrap();
    }
    assert_eq!(number(&reader, "SELECT count(*) FROM metric_events"), 0);
    drop(reader);
    for i in 500..1000 {
        store.insert_event(event(i)).await.unwrap();
    }
    // Each insert modifies the table, sqlite_sequence and the time index.
    // Without a reset, all 3000+ frames would still be in the live log.
    store
        .routes(|c| {
            assert_eq!(number(c, "PRAGMA wal_autocheckpoint"), 1000);
            let frames: i64 = c.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| r.get(1))?;
            assert!((1..1100).contains(&frames));
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(counts(&store.pool), (2, 1));
    assert!(wal.exists());
    drop(store);
    assert!(!wal.exists());
}

#[test]
fn write_jobs_do_not_expire_prepared_statements_on_checkout() {
    let dir = TestDirectory::new().unwrap();
    let pool = Pool::new(dir.path().join("metrics.db"), Schema::Metrics);
    for n in 1..=2 {
        let c = pool.clone().open().unwrap();
        let mut stmt = c
            .prepare_cached("SELECT cleared_through FROM metrics_projection_state")
            .unwrap();
        stmt.query_row([], |_| Ok(())).unwrap();
        assert_eq!(stmt.get_status(rusqlite::StatementStatus::Run), n);
        assert_eq!(stmt.get_status(rusqlite::StatementStatus::RePrepare), 0);
    }
}
