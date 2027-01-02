//! Tokio owns the writer queue, reader permits, wakeups and cancellation.
use std::collections::HashMap;
use std::future::poll_fn;
use std::ops::{Deref, DerefMut};
use std::panic::Location;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use hashlink::LinkedHashMap;
use serde::Serialize;
use tokio::sync::{Mutex as AsyncMutex, MutexGuard as AsyncGuard, TryLockError};
use tokio::time::Instant;

use crate::db::Connection;
use crate::error::AppError;

type Site = (&'static str, u32);
const MINUTES: u64 = 60;
const HOUR: Duration = Duration::from_secs(3600);
const MAX_READERS: usize = 4;
const READER_IDLE: Duration = Duration::from_secs(60);

fn site(here: &Location<'static>) -> Site {
    (here.file(), here.line())
}

pub(crate) struct DatabaseLock {
    // Drop idle handles before the writer's final close and WAL checkpoint.
    idle_readers: Mutex<Vec<IdleReader>>,
    inner: AsyncMutex<Connection>,
    // Only used to open independent handles. Never query this clone of the writer.
    reader_source: Mutex<Option<Connection>>,
    #[cfg(test)]
    reader_opens: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) reader_wait: tokio::sync::Notify,
    pub(crate) readers: Arc<tokio::sync::Semaphore>,
    origin: Instant,
    started_at: i64,
    stats: Mutex<Stats>,
}

#[cfg(unix)]
pub(crate) type FileId = (u64, u64);
#[cfg(not(unix))]
pub(crate) type FileId = std::time::SystemTime;

pub(crate) fn file_id(meta: &std::fs::Metadata) -> Option<FileId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    meta.created().ok()
}

struct IdleReader {
    conn: Connection,
    file: Option<FileId>,
    since: Instant,
}

pub(crate) struct ReaderGuard<'a> {
    db: &'a DatabaseLock,
    reader: Option<IdleReader>,
}

impl Deref for ReaderGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.reader.as_ref().unwrap().conn
    }
}

impl Drop for ReaderGuard<'_> {
    fn drop(&mut self) {
        let mut reader = self.reader.take().unwrap();
        if std::thread::panicking() || reader.file.is_none() || !reader.conn.reusable_reader() {
            return;
        }
        #[cfg(test)]
        reader.conn.set_reader_log(None);
        let mut idle = self
            .db
            .idle_readers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if idle.len() < MAX_READERS {
            reader.since = Instant::now();
            idle.push(reader);
        }
    }
}

impl std::fmt::Debug for DatabaseLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseLock").finish_non_exhaustive()
    }
}

pub(crate) struct DatabaseGuard<'a> {
    inner: Option<AsyncGuard<'a, Connection>>,
    db: &'a DatabaseLock,
    id: u64,
    #[cfg(test)]
    modified: bool,
}

impl DatabaseGuard<'_> {
    /// WAL NORMAL can lose recent writes on power loss. A process crash alone
    /// preserves committed writes. Keep the closure synchronous under this lock.
    /// Every new caller must document the tables written and the impact of loss.
    pub(crate) fn write_at_risk_on_power_loss<T>(
        &self,
        write: impl FnOnce(&Connection) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        if !self.is_local() {
            return write(self);
        }
        if !self.is_autocommit() {
            return Err(AppError::Internal(
                "cannot change synchronous in a transaction".into(),
            ));
        }
        crate::db::blocking(|| {
            let _restore = RestoreFull(self);
            self.pragma_update(None, "synchronous", "NORMAL")?;
            write(self)
        })
    }
}

struct RestoreFull<'a>(&'a Connection);

impl Drop for RestoreFull<'_> {
    fn drop(&mut self) {
        let conn = self.0;
        let rollback = if conn.is_autocommit() {
            Ok(())
        } else {
            conn.execute_batch("ROLLBACK")
        };
        let restore = conn.pragma_update(None, "synchronous", "FULL");
        let value = conn.synchronous();
        if rollback.is_err() || restore.is_err() || !matches!(value, Ok(2)) {
            tracing::error!(
                ?rollback,
                ?restore,
                ?value,
                "cannot guarantee synchronous=FULL on the main database"
            );
            terminate_unsafe_connection();
        }
    }
}

#[cfg(test)]
type TerminationHook = Box<dyn Fn() + Send + Sync + 'static>;

#[cfg(test)]
static TERMINATION_HOOK: Mutex<Option<TerminationHook>> = Mutex::new(None);

#[cfg(test)]
pub(crate) fn replace_termination_hook_for_test(
    hook: Option<TerminationHook>,
) -> Option<TerminationHook> {
    let mut current = TERMINATION_HOOK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    std::mem::replace(&mut current, hook)
}

