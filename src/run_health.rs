//! Best-effort process journal and in-memory failures of long-lived tasks.
use std::fs;
use std::io::Write;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use futures_util::{FutureExt, future::BoxFuture};
use serde::{Deserialize, Serialize};
use tokio::{sync::watch, task::JoinHandle, time::sleep};
use tracing::{error, warn};

pub const METRICS: &str = "metrics collector";
pub const OFFSITE: &str = "offsite database backup";
pub const BACKUPS: &str = "database backup";
pub const ALERTING: &str = "operator alerting";
const STABLE_SECS: i64 = 600;
const WINDOW: i64 = 1800;

pub fn auto_restart(name: &str) -> bool {
    matches!(name, METRICS | ALERTING | BACKUPS | OFFSITE)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRecord {
    started_at: i64,
    boot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stopped_at: Option<i64>,
    #[serde(default)]
    unexpected_exits: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_exit: Option<UnexpectedExit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnexpectedExit {
    started_at: i64,
    count: usize,
    host_rebooted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    downtime_secs: Option<i64>,
}

impl RunRecord {
    pub(crate) fn read(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("router-run.json");
        let meta = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        anyhow::ensure!(meta.is_file() && meta.len() <= 4096, "invalid run record");
        Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
    }

    // No retries or fsync on the shutdown path. Publish only a complete record.
    fn write(&self, dir: &Path) {
        let path = dir.join("router-run.json");
        let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| -> Result<()> {
            let mut file = fs::File::create_new(&temp)?;
            file.write_all(&serde_json::to_vec(self)?)?;
            fs::rename(&temp, path)?;
            Ok(())
        })();
        if let Err(error) = result {
            warn!(%error, "could not write Router run record");
            let _ = fs::remove_file(temp);
        }
    }

    pub fn next(
        previous: Option<Self>,
        now: i64,
        boot_id: Option<String>,
        last_sample: Option<i64>,
    ) -> (Self, RunStatus) {
        let mut record = Self {
            started_at: now,
            boot_id,
            stopped_at: None,
            unexpected_exits: vec![],
            pending_exit: None,
        };
        let Some(old) = previous else {
            return (record, RunStatus::default());
        };
        record.unexpected_exits = old.unexpected_exits;
        // An exit is observed on the next start. The actual crash time is unknown.
        let unexpected = old.stopped_at.is_none();
        if unexpected {
            record.unexpected_exits.push(now);
        }
        record.prune(now);
        let exit = unexpected
            .then(|| UnexpectedExit {
                started_at: now,
                count: record.unexpected_exits.len(),
                host_rebooted: old
                    .boot_id
                    .as_ref()
                    .zip(record.boot_id.as_ref())
                    .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && a != b),
                downtime_secs: last_sample
                    .and_then(|t| now.checked_sub(t))
                    .filter(|d| *d >= 0),
            })
            .or(old.pending_exit);
        record.pending_exit = exit.clone();
        (
            record,
            RunStatus {
                started_at: now,
                exit,
                tasks: vec![],
            },
        )
    }

    fn prune(&mut self, now: i64) {
        let times = &mut self.unexpected_exits;
        times.retain(|t| (0..WINDOW).contains(&now.saturating_sub(*t)));
        times.drain(..times.len().saturating_sub(20));
    }

    pub fn stop(mut self, dir: &Path, now: i64) {
        self.prune(now);
        if now.saturating_sub(self.started_at) >= STABLE_SECS {
            self.pending_exit = None;
        }
        self.stopped_at = Some(now);
        self.write(dir);
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoppedTask {
    pub name: &'static str,
    pub stopped_at: i64,
    reason: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct RunStatus {
    started_at: i64,
    exit: Option<UnexpectedExit>,
    pub tasks: Vec<StoppedTask>,
}

impl RunStatus {
    pub fn unexpected_exit(&self, now: i64) -> Option<(&'static str, &UnexpectedExit)> {
        let exit = self.exit.as_ref()?;
        (now.saturating_sub(self.started_at) < STABLE_SECS).then_some((
            if exit.count >= 3 {
                "critical"
            } else {
                "warning"
            },
            exit,
        ))
    }
}

#[derive(Debug)]
pub struct RunHealth {
    pub(crate) drain: Arc<crate::shutdown::Drain>,
    pub shutdown: watch::Sender<bool>,
    status: Mutex<RunStatus>,
}

impl Default for RunHealth {
    fn default() -> Self {
        Self {
            drain: Default::default(),
            shutdown: watch::channel(false).0,
            status: Mutex::default(),
        }
    }
}

impl RunHealth {
    pub async fn start(
        &self,
        dir: &Path,
        store: &crate::metrics::store::MetricsStore,
    ) -> RunRecord {
        let now = Utc::now().timestamp();
        let previous = RunRecord::read(dir).unwrap_or_else(|error| {
            warn!(%error, "ignoring unreadable Router run record");
            None
        });
        let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .inspect_err(|error| tracing::debug!(%error, "host boot ID unavailable"))
            .map(|id| id.trim().to_owned())
            .ok();
        let unexpected = previous.as_ref().is_some_and(|p| p.stopped_at.is_none());
        let last = if unexpected {
            store
                .latest_sample_timestamps()
                .await
                .inspect_err(|error| warn!(%error, "previous host sample unavailable"))
                .ok()
                .and_then(|times| times.0)
        } else {
            None
        };
        let (record, status) = RunRecord::next(previous, now, boot_id, last);
        if unexpected && let Some(exit) = &status.exit {
            warn!(
                downtime_secs = %exit.downtime_secs.map_or_else(|| "unknown".into(), |d| d.to_string()),
                exits_in_30_minutes = exit.count,
                "Router restarted after an unexpected exit"
            );
        }
        record.write(dir);
        *self.status.lock().unwrap() = status;
        record
    }

    pub fn status(&self) -> RunStatus {
        self.status.lock().unwrap().clone()
    }

    async fn monitor(
        &self,
        name: &'static str,
        future: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        let (reason, error) = match AssertUnwindSafe(future).catch_unwind().await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => {
                if !*self.shutdown.borrow() {
                    error!(name, ?error, "background task stopped");
                }
                ("error", error)
            }
            Err(payload) => {
                let message = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("non-string panic");
                error!(name, message, "background task panicked");
                ("panic", anyhow::anyhow!("{name} panicked"))
            }
        };
        if !*self.shutdown.borrow() {
            let mut status = self.status.lock().unwrap();
            status.tasks.retain(|t| t.name != name);
            status.tasks.push(StoppedTask {
                name,
                reason,
                stopped_at: Utc::now().timestamp(),
            });
        }
        Err(error)
    }

    // Services with their own shutdown/drain protocol keep control of it.
    pub fn spawn(
        self: Arc<Self>,
        name: &'static str,
        task: impl Future<Output = Result<()>> + Send + 'static,
    ) -> JoinHandle<Result<()>> {
        let task: BoxFuture<'static, _> = Box::pin(task);
        tokio::spawn(async move { self.monitor(name, task).await })
    }

    pub fn spawn_loop(
        self: &Arc<Self>,
        name: &'static str,
        task: impl Future<Output = ()> + Send + 'static,
    ) -> JoinHandle<Result<()>> {
        let task: BoxFuture<'static, _> = Box::pin(task);
        self.clone().spawn(name, async move {
            task.await;
            Ok(())
        })
    }

    pub fn supervise<F: Future<Output = Result<()>> + Send + 'static>(
        self: &Arc<Self>,
        name: &'static str,
        mut start: impl FnMut() -> F + Send + 'static,
    ) -> JoinHandle<Result<()>> {
        // Keep start() itself inside monitor's panic boundary on every retry.
        let mut start = move || -> BoxFuture<'static, _> { Box::pin(start()) };
        let health = self.clone();
        crate::spawn_background_task(name, self.clone(), async move {
            let mut restarted = false;
            loop {
                let task = health.monitor(name, async { start().await });
                tokio::pin!(task);
                let result = tokio::select! {
                    result = &mut task => result,
                    _ = sleep(Duration::from_secs(STABLE_SECS as u64)), if restarted => {
                        health.status.lock().unwrap().tasks.retain(|t| t.name != name);
                        task.await
                    }
                };
                if result.is_ok() {
                    return Ok(());
                }
                sleep(Duration::from_secs(10)).await;
                restarted = true;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{metrics::store::MetricsStore, test_support::TestDirectory};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::time::advance;

    #[tokio::test]
    async fn journal_survives_restarts_and_tolerates_bad_storage() {
        let dir = TestDirectory::new().unwrap();
        let root = dir.path();
        let store = MetricsStore::new(root.join("metrics.db"), 7);
        let health = RunHealth::default();
        let record = health.start(root, &store).await;
        assert!(health.status().exit.is_none());
        let path = root.join("router-run.json");
        let saved = RunRecord::read(root).unwrap().unwrap();
        assert_eq!(saved.started_at, record.started_at);
        assert!(saved.stopped_at.is_none());
        record.stop(root, saved.started_at + 5);
        health.start(root, &store).await;
        assert!(health.status().exit.is_none());
        health.start(root, &store).await;
        assert_eq!(health.status().exit.unwrap().count, 1);
        fs::write(&path, b"{broken").unwrap();
        let next = health.start(root, &store).await;
        assert!(health.status().exit.is_none());
        assert!(next.unexpected_exits.is_empty());
        // A regular file cannot be a writable directory, even when run as root.
        let run = health.start(&path, &store).await;
        assert!(health.status().exit.is_none());
        run.stop(&path, 100);
        assert!(RunRecord::read(root).unwrap().is_some());
    }

    #[test]
    fn reboot_requires_two_known_ids_and_downtime_requires_a_previous_sample() {
        for (old, new, last, reboot, seconds) in [
            (Some("a"), Some("b"), Some(93), true, Some(7)),
            (Some("a"), Some("a"), Some(100), false, Some(0)),
            (None, Some("b"), Some(101), false, None),
            (Some("a"), None, None, false, None),
            (Some(""), Some("b"), None, false, None),
        ] {
            let (record, _) = RunRecord::next(None, 80, old.map(str::to_owned), None);
            let (_, status) = RunRecord::next(Some(record), 100, new.map(str::to_owned), last);
            let exit = status.exit.unwrap();
            assert_eq!((exit.host_rebooted, exit.downtime_secs), (reboot, seconds));
            assert_eq!(
                serde_json::json!(exit).get("downtimeSecs").is_some(),
                seconds.is_some()
            );
        }
    }

    #[test]
    fn history_is_bounded_and_a_planned_restart_preserves_recent_exits() {
        let (mut record, _) = RunRecord::next(None, 0, None, None);
        for t in 1..=25 {
            record = RunRecord::next(Some(record), t, None, None).0;
        }
        assert_eq!(record.unexpected_exits, (6..=25).collect::<Vec<_>>());
        let dir = TestDirectory::new().unwrap();
        record.stop(dir.path(), 625);
        let (record, status) =
            RunRecord::next(RunRecord::read(dir.path()).unwrap(), 1824, None, None);
        assert_eq!(record.unexpected_exits, [25]);
        assert!(status.unexpected_exit(1824).is_none());
    }

    #[test]
    fn old_journal_needs_no_pending_exit_field() {
        let dir = TestDirectory::new().unwrap();
        for (stop, unexpected) in [("", true), (r#","stoppedAt":99"#, false)] {
            fs::write(
                dir.path().join("router-run.json"),
                format!(r#"{{"startedAt":80,"bootId":"a"{stop}}}"#),
            )
            .unwrap();
            let (_, status) =
                RunRecord::next(RunRecord::read(dir.path()).unwrap(), 100, None, None);
            assert_eq!(status.unexpected_exit(100).is_some(), unexpected);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn supervised_tasks_restart_and_clear_after_ten_stable_minutes() {
        for name in [METRICS, ALERTING, BACKUPS, OFFSITE] {
            let health = Arc::new(RunHealth::default());
            let calls = Arc::new(AtomicUsize::new(0));
            let seen = calls.clone();
            let handle = health.supervise(name, move || {
                let attempt = seen.fetch_add(1, Ordering::Relaxed);
                async move {
                    match attempt {
                        0 => panic!("first failure"),
                        1 => anyhow::bail!("second failure"),
                        _ => std::future::pending().await,
                    }
                }
            });
            tokio::task::yield_now().await;
            for (seconds, expected) in [(9, 1), (1, 2), (10, 3), (599, 3), (1, 3)] {
                advance(Duration::from_secs(seconds)).await;
                tokio::task::yield_now().await;
                assert_eq!(calls.load(Ordering::Relaxed), expected);
                let tasks = health.status().tasks;
                if seconds == 1 && expected == 3 {
                    assert!(tasks.is_empty());
                } else {
                    assert_eq!(tasks.len(), 1);
                    assert_eq!(tasks[0].name, name);
                    assert_eq!(
                        tasks[0].reason,
                        if expected == 1 { "panic" } else { "error" }
                    );
                }
            }
            health.shutdown.send(true).unwrap();
            handle.await.unwrap().unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_cancels_a_pending_restart() {
        let health = Arc::new(RunHealth::default());
        let handle = health.supervise(ALERTING, || async { anyhow::bail!("init") });
        tokio::task::yield_now().await;
        assert_eq!(health.status().tasks.len(), 1);
        health.shutdown.send(true).unwrap();
        handle.await.unwrap().unwrap();
    }
}
