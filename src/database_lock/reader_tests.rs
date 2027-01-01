use super::*;
use crate::store::AppStore;
use futures_util::poll;
use std::sync::atomic::Ordering;
use tokio::sync::oneshot;
use tokio::time::{advance, timeout};

fn number(c: &Connection, sql: &str) -> Result<i64, AppError> {
    Ok(c.query_row(sql, [], |r| r.get(0))?)
}

fn probe(c: &Connection) -> Result<(), AppError> {
    assert!(!c.is_autocommit());
    number(c, "SELECT count(*) FROM sqlite_schema")?;
    Ok(())
}

fn assert_pool(store: &AppStore, opens: usize, idle: usize) {
    assert_eq!(store.conn.reader_opens.load(Ordering::Relaxed), opens);
    let readers = store.conn.idle_readers.lock().unwrap();
    assert_eq!(readers.len(), idle);
    assert!(readers.iter().all(|r| r.conn.is_autocommit()));
}

#[tokio::test(start_paused = true)]
async fn consecutive_reads_reuse_only_the_handle_and_expire_after_a_minute() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    for n in 0..100 {
        store.conn.lock().await.query_log = (n == 1).then(|| log.clone());
        let value = store
            .read(move |c| {
                probe(c)?;
                c.page_value("same key", || Ok(n))
            })
            .await
            .unwrap();
        assert_eq!(value, n);
    }
    assert_eq!(log.lock().unwrap().len(), 1);
    assert_pool(&store, 1, 1);
    advance(Duration::from_secs(59)).await;
    store.read(probe).await.unwrap();
    assert_pool(&store, 1, 1);
    advance(Duration::from_secs(60)).await;
    store.read(probe).await.unwrap();
    assert_pool(&store, 2, 1);
}

#[tokio::test]
async fn fifth_read_waits_even_when_an_active_caller_is_cancelled() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let mut active = Vec::new();
    for _ in 0..4 {
        let (entered, started) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        let mut read = Box::pin(store.read(move |c| {
            probe(c)?;
            entered.send(()).unwrap();
            let _ = wait.blocking_recv();
            Ok(())
        }));
        assert!(poll!(&mut read).is_pending());
        timeout(Duration::from_secs(5), started)
            .await
            .unwrap()
            .unwrap();
        active.push((read, release));
    }
    assert_pool(&store, 4, 0);
    let mut fifth = Box::pin(store.read(probe));
    assert!(poll!(&mut fifth).is_pending());
    let (cancelled, release) = active.pop().unwrap();
    drop(cancelled);
    assert_eq!(store.conn.readers.available_permits(), 0);
    assert!(poll!(&mut fifth).is_pending());
    release.send(()).unwrap();
    timeout(Duration::from_secs(5), fifth)
        .await
        .unwrap()
        .unwrap();
    assert_pool(&store, 4, 1);
    for (read, release) in active {
        release.send(()).unwrap();
        read.await.unwrap();
    }
    assert_pool(&store, 4, 4);
}

#[tokio::test]
async fn business_error_rolls_back_but_panic_and_driver_errors_discard_the_reader() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let error = store
        .read::<()>(|c| {
            probe(c)?;
            Err(AppError::NotFound("fixture".into()))
        })
        .await;
    assert!(matches!(error, Err(AppError::NotFound(_))));
    assert_pool(&store, 1, 1);
    store.read(probe).await.unwrap();
    assert_pool(&store, 1, 1);

    assert!(store.read::<()>(|_| panic!("fixture")).await.is_err());
    assert_pool(&store, 1, 0);
    store.read(probe).await.unwrap();
    assert_pool(&store, 2, 1);
    store
        .read(|c| {
            let mut statement = c.prepare("SELECT * FROM missing_pool_table")?;
            assert!(statement.query_map([], |_| Ok(())).is_err());
            Ok(())
        })
        .await
        .unwrap();
    assert_pool(&store, 2, 0);

    // Force COMMIT to fail while SQLite already reports autocommit.
    let result = store
        .read(|c| {
            c.execute_batch("ROLLBACK")?;
            Ok(())
        })
        .await;
    assert!(result.is_err());
    assert_pool(&store, 3, 0);
    store.read(probe).await.unwrap();
    assert_pool(&store, 4, 1);
}

#[tokio::test]
async fn fresh_snapshots_see_commits_and_schema_changes_and_release_the_wal() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let writer = store.conn.lock().await;
    writer
        .execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE pool_probe(n INTEGER);
        INSERT INTO pool_probe VALUES (1)",
        )
        .unwrap();
    let value = |c: &Connection| number(c, "SELECT n FROM pool_probe");
    assert_eq!(store.read(value).await.unwrap(), 1);
    writer
        .execute_batch("BEGIN; UPDATE pool_probe SET n=2; COMMIT")
        .unwrap();
    assert_eq!(store.read(value).await.unwrap(), 2);
    writer
        .execute_batch("ALTER TABLE pool_probe ADD COLUMN extra INTEGER DEFAULT 3")
        .unwrap();
    let sum = store
        .read(|c| number(c, "SELECT n+extra FROM pool_probe"))
        .await
        .unwrap();
    assert_eq!(sum, 5);
    assert_pool(&store, 1, 1);
    assert_eq!(
        number(&writer, "PRAGMA wal_checkpoint(TRUNCATE)").unwrap(),
        0
    );

    use rusqlite::{
        OpenFlags,
        backup::{Backup, StepResult},
    };
    let source = rusqlite::Connection::open_with_flags(
        writer.local_path.as_deref().unwrap(),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut copy = rusqlite::Connection::open_in_memory().unwrap();
    let backup = Backup::new(&source, &mut copy).unwrap();
    assert_eq!(backup.step(-1).unwrap(), StepResult::Done);
}

#[cfg(unix)]
#[tokio::test]
async fn replacing_the_file_or_the_writer_invalidates_idle_handles_at_the_same_path() {
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let path = dir.path().join("main.db");
    let replacement = dir.path().join("new.db");
    let mut store = AppStore::new_in_memory_for_tests().unwrap();
    store.conn = Arc::new(DatabaseLock::new(Connection::open(&path).unwrap()));
    let version = |c: &Connection| number(c, "PRAGMA user_version");
    assert_eq!(store.read(version).await.unwrap(), 0);
    Connection::open(&replacement)
        .unwrap()
        .pragma_update(None, "user_version", 7)
        .unwrap();
    std::fs::rename(replacement, &path).unwrap();
    assert_eq!(store.read(version).await.unwrap(), 7);
    assert_pool(&store, 2, 1);

    *store.conn.lock().await = Connection::open(&path).unwrap();
    let _writer = store.conn.lock().await;
    assert_eq!(store.read(version).await.unwrap(), 7);
    assert_pool(&store, 3, 1);
}
