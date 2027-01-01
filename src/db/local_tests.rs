use super::*;
use std::time::Duration;

const CREATE: &str = "CREATE TABLE items (id INTEGER PRIMARY KEY)";
const INSERT: &str = "INSERT INTO items VALUES (?1)";

fn count(c: &Connection) -> Result<i64> {
    c.query_row("SELECT count(*) FROM items", [], |row| row.get(0))
}

fn exercise_local_connection() -> Result<()> {
    let caller = thread::current().id();
    let polled_on = blocking(|| {
        blocking(|| {
            database_runtime().run(ConnectionMode::Local, async { Ok(thread::current().id()) })
        })
    })?;
    assert_eq!(polled_on, caller);

    let c = Connection::open_in_memory()?;
    c.execute_batch(CREATE)?;
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(INSERT, params![1])?;
    tx.commit()?;
    {
        let tx = c.transaction()?;
        // The original handle participates in the same transaction.
        c.execute(INSERT, params![2])?;
        assert_eq!(count(&tx)?, 2);
    }
    assert!(c.is_autocommit());
    assert_eq!(count(&c)?, 1);
    Ok(())
}

#[test]
fn local_readers_have_a_separate_smaller_page_cache() {
    let c = crate::test_support::database().unwrap();
    let reader = c.open_reader().unwrap();
    let cache = |c: &Connection| {
        c.query_row("PRAGMA cache_size", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(cache(&reader), -8192);
    assert_eq!(cache(&c), -32768);
}

#[test]
fn local_on_plain_thread() -> Result<()> {
    exercise_local_connection()
}

#[tokio::test(flavor = "current_thread")]
async fn local_on_current_thread_runtime() -> Result<()> {
    exercise_local_connection()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn local_on_worker_and_blocking_pool() -> Result<()> {
    tokio::spawn(async { exercise_local_connection() })
        .await
        .unwrap()?;
    tokio::task::spawn_blocking(exercise_local_connection)
        .await
        .unwrap()
}

#[test]
fn pending_local_future_can_wake_before_park() -> Result<()> {
    let mut first = true;
    database_runtime().run(
        ConnectionMode::Local,
        std::future::poll_fn(move |cx| {
            if std::mem::take(&mut first) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(Ok(()))
            }
        }),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn busy_writer_releases_the_only_worker_for_commit() -> Result<()> {
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let path = dir.path().join("busy.db");
    let holder = Connection::open(&path)?;
    holder.pragma_update(None, "journal_mode", "WAL")?;
    holder.execute_batch(CREATE)?;
    let contender = Connection::open(&path)?;
    contender.pragma_update(None, "busy_timeout", 5_000_i64)?;

    // Both tasks must run on the worker. The test's block_on thread could
    // otherwise release the lock even if the worker was stuck in SQLite.
    tokio::spawn(async move {
        let tx = holder.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(INSERT, params![1])?;
        let (start, started) = tokio::sync::oneshot::channel();
        let waiting = tokio::spawn(async move {
            start.send(()).unwrap();
            contender.execute(INSERT, params![2])
        });
        started.await.unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(!waiting.is_finished());
        tx.commit()?;
        assert_eq!(waiting.await.unwrap()?, 1);
        assert_eq!(count(&holder)?, 2);
        Ok(())
    })
    .await
    .unwrap()
}

#[test]
fn local_future_panic_rolls_back_during_unwind() -> Result<()> {
    let c = Connection::open_in_memory()?;
    c.execute_batch(CREATE)?;
    let handle = c.clone();
    let result: Result<()> = database_runtime().run(ConnectionMode::Local, async move {
        let tx = handle.transaction()?;
        tx.execute(INSERT, params![1])?;
        panic!("inside local database future");
    });
    assert!(matches!(result, Err(Error::Runtime(message))
        if message == "database task stopped: receiving on a closed channel"));
    assert!(c.is_autocommit());
    assert_eq!(count(&c)?, 0);
    c.execute(INSERT, params![1])?;
    assert_eq!(count(&c)?, 1);
    Ok(())
}

#[test]
fn failed_commit_preserves_database_error_and_rolls_back() -> Result<()> {
    let c = Connection::open_in_memory()?;
    c.execute_batch(
        "PRAGMA foreign_keys=ON;
        CREATE TABLE parents (id INTEGER PRIMARY KEY);
        CREATE TABLE items (id INTEGER REFERENCES parents(id) DEFERRABLE INITIALLY DEFERRED);",
    )?;
    let tx = c.transaction()?;
    tx.execute(INSERT, params![1])?;
    assert!(matches!(
        tx.commit(),
        Err(Error::Database(libsql::Error::SqliteFailure(..)))
    ));
    assert!(c.is_autocommit());
    assert_eq!(count(&c)?, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_clones_read_their_own_writes() -> Result<()> {
    let c = Connection::open_in_memory()?;
    c.execute_batch(CREATE)?;
    let start = Arc::new(tokio::sync::Barrier::new(32));
    let mut tasks = tokio::task::JoinSet::new();
    for id in 1..=32_i64 {
        let c = c.clone();
        let start = start.clone();
        tasks.spawn(async move {
            start.wait().await;
            c.execute(INSERT, params![id])?;
            let found: i64 =
                c.query_row("SELECT id FROM items WHERE id=?1", params![id], |row| {
                    row.get(0)
                })?;
            assert_eq!(found, id);
            Ok::<_, Error>(())
        });
    }
    while let Some(task) = tasks.join_next().await {
        task.unwrap()?;
    }
    assert_eq!(count(&c)?, 32);
    Ok(())
}
