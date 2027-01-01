//! One idle connection per schema. Both share file replacement and bootstrap
//! coordination, but never share foreign-key or durability settings.
#[cfg(test)]
mod tests;

use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use rusqlite::Connection;
use tokio::task::JoinHandle;

use super::store::metrics_error;
use crate::database_lock::{FileId, file_id};
use crate::error::AppError;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Schema {
    Metrics,
    Alerts,
}

#[derive(Debug, Default)]
struct State {
    id: Option<FileId>,
    size: u64,
    wal: bool,
    active: usize,
    initialized: [bool; 2],
    idle: [Option<Connection>; 2],
    #[cfg(test)]
    opens: usize,
}

#[derive(Debug)]
struct File {
    path: PathBuf,
    state: Mutex<State>,
}

#[derive(Debug, Clone)]
pub(crate) struct Pool {
    file: Arc<File>,
    schema: Schema,
}

impl Pool {
    pub(crate) fn new(path: PathBuf, schema: Schema) -> Self {
        // The registry must not keep the last connection (and WAL) alive at shutdown.
        static FILES: Mutex<Vec<Weak<File>>> = Mutex::new(Vec::new());
        let mut files = FILES.lock().unwrap_or_else(|e| e.into_inner());
        files.retain(|f| f.strong_count() != 0);
        let file = files
            .iter()
            .filter_map(Weak::upgrade)
            .find(|f| f.path == path)
            .unwrap_or_else(|| {
                let file = Arc::new(File {
                    path,
                    state: Mutex::default(),
                });
                files.push(Arc::downgrade(&file));
                file
            });
        Self { file, schema }
    }

    pub(crate) fn path(&self) -> &PathBuf {
        &self.file.path
    }

    fn identity(&self) -> (Option<FileId>, u64) {
        self.path()
            .metadata()
            .map(|m| (file_id(&m), m.len()))
            .unwrap_or_default()
    }

    pub(crate) fn open(self) -> Result<Guard, AppError> {
        let mut state = self.file.state.lock().unwrap_or_else(|e| e.into_inner());
        let (id, size) = self.identity();
        if state.id.is_some() && (state.id != id || size < state.size) {
            if state.active != 0 {
                return Err(AppError::ServiceUnavailable(
                    "metrics database changed while in use".into(),
                ));
            }
            // SQLite skips its last-close checkpoint on a moved database.
            // Finish the old WAL via the old file descriptors before opening
            // the replacement, so it cannot replay the previous file's rows.
            if state.id != id
                && let Some(old) = state.idle.iter().flatten().next()
            {
                let busy: bool = old
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
                    .map_err(metrics_error)?;
                if busy {
                    return Err(AppError::ServiceUnavailable(
                        "metrics checkpoint busy".into(),
                    ));
                }
            }
            *state = State::default();
        }
        let slot = self.schema as usize;
        let conn = match state.idle[slot].take() {
            Some(conn) => {
                // Bounded analytics and gateway jobs can change both settings.
                conn.busy_timeout(Duration::from_secs(5))
                    .map_err(metrics_error)?;
                conn.pragma_update(None, "query_only", false)
                    .map_err(metrics_error)?;
                conn
            }
            None => self.connect(&mut state)?,
        };
        state.active += 1;
        drop(state);
        Ok(Guard {
            pool: self,
            conn: Some(conn),
        })
    }

    fn connect(&self, state: &mut State) -> Result<Connection, AppError> {
        crate::db::initialize_sqlite_runtime()
            .map_err(|e| AppError::Internal(format!("initialize SQLite runtime failed: {e}")))?;
        if let Some(parent) = self.path().parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AppError::Internal(format!("create metrics db dir failed: {e}")))?;
        }
        let conn = Connection::open(self.path()).map_err(metrics_error)?;
        #[cfg(test)]
        {
            state.opens += 1;
        }
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(metrics_error)?;
        let alerts = self.schema == Schema::Alerts;
        conn.pragma_update(None, "foreign_keys", alerts)
            .map_err(metrics_error)?;
        if state.id.is_none() {
            let mode: String = conn
                .pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))
                .map_err(metrics_error)?;
            state.wal = mode.eq_ignore_ascii_case("wal");
        }
        // Alert delivery claims are committed before contacting the channel.
        if state.wal && !alerts {
            conn.pragma_update(None, "synchronous", "NORMAL")
                .map_err(metrics_error)?;
        }
        // A live snapshot can delay checkpoints. Reclaim any excess space
        // on WAL reset after the reader finishes, without blocking writers.
        conn.pragma_update(None, "journal_size_limit", 8 * 1024 * 1024)
            .map_err(metrics_error)?;
        let initialized = &mut state.initialized[self.schema as usize];
        if !*initialized {
            match self.schema {
                Schema::Metrics => super::store::init_metrics_db(&conn)?,
                Schema::Alerts => crate::alerting::store::init_alert_db(&conn)?,
            }
            // Establish a baseline size to detect in-place truncation as well
            // as unlink/rename. Leave SQLite's automatic checkpoints enabled.
            conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE)")
                .map_err(metrics_error)?;
            (state.id, state.size) = self.identity();
            *initialized = state.id.is_some();
        }
        Ok(conn)
    }
}

pub(crate) struct Guard {
    pool: Pool,
    conn: Option<Connection>,
}

impl Guard {
    pub(super) fn discard(&mut self) {
        self.conn.take();
    }
}

impl Deref for Guard {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn.as_ref().unwrap()
    }
}

impl DerefMut for Guard {
    fn deref_mut(&mut self) -> &mut Connection {
        self.conn.as_mut().unwrap()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if std::thread::panicking() || self.conn.as_ref().is_some_and(|c| !c.is_autocommit()) {
            self.discard(); // Release any SQLite write lock before taking the pool lock.
        }
        let mut state = self
            .pool
            .file
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        let slot = self.pool.schema as usize;
        if state.id.is_some() && state.idle[slot].is_none() {
            state.idle[slot] = self.conn.take();
        }
    }
}

// Observe the job result, not SQLite's last error code: a rollback can clear it.
pub(crate) fn run<T: Send + 'static>(
    pool: &Pool,
    task: impl FnOnce(&mut Guard) -> Result<T, AppError> + Send + 'static,
) -> JoinHandle<Result<T, AppError>> {
    let pool = pool.clone();
    tokio::task::spawn_blocking(move || {
        let mut conn = pool.open()?;
        task(&mut conn).inspect_err(|_| conn.discard())
    })
}
