use super::*;
use futures_util::poll;
use std::sync::Arc;
use tokio::time::{advance, timeout};

fn database() -> DatabaseLock {
    DatabaseLock::new(Connection::open_in_memory().unwrap())
}

const PROBE: Site = ("src/database_watch.rs", 1);

#[tokio::test(start_paused = true)]
async fn locations_are_the_call_sites_and_only_polled_waiters_count() {
    let db = database();
    assert!(db.snapshot().is_none());
    let first = line!() + 1;
    let busy = db.lock().await;
    assert_eq!(db.blocker(PROBE).unwrap().site, (file!(), first));
    let never_polled = db.lock();
    assert!(db.try_lock().is_err());
    assert!(db.stats().waiters.is_empty());
    drop(busy);
    assert!(db.blocker(PROBE).is_none());
    drop(never_polled);
    let second = line!() + 1;
    let guard = db.try_lock().unwrap();
    assert_eq!(db.blocker(PROBE).unwrap().site, (file!(), second));
    drop(guard);
    let rows = db.snapshot().unwrap().top;
    assert_eq!(rows.len(), 2);
    for line in [first, second] {
        assert!(
            rows.iter()
                .any(|r| r.location == format!("{}:{line}", file!()) && r.count == 1)
        );
    }
}

#[test]
fn blocking_works_without_a_runtime_and_unlocks_before_accounting() {
    let db = database();
    let line = line!() + 1;
    let busy = db.blocking_lock();
    assert_eq!(db.blocker(PROBE).unwrap().site, (file!(), line));
    std::thread::scope(|scope| {
        // Drop must be able to pass the connection on while stats is locked.
        let stats = db.stats();
        scope.spawn(move || drop(busy));
        let _next = db.inner.blocking_lock();
        assert!(stats.minutes.is_empty());
    });
    assert_eq!(
        db.snapshot().unwrap().top[0].location,
        format!("{}:{line}", file!())
    );
}

#[tokio::test(start_paused = true)]
async fn blocking_worker_reports_its_caller_and_async_context_still_panics() {
    let db = Arc::new(database());
    let worker = db.clone();
    tokio::task::spawn_blocking(move || {
        let line = line!() + 1;
        let _guard = worker.blocking_lock();
        assert_eq!(worker.blocker(PROBE).unwrap().site, (file!(), line));
        assert!(worker.stats().waiters.is_empty());
    })
    .await
    .unwrap();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| db.blocking_lock())).is_err());
    assert!(db.try_lock().is_ok());
}

#[test]
fn unwinding_through_a_poisoned_stats_lock_still_releases_and_records() {
    let db = database();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = db.blocking_lock();
        let _stats = db.stats();
        panic!("fixture");
    }));
    assert!(panic.is_err());
    assert!(db.stats.is_poisoned());
    assert_eq!(db.snapshot().unwrap().top[0].count, 1);
    assert!(db.try_lock().is_ok());
}

#[tokio::test(start_paused = true)]
async fn fifo_wait_integral_and_idle_handoff() {
    let db = database();
    let busy = db.lock().await;
    let first_line = line!() + 1;
    let mut first = pin!(db.lock());
    assert!(poll!(&mut first).is_pending());
    advance(Duration::from_secs(4)).await;
    let mut second = pin!(db.lock());
    assert!(poll!(&mut second).is_pending());
    assert!(poll!(&mut first).is_pending());
    advance(Duration::from_secs(6)).await;
    drop(busy);
    advance(Duration::from_secs(30)).await;
    let blocker = db.blocker(PROBE).unwrap();
    assert_eq!(blocker.site, (file!(), first_line));
    assert_eq!((blocker.state, blocker.secs), ("waiting", 40));
    assert!(poll!(&mut second).is_pending());
    assert!(db.try_lock().is_err());
    let guard = first.await;
    assert!(poll!(&mut second).is_pending());
    advance(Duration::from_secs(1)).await;
    drop(guard);
    drop(second.await);
    let data = db.snapshot().unwrap();
    assert_eq!((data.held_ms, data.waited_ms), (11_000, 17_000));
    assert_eq!(data.top[0].waited_ms, 16_000);
    assert_eq!(data.top[1].waited_ms, 1_000);
    assert_eq!(data.top[2].waited_ms, 0);
    assert_eq!(data.busy_ratio, 11.0 / 41.0);
    assert!(db.blocker(PROBE).is_none());
}

