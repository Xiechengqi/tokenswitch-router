//! Splits one hold of the main database lock into waiting for the file, working
//! and committing. Only observes. Costs two clock reads per BEGIN, COMMIT or
//! statement outside a transaction, and nothing for statements inside one.
use super::{Arc, AtomicU64, Connection, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Begin,
    Commit,
    /// A lone write runs and commits in one call, so the two can't be told apart.
    Autocommit,
}

#[derive(Default)]
pub(super) struct Clock {
    begin: AtomicU64,
    commit: AtomicU64,
    autocommit: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Phases {
    pub begin: Duration,
    pub commit: Duration,
    pub autocommit: Duration,
}

impl Phases {
    pub(crate) fn total(&self) -> Duration {
        self.begin + self.commit + self.autocommit
    }
}

pub(super) fn timed<T>(
    clock: Option<&Arc<Clock>>,
    phase: Option<Phase>,
    run: impl FnOnce() -> T,
) -> T {
    let (Some(clock), Some(phase)) = (clock, phase) else {
        return run();
    };
    let since = Instant::now();
    let output = run();
    let spent = match phase {
        Phase::Begin => &clock.begin,
        Phase::Commit => &clock.commit,
        Phase::Autocommit => &clock.autocommit,
    };
    spent.fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
    output
}

impl Connection {
    /// The lock holder clears the clock on taking the lock and reads it before
    /// letting go. None for a Turso replica.
    pub(crate) fn restart_phases(&self) {
        if let Some(clock) = &self.clock {
            for spent in [&clock.begin, &clock.commit, &clock.autocommit] {
                spent.store(0, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn phases(&self) -> Option<Phases> {
        let read = |spent: &AtomicU64| Duration::from_micros(spent.load(Ordering::Relaxed));
        self.clock.as_ref().map(|clock| Phases {
            begin: read(&clock.begin),
            commit: read(&clock.commit),
            autocommit: read(&clock.autocommit),
        })
    }

    /// Transactions carry no clock on their connection, so this ends at the
    /// first check for their statements. The outermost RELEASE commits.
    pub(super) fn phase_of(&self, sql: &str) -> Option<Phase> {
        self.clock.as_ref()?;
        if self.is_autocommit() {
            Some(Phase::Autocommit)
        } else {
            sql.starts_with("RELEASE ").then_some(Phase::Commit)
        }
    }

    /// Reads share this path with INSERT, UPDATE or DELETE ... RETURNING.
    pub(super) fn phase_of_query(&self, sql: &str) -> Option<Phase> {
        self.clock.as_ref()?;
        let verb = sql.trim_start().as_bytes().get(..6)?;
        [b"INSERT", b"UPDATE", b"DELETE"]
            .iter()
            .any(|write| verb.eq_ignore_ascii_case(*write))
            .then(|| self.phase_of(sql))
            .flatten()
    }
}