fn terminate_unsafe_connection() -> ! {
    #[cfg(not(test))]
    std::process::abort();
    #[cfg(test)]
    {
        let hook = TERMINATION_HOOK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(hook) = hook.as_ref() {
            hook();
        }
        panic!("unsafe database connection");
    }
}

impl Deref for DatabaseGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.inner.as_deref().unwrap()
    }
}

impl DerefMut for DatabaseGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        #[cfg(test)]
        {
            self.modified = true;
        }
        self.inner.as_deref_mut().unwrap()
    }
}

impl Drop for DatabaseGuard<'_> {
    fn drop(&mut self) {
        let end = self.db.origin.elapsed();
        let phases = self.phases(); // The next holder restarts them.
        // Tests can replace the writer or its query log. Publish the change
        // before unlocking so readers can still run while the next writer holds it.
        #[cfg(test)]
        let _previous = self.modified.then(|| {
            let source = self.local_path.is_some().then(|| (**self).clone());
            std::mem::replace(&mut *self.db.reader_source.lock().unwrap(), source)
        });
        drop(self.inner.take());
        let warning = self.db.stats().finish(self.id, end);
        if let Some(slow) = warning {
            let (file, line) = slow.site;
            let ms = |spent: Duration| spent.as_millis() as u64;
            tracing::warn!(
                location = %format_args!("{file}:{line}"),
                held_ms = ms(slow.sample.held),
                waited_ms = ms(slow.sample.waited),
                suppressed = slow.suppressed,
                queue_ms = ms(slow.queue),
                begin_ms = phases.map(|p| ms(p.begin)),
                work_ms = phases.map(|p| ms(slow.sample.held.saturating_sub(p.total()))),
                commit_ms = phases.map(|p| ms(p.commit)),
                autocommit_ms = phases.map(|p| ms(p.autocommit)),
                "slow main database lock"
            );
        }
    }
}

// Exists only after Pending. Dropping a select! branch or a timed-out future
// removes exactly its own registration, even after the permit was handed off.
struct Waiter<'a> {
    db: &'a DatabaseLock,
    id: u64,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        if self.id != 0 {
            let mut stats = self.db.stats();
            let now = self.db.origin.elapsed();
            stats.leave(self.id, now);
            stats.queue_changed(now);
        }
    }
}

impl DatabaseLock {
    pub(crate) fn new(conn: Connection) -> Self {
        Self {
            reader_source: Mutex::new(conn.local_path.is_some().then(|| conn.clone())),
            idle_readers: Mutex::default(),
            #[cfg(test)]
            reader_opens: Default::default(),
            #[cfg(test)]
            reader_wait: Default::default(),
            readers: Arc::new(tokio::sync::Semaphore::new(MAX_READERS)),
            inner: AsyncMutex::new(conn),
            origin: Instant::now(),
            started_at: chrono::Utc::now().timestamp(),
            stats: Mutex::default(),
        }
    }

    fn reader_source(&self) -> Option<Connection> {
        self.reader_source
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Unlike open_reader, an open error must never become a writer fallback.
    pub(crate) fn open_read_only(&self) -> crate::db::Result<Option<Connection>> {
        match self.reader_source().and_then(|c| c.local_path) {
            Some(path) => Connection::open_read_only(path).map(Some),
            #[cfg(test)]
            None => Ok(None),
            #[cfg(not(test))]
            None => Err(crate::db::Error::Unavailable(
                "No local usage database".into(),
            )),
        }
    }

    pub(crate) fn open_reader(&self) -> Option<ReaderGuard<'_>> {
        let source = self.reader_source()?;
        let file = source
            .local_path
            .as_deref()?
            .metadata()
            .ok()
            .as_ref()
            .and_then(file_id);
        let now = Instant::now();
        let mut idle = self.idle_readers.lock().unwrap_or_else(|e| e.into_inner());
        let stale: Vec<_> = idle
            .extract_if(.., |r| {
                now.duration_since(r.since) >= READER_IDLE
                    || r.file != file
                    || !r.conn.same_database(&source)
            })
            .collect();
        #[cfg(test)]
        if let Some(reader) = idle.last_mut() {
            reader.conn.set_reader_log(Some(&source));
        }
        let reader = idle.pop();
        drop(idle);
        drop(stale); // SQLite close can do I/O.

        let reader = match reader {
            Some(reader) => reader,
            None => {
                let conn = source.open_reader().ok()?;
                #[cfg(test)]
                self.reader_opens
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                IdleReader {
                    conn,
                    file,
                    since: now,
                }
            }
        };
        Some(ReaderGuard {
            db: self,
            reader: Some(reader),
        })
    }

    #[cfg(test)]
    pub(crate) fn into_inner(self) -> Connection {
        self.inner.into_inner()
    }