#[tokio::test(start_paused = true)]
async fn cancellation_removes_the_waiter_and_stops_its_clock() {
    let db = database();
    let busy = db.lock().await;
    let mut cancelled = Box::pin(db.lock());
    assert!(poll!(&mut cancelled).is_pending());
    let next_line = line!() + 1;
    let mut next = Box::pin(db.lock());
    assert!(poll!(&mut next).is_pending());
    advance(Duration::from_secs(2)).await;
    drop(cancelled);
    advance(Duration::from_secs(3)).await;
    drop(busy);
    let head = db.blocker(PROBE).unwrap();
    assert_eq!(head.site, (file!(), next_line));
    assert_eq!(db.snapshot().unwrap().waited_ms, 7_000);
    assert!(db.blocker(head.site).is_none());
    drop(next);
    assert!(db.blocker(PROBE).is_none());

    let _guard = db.lock().await;
    tokio::select! {
        biased;
        _ = db.lock() => panic!("busy"),
        _ = std::future::ready(()) => {}
    }
    assert!(db.stats().waiters.is_empty());
    assert!(timeout(Duration::from_secs(1), db.lock()).await.is_err());
    assert!(db.stats().waiters.is_empty());
}

#[tokio::test(start_paused = true)]
async fn merges_minutes_then_expires_whole_buckets_even_when_idle() {
    let db = database();
    for (pause, secs) in [(0, 2), (0, 1), (57, 3)] {
        advance(Duration::from_secs(pause)).await;
        let _guard = db.lock().await;
        advance(Duration::from_secs(secs)).await;
    }
    let data = db.snapshot().unwrap();
    let row = &data.top[0];
    assert_eq!((row.count, row.held_ms, row.max_ms), (3, 6000, 3000));
    assert_eq!(row.max_at - data.since, 60);
    assert_eq!(data.window_secs, 63);
    advance(Duration::from_secs(3600 - 63)).await;
    let data = db.snapshot().unwrap();
    assert_eq!(data.window_secs, 3600);
    assert_eq!((data.top[0].count, data.held_ms), (1, 3000));
    advance(Duration::from_secs(60)).await;
    assert!(db.snapshot().is_none());
}

#[tokio::test(start_paused = true)]
async fn totals_include_sites_outside_the_top_ten() {
    let db = database();
    for line in 1..=11 {
        let _guard = db.acquired(db.inner.try_lock().unwrap(), (file!(), line), None);
        advance(Duration::from_millis(line as u64)).await;
    }
    let data = db.snapshot().unwrap();
    assert_eq!(data.held_ms, 66);
    assert_eq!(data.top.len(), 10);
    assert_eq!(data.top[0].held_ms, 11);
    assert_eq!(data.top[9].held_ms, 2);
}

#[tokio::test(start_paused = true)]
async fn slow_warnings_are_per_site_and_report_suppressed_holds() {
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let db = database();
    let log = Log::default();
    let writer = log.clone();
    let _capture = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );
    for ms in [999, 1000, 1000, 1000, 58000] {
        let _guard = db.lock().await;
        advance(Duration::from_millis(ms)).await;
    }
    let guard = db.try_lock().unwrap();
    advance(Duration::from_secs(1)).await;
    drop(guard);
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert_eq!(text.matches("slow main database lock").count(), 3);
    assert_eq!(text.matches("suppressed=2").count(), 1);
    assert_eq!(text.matches("held_ms=1000").count(), 2);
    assert!(text.contains("waited_ms=0"));
    assert!(text.contains(file!()));
    assert_eq!(db.snapshot().unwrap().top[0].count, 5);
}

#[tokio::test(start_paused = true)]
async fn the_longest_wait_counts_every_caller_and_expires() {
    let db = database();
    let busy = db.lock().await;
    assert!(
        timeout(Duration::from_secs(7), db.lock()).await.is_err(),
        "given up while the connection is held"
    );
    assert_eq!(db.longest_wait(), Duration::from_secs(7));
    let mut next = pin!(db.lock());
    assert!(poll!(&mut next).is_pending());
    advance(Duration::from_secs(2)).await;
    drop(busy);
    drop(next.await);
    drop(db.lock().await);
    assert_eq!(db.longest_wait(), Duration::from_secs(7));
    // A reader still holding the old minute cannot change what is recorded.
    let held = db.last_hour(db.origin.elapsed());
    drop(db.lock().await);
    assert_eq!(held[0].sites.values().map(|t| t.count).sum::<u64>(), 3);
    assert_eq!(
        db.snapshot()
            .unwrap()
            .top
            .iter()
            .map(|row| row.count)
            .sum::<u64>(),
        4
    );
    advance(Duration::from_secs(3600)).await;
    assert_eq!(db.longest_wait(), Duration::ZERO);
}