    fn stats(&self) -> MutexGuard<'_, Stats> {
        self.stats.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[track_caller]
    pub(crate) fn lock(&self) -> impl Future<Output = DatabaseGuard<'_>> + Send {
        let here = Location::caller();
        async move {
            let mut waiter = None;
            let mut lock = pin!(self.inner.lock());
            let guard = poll_fn(|cx| {
                let poll = lock.as_mut().poll(cx);
                if poll.is_pending() && waiter.is_none() {
                    waiter = Some(self.enqueue(site(here)));
                }
                poll
            })
            .await;
            self.acquired(guard, site(here), waiter)
        }
    }

    #[track_caller]
    pub(crate) fn try_lock(&self) -> Result<DatabaseGuard<'_>, TryLockError> {
        Ok(self.acquired(self.inner.try_lock()?, site(Location::caller()), None))
    }

    #[track_caller]
    pub(crate) fn blocking_lock(&self) -> DatabaseGuard<'_> {
        // Tokio's blocking_lock also blocks on lock(). Reuse our observed
        // future on blocking workers, retaining the panic in async contexts.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            return handle.block_on(self.lock());
        }
        // Plain threads have no executor. An uncontended take is never queued.
        if let Ok(guard) = self.try_lock() {
            return guard;
        }
        let site = site(Location::caller());
        let waiter = self.enqueue(site);
        self.acquired(self.inner.blocking_lock(), site, Some(waiter))
    }

    fn enqueue(&self, site: Site) -> Waiter<'_> {
        let mut stats = self.stats();
        let since = self.origin.elapsed();
        stats.next_waiter = stats.next_waiter.wrapping_add(1).max(1);
        let id = stats.next_waiter;
        stats.waiters.insert(id, Entry { site, since });
        stats.queue_changed(since);
        Waiter { db: self, id }
    }

    fn acquired<'a>(
        &'a self,
        guard: AsyncGuard<'a, Connection>,
        site: Site,
        waiter: Option<Waiter<'_>>,
    ) -> DatabaseGuard<'a> {
        let since = self.origin.elapsed();
        let mut stats = self.stats();
        let queue = waiter.map_or(Duration::ZERO, |mut waiter| {
            stats.leave(std::mem::take(&mut waiter.id), since)
        });
        stats.current = stats.current.wrapping_add(1);
        let id = stats.current;
        let queued = stats.waiters.len() as u32;
        stats.holds.insert(
            id,
            Hold {
                entry: Entry { site, since },
                changed: since,
                queued,
                waited: Duration::ZERO,
                queue,
            },
        );
        guard.restart_phases();
        DatabaseGuard {
            inner: Some(guard),
            db: self,
            id,
            #[cfg(test)]
            modified: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn waiter_count(&self) -> usize {
        self.stats().waiters.len()
    }

    pub(crate) fn blocker(&self, probe: Site) -> Option<Blocker> {
        let stats = self.stats();
        let (entry, state) = match stats.holds.get(&stats.current) {
            Some(hold) => (hold.entry, "holding"),
            None => (
                *stats.waiters.values().find(|w| w.site != probe)?,
                "waiting",
            ),
        };
        if !source_file(entry.site.0) {
            return None;
        }
        Some(Blocker {
            site: entry.site,
            state,
            secs: self.origin.elapsed().saturating_sub(entry.since).as_secs(),
        })
    }
}

pub(crate) fn source_file(file: &str) -> bool {
    file.strip_prefix("src/")
        .and_then(|p| p.strip_suffix(".rs"))
        .is_some_and(|path| {
            path.split('/').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            })
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Blocker {
    pub site: Site,
    pub state: &'static str,
    pub secs: u64,
}

#[derive(Clone, Copy)]
struct Entry {
    site: Site,
    since: Duration,
}

struct Hold {
    entry: Entry,
    changed: Duration,
    queued: u32,
    waited: Duration,
    // How long this holder itself had waited for the lock.
    queue: Duration,
}

struct Slow {
    site: Site,
    sample: Totals,
    queue: Duration,
    suppressed: u64,
}

impl Hold {
    fn settle(&mut self, now: Duration) {
        let elapsed = now.saturating_sub(self.changed);
        self.waited = self
            .waited
            .saturating_add(elapsed.saturating_mul(self.queued));
        self.changed = now;
    }
}

#[derive(Default)]
struct Stats {
    next_waiter: u64,
    waiters: LinkedHashMap<u64, Entry>,
    // A woken task can acquire the lock before the old guard finishes Drop.
    // Only the newest hold sees queue changes. Drop bills its own id.
    current: u64,
    holds: HashMap<u64, Hold>,
    // Shared with readers, so a snapshot never copies the hour under the lock.
    minutes: HashMap<u64, Arc<Minute>>,
    warnings: HashMap<Site, (Duration, u64)>,
}

#[derive(Clone, Default)]
struct Minute {
    sites: HashMap<Site, Totals>,
    longest_wait: Duration,
}

#[derive(Clone, Copy, Default)]
struct Totals {
    count: u64,
    held: Duration,
    waited: Duration,
    longest: Duration,
    longest_at: Duration,
}

impl Totals {
    fn add(&mut self, other: Self) {
        if self.count == 0 || other.longest > self.longest {
            self.longest = other.longest;
            self.longest_at = other.longest_at;
        }
        self.count = self.count.saturating_add(other.count);
        self.held = self.held.saturating_add(other.held);
        self.waited = self.waited.saturating_add(other.waited);
    }
}

impl Stats {
    fn minute(&mut self, now: Duration) -> &mut Minute {
        let minute = now.as_secs() / 60;
        if !self.minutes.contains_key(&minute) {
            self.minutes
                .retain(|&m, _| minute.saturating_sub(m) < MINUTES);
        }
        Arc::make_mut(self.minutes.entry(minute).or_default())
    }

    /// A wait that was given up counts too. Its caller lost that time.
    fn leave(&mut self, id: u64, now: Duration) -> Duration {
        let Some(waiter) = self.waiters.remove(&id) else {
            return Duration::ZERO;
        };
        let waited = now.saturating_sub(waiter.since);
        let minute = self.minute(now);
        minute.longest_wait = minute.longest_wait.max(waited);
        waited
    }

    fn queue_changed(&mut self, now: Duration) {
        if let Some(hold) = self.holds.get_mut(&self.current) {
            hold.settle(now);
            hold.queued = self.waiters.len() as u32;
        }
    }

    fn finish(&mut self, id: u64, end: Duration) -> Option<Slow> {
        let mut hold = self.holds.remove(&id)?;
        hold.settle(end);
        let Entry { site, since } = hold.entry;
        let held = end.saturating_sub(since);
        let sample = Totals {
            count: 1,
            held,
            waited: hold.waited,
            longest: held,
            longest_at: since,
        };
        self.minute(end).sites.entry(site).or_default().add(sample);
        if held < Duration::from_secs(1) {
            return None;
        }
        let mut suppressed = 0;
        if let Some(&(last, count)) = self.warnings.get(&site) {
            if end.saturating_sub(last) < Duration::from_secs(60) {
                self.warnings.insert(site, (last, count.saturating_add(1)));
                return None;
            }
            suppressed = count;
        }
        self.warnings.insert(site, (end, 0));
        Some(Slow {
            site,
            sample,
            queue: hold.queue,
            suppressed,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    since: i64,
    window_secs: u64,
    busy_ratio: f64,
    held_ms: u64,
    waited_ms: u64,
    top: Vec<Row>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    location: String,
    count: u64,
    held_ms: u64,
    max_ms: u64,
    max_at: i64,
    waited_ms: u64,
}

impl DatabaseLock {
    fn last_hour(&self, now: Duration) -> Vec<Arc<Minute>> {
        let minute = now.as_secs() / 60;
        self.stats()
            .minutes
            .iter()
            .filter(|(m, _)| minute.saturating_sub(**m) < MINUTES)
            .map(|(_, bucket)| bucket.clone())
            .collect()
    }

    /// The longest any caller queued in the past hour.
    pub(crate) fn longest_wait(&self) -> Duration {
        self.last_hour(self.origin.elapsed())
            .iter()
            .map(|minute| minute.longest_wait)
            .max()
            .unwrap_or_default()
    }

    pub(crate) fn snapshot(&self) -> Option<Snapshot> {
        let now = self.origin.elapsed();
        let mut sites = HashMap::<Site, Totals>::new();
        let mut total = Totals::default();
        for minute in self.last_hour(now) {
            for (&site, &sample) in &minute.sites {
                total.add(sample);
                sites.entry(site).or_default().add(sample);
            }
        }
        if sites.is_empty() {
            return None;
        }
        let mut sites: Vec<_> = sites.into_iter().collect();
        sites.sort_unstable_by_key(|(site, t)| (std::cmp::Reverse((t.waited, t.held)), *site));
        let top = sites
            .into_iter()
            .take(10)
            .map(|((file, line), t)| Row {
                location: format!("{file}:{line}"),
                count: t.count,
                held_ms: t.held.as_millis() as u64,
                max_ms: t.longest.as_millis() as u64,
                max_at: self.started_at + t.longest_at.as_secs() as i64,
                waited_ms: t.waited.as_millis() as u64,
            })
            .collect();
        let window = now.min(HOUR);
        Some(Snapshot {
            since: self.started_at + (now - window).as_secs() as i64,
            window_secs: window.as_secs(),
            busy_ratio: total.held.min(window).as_secs_f64() / window.as_secs_f64().max(1e-9),
            held_ms: total.held.as_millis() as u64,
            waited_ms: total.waited.as_millis() as u64,
            top,
        })
    }
}

#[cfg(test)]
mod reader_tests;
#[cfg(test)]
mod tests;
