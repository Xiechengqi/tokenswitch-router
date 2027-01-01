use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;
use tracing::warn;
use uuid::Uuid;

use crate::admin::release_attestation::{self, MAX_BUNDLE_BYTES, VerifiedRelease};
use crate::admin::restart::{RestartStrategy, schedule_restart};
use crate::admin::upgrade_download::ReleaseDownload;
use crate::admin::upgrade_task::{
    UPGRADE_PROTOCOL_VERSION, UpgradeBuild, UpgradeIdleWait, UpgradePhase, cancelled_error,
    load_snapshot,
};
pub use crate::admin::upgrade_task::{
    UpgradeHandle, UpgradeLogEntry, UpgradeLogLevel, UpgradeStatus, UpgradeTaskSnapshot,
};
use crate::admin::version::{
    BINARY_INSTALL_PATH, BINARY_ROLLBACK_PATH, RollbackCache, RollbackInfo, RollbackState,
    detect_service_status,
};
use crate::error::AppError;
use crate::service_activity::{ActivitySnapshot, ServiceActivity};

const SANITY_TIMEOUT: Duration = Duration::from_secs(5);
const DATABASE_SANITY_TIMEOUT: Duration = Duration::from_secs(30);
const RESTART_TIMEOUT: Duration = Duration::from_secs(300);
/// How often the idle wait re-reads request activity.
const IDLE_POLL: Duration = Duration::from_secs(5);
const IDLE_RELAX_AFTER: Duration = Duration::from_secs(10 * 60);
const RELAXED_IDLE_POLL: Duration = Duration::from_millis(250);
/// Minimum spacing of idle-wait snapshot writes while requests keep coming.
const IDLE_PUBLISH_INTERVAL: Duration = Duration::from_secs(30);

/// Prefer a quiet window of `minutes` before installation.
pub struct IdleGate {
    pub minutes: u32,
    pub activity: Arc<ServiceActivity>,
}

/// Probe a wildcard listen address through loopback.
fn loopback(mut address: std::net::SocketAddr) -> std::net::SocketAddr {
    if address.ip().is_unspecified() {
        address.set_ip(if address.is_ipv4() {
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        } else {
            std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
        });
    }
    address
}

/// A bound listener accepts TCP connections into its backlog before the
/// server runs; only the server's `SSH-` identification proves it serves.
async fn ssh_banner_ready(address: std::net::SocketAddr) -> bool {
    use tokio::io::AsyncReadExt;
    let probe = async {
        let mut stream = tokio::net::TcpStream::connect(address).await.ok()?;
        let mut banner = [0u8; 4];
        stream.read_exact(&mut banner).await.ok()?;
        Some(&banner == b"SSH-")
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(2), probe).await,
        Ok(Some(true))
    )
}

/// A restarted process starts its revisions above any the previous process
/// served, persisted or not (see `UpgradeHandle::update`).
fn restarted_revision(saved: u64) -> u64 {
    let now = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0);
    saved.saturating_add(1).max(now)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackResponse {
    pub ok: bool,
    pub strategy: String,
    pub backup_path: String,
}

pub struct UpgradeRegistry {
    pub rollback_cache: RollbackCache,
    inner: Mutex<Option<UpgradeHandle>>,
    journal: Option<PathBuf>,
    instance_id: String,
    operation: Arc<Mutex<()>>,
    maintenance_pending: Arc<AtomicBool>,
    storage_fault: Arc<AtomicBool>,
}

pub struct ServiceActionGuard {
    _guard: OwnedMutexGuard<()>,
    maintenance_pending: Arc<AtomicBool>,
}

impl ServiceActionGuard {
    pub fn restart_scheduled(&self) {
        self.maintenance_pending.store(true, Ordering::SeqCst);
        let pending = self.maintenance_pending.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RESTART_TIMEOUT).await;
            if pending.swap(false, Ordering::SeqCst) {
                tracing::error!(
                    "service restart deadline passed while the original process is still running"
                );
            }
        });
    }
}

impl UpgradeRegistry {
    fn empty(journal: Option<PathBuf>) -> Self {
        Self {
            rollback_cache: RollbackCache::default(),
            inner: Mutex::new(None),
            journal,
            instance_id: Uuid::new_v4().to_string(),
            operation: Arc::new(Mutex::new(())),
            maintenance_pending: Arc::default(),
            storage_fault: Arc::default(),
        }
    }

    #[cfg(test)]
    pub fn new() -> Self {
        Self::empty(None)
    }

    pub async fn open(data_dir: &Path) -> Self {
        let registry = Self::empty(Some(data_dir.join("upgrade/current.json")));
        match load_snapshot(registry.journal.clone().expect("journal configured")).await {
            Ok(Some(mut snapshot)) => {
                // Writes that failed to persist still raised the revision a
                // browser saw. Restart above any of them, so the states this
                // process publishes are never discarded as stale.
                snapshot.revision = restarted_revision(snapshot.revision);
                let handle = UpgradeHandle::new(
                    snapshot,
                    registry.journal.clone(),
                    registry.storage_fault.clone(),
                );
                *registry.inner.lock().await = Some(handle.clone());
                if handle.snapshot().await.persistence_error {
                    let _ = handle
                        .update(|next| {
                            next.persistence_error = false;
                            next.append_log(
                                UpgradeLogLevel::Warn,
                                "upgrade journal is writable again after startup",
                            );
                            Ok(())
                        })
                        .await;
                }
                if !registry.storage_fault.load(Ordering::SeqCst) {
                    registry.recover(&handle).await;
                }
            }
            Ok(None) => {}
            Err(error) => {
                // A corrupt journal must fence maintenance, not prevent the
                // Router from serving existing users and diagnostics.
                tracing::error!(%error, "upgrade journal recovery failed; service operations are fenced");
                registry.storage_fault.store(true, Ordering::SeqCst);
            }
        }
        registry
    }

    async fn recover(&self, handle: &UpgradeHandle) {
        let snapshot = handle.snapshot().await;
        if snapshot.status.is_terminal() {
            return;
        }
        let cleanup = remove_task_staging(&handle.task_id).await;
        if snapshot.phase.cancellable() {
            if let Err(error) = cleanup {
                handle
                    .finish(
                        UpgradeStatus::Failed,
                        Some(error.to_string()),
                        &error.to_string(),
                    )
                    .await;
                return;
            }
            let status = if snapshot.status == UpgradeStatus::Cancelling {
                UpgradeStatus::Cancelled
            } else {
                UpgradeStatus::Interrupted
            };
            handle
                .finish(
                    status,
                    None,
                    "previous process stopped before installation; staged download removed",
                )
                .await;
            return;
        }
        let running_sha = sha256_of_file(&running_executable(), &CancellationToken::new()).await;
        let target_running = snapshot.target_sha256.is_some()
            && running_sha.as_ref().ok() == snapshot.target_sha256.as_ref();
        let replaced = if snapshot.binary_replaced || target_running {
            true
        } else {
            let installed_sha =
                sha256_of_file(Path::new(BINARY_INSTALL_PATH), &CancellationToken::new()).await;
            snapshot.target_sha256.is_some()
                && installed_sha.as_ref().ok() == snapshot.target_sha256.as_ref()
        };
        // Recover the irreversible rename fact even if a leftover file cannot
        // be removed. Cleanup failures must not claim the old binary was kept.
        if replaced && !snapshot.binary_replaced {
            if let Err(error) = handle
                .update(|next| {
                    next.binary_replaced = true;
                    Ok(())
                })
                .await
            {
                tracing::error!(%error, "persist recovered installation fact failed");
                return;
            }
        }
        if let Err(error) = cleanup {
            handle
                .finish(
                    UpgradeStatus::Failed,
                    Some(error.to_string()),
                    &error.to_string(),
                )
                .await;
            return;
        }
        if target_running && snapshot.source_instance_id != self.instance_id {
            if let Err(error) =
                handle
                    .update(|next| {
                        next.status = UpgradeStatus::Restarting;
                        next.phase = UpgradePhase::Verifying;
                        next.progress = None;
                        next.append_log(UpgradeLogLevel::Info,
                    "target binary is running; waiting for HTTP, SSH and database readiness");
                        Ok(())
                    })
                    .await
            {
                tracing::error!(%error, "persist recovered upgrade failed");
            }
        } else {
            handle
                .finish(
                    UpgradeStatus::Interrupted,
                    Some("the process restarted without the expected target binary".into()),
                    "upgrade recovery could not confirm the expected target binary",
                )
                .await;
        }
    }

    /// Called only after both listeners have been bound and the HTTP/SSH tasks
    /// started. The loopback probes must reach this new process: HTTP with a
    /// healthy DB, and SSH answering with its identification banner.
    ///
    /// Gives up after `RESTART_TIMEOUT`: a task left verifying would block
    /// restart and rollback, the very actions that repair a bad binary.
    pub async fn confirm_after_startup(
        &self,
        address: std::net::SocketAddr,
        ssh_address: std::net::SocketAddr,
    ) -> Result<(), AppError> {
        self.confirm_after_startup_within(address, ssh_address, RESTART_TIMEOUT)
            .await
    }

    async fn confirm_after_startup_within(
        &self,
        address: std::net::SocketAddr,
        ssh_address: std::net::SocketAddr,
        deadline: Duration,
    ) -> Result<(), AppError> {
        let Some(handle) = self.current().await else {
            return Ok(());
        };
        let snapshot = handle.snapshot().await;
        if snapshot.phase != UpgradePhase::Verifying
            || snapshot.status != UpgradeStatus::Restarting
            || snapshot.source_instance_id == self.instance_id
            || self.storage_fault.load(Ordering::SeqCst)
        {
            return Ok(());
        }
        let address = loopback(address);
        let ssh_address = loopback(ssh_address);
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(|error| {
                AppError::Internal(format!("upgrade readiness client failed: {error}"))
            })?;
        let url = format!("http://{address}/v1/healthz");
        let give_up = tokio::time::Instant::now() + deadline;
        let mut http_ready = false;
        let mut ssh_ready = false;
        loop {
            if !http_ready {
                http_ready = client
                    .get(&url)
                    .send()
                    .await
                    .is_ok_and(|response| response.status().is_success());
            }
            if !ssh_ready {
                ssh_ready = ssh_banner_ready(ssh_address).await;
            }
            if http_ready && ssh_ready {
                handle
                    .finish(
                        UpgradeStatus::Success,
                        None,
                        "target process restarted successfully; HTTP, SSH and database are ready",
                    )
                    .await;
                return Ok(());
            }
            if tokio::time::Instant::now() >= give_up {
                let pending = match (http_ready, ssh_ready) {
                    (false, false) => "HTTP/database and SSH",
                    (false, true) => "HTTP/database",
                    _ => "SSH",
                };
                let reason = format!(
                    "the new process did not report {pending} readiness within {}s; the new binary is installed, restart or roll back after checking the service log",
                    deadline.as_secs()
                );
                handle
                    .finish(UpgradeStatus::Failed, Some(reason.clone()), &reason)
                    .await;
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    pub async fn reserve_service_action(&self) -> Result<ServiceActionGuard, AppError> {
        let guard = self
            .operation
            .clone()
            .try_lock_owned()
            .map_err(|_| busy_error())?;
        if self.storage_fault.load(Ordering::SeqCst) {
            return Err(journal_unavailable_error());
        }
        if self.maintenance_pending.load(Ordering::SeqCst) {
            return Err(busy_error());
        }
        if let Some(handle) = self.current().await {
            if !handle.snapshot().await.status.is_terminal() {
                return Err(busy_error());
            }
        }
        Ok(ServiceActionGuard {
            _guard: guard,
            maintenance_pending: self.maintenance_pending.clone(),
        })
    }

    pub async fn start(
        &self,
        download: ReleaseDownload,
        actor: Option<String>,
        idle: Option<IdleGate>,
    ) -> Result<UpgradeHandle, AppError> {
        let operation = self.reserve_service_action().await?;
        let mut current = self.inner.lock().await;
        let handle = UpgradeHandle::new(
            UpgradeTaskSnapshot::with_idle_wait(
                &self.instance_id,
                actor,
                idle.as_ref().map(|gate| gate.minutes),
            ),
            self.journal.clone(),
            self.storage_fault.clone(),
        );
        handle
            .update(|next| {
                next.append_log(
                    UpgradeLogLevel::Info,
                    format!("upgrade requested by {}", next.actor),
                );
                Ok(())
            })
            .await?;
        *current = Some(handle.clone());
        drop(current);
        let worker = handle.clone();
        tokio::spawn(async move {
            let _operation = operation;
            let outcome = run_upgrade(download, idle, &worker).await;
            let cleanup = remove_task_staging(&worker.task_id).await;
            let outcome = cleanup.and(outcome);
            if let Err(error) = outcome {
                let cancelled = worker.cancel.is_cancelled()
                    && !worker.storage_fault.load(Ordering::SeqCst)
                    && error.code() != Some("UPGRADE_CLEANUP_FAILED");
                if cancelled {
                    worker.finish(UpgradeStatus::Cancelled, None, "upgrade interrupted; temporary files removed; current binary was not replaced").await;
                } else {
                    worker
                        .finish(
                            UpgradeStatus::Failed,
                            Some(error.to_string()),
                            &format!("upgrade failed: {error}"),
                        )
                        .await;
                }
            } else {
                // If this task is still alive after the restart deadline, the
                // original process demonstrably never handed over to a new one.
                tokio::spawn(async move {
                    tokio::time::sleep(RESTART_TIMEOUT).await;
                    if worker.snapshot().await.status == UpgradeStatus::Restarting {
                        worker.finish(UpgradeStatus::Failed,
                            Some("the original process is still running after the restart deadline".into()),
                            "new binary was installed but restart was not completed").await;
                    }
                });
            }
        });
        Ok(handle)
    }

    pub async fn current(&self) -> Option<UpgradeHandle> {
        self.inner.lock().await.clone()
    }

    pub async fn skip_idle_wait(
        &self,
        task_id: &str,
        actor: &str,
    ) -> Result<UpgradeTaskSnapshot, AppError> {
        let current = self.inner.lock().await;
        let handle = current
            .as_ref()
            .ok_or_else(|| AppError::NotFound("no upgrade task exists".into()))?;
        if handle.task_id != task_id {
            return Err(AppError::coded_conflict(
                "UPGRADE_TASK_CHANGED",
                "the upgrade task has changed",
                serde_json::json!({"taskId": handle.task_id}),
            ));
        }
        handle.skip_idle_wait(actor).await
    }

    pub async fn cancel(&self, task_id: &str) -> Result<UpgradeTaskSnapshot, AppError> {
        // Keep cancellation atomic with publication of a new task; an older
        // cancellation must never overwrite the new task's journal.
        let current = self.inner.lock().await;
        let handle = current
            .as_ref()
            .ok_or_else(|| AppError::NotFound("no upgrade task exists".into()))?;
        if handle.task_id != task_id {
            return Err(AppError::coded_conflict(
                "UPGRADE_TASK_CHANGED",
                "the upgrade task has changed",
                serde_json::json!({"taskId": handle.task_id}),
            ));
        }
        handle.cancel().await
    }

    pub async fn snapshot(
        &self,
        task_id: Option<&str>,
    ) -> Result<Option<UpgradeTaskSnapshot>, AppError> {
        if self.storage_fault.load(Ordering::SeqCst) && self.current().await.is_none() {
            return Err(journal_unavailable_error());
        }
        let Some(handle) = self.current().await else {
            return Ok(None);
        };
        if task_id.is_some_and(|expected| expected != handle.task_id) {
            return Err(AppError::NotFound(
                "upgrade task id does not match the current task".into(),
            ));
        }
        let mut snapshot = handle.snapshot().await;
        if self.storage_fault.load(Ordering::SeqCst) {
            // An initial write for a new task may fail before publication,
            // leaving an older result as current. Still expose the global fence.
            snapshot.persistence_error = true;
            snapshot.can_cancel = false;
        }
        Ok(Some(snapshot))
    }
}

fn busy_error() -> AppError {
    AppError::coded_conflict(
        "SERVICE_OPERATION_IN_PROGRESS",
        "a service operation is already in progress",
        serde_json::json!({}),
    )
}

fn journal_unavailable_error() -> AppError {
    AppError::Coded { status: axum::http::StatusCode::SERVICE_UNAVAILABLE, code: "UPGRADE_JOURNAL_UNAVAILABLE",
        message: "upgrade state could not be recovered; inspect the Router service log before another operation".into(), details: serde_json::json!({}) }
}

fn staging_path(task_id: &str) -> PathBuf {
    Path::new(BINARY_INSTALL_PATH).with_file_name(format!("tokenswitch-router.upgrade-{task_id}"))
}

fn backup_staging_path(task_id: &str) -> PathBuf {
    Path::new(BINARY_INSTALL_PATH).with_file_name(format!("tokenswitch-router.backup-{task_id}"))
}

struct StagingFile(PathBuf);
impl Drop for StagingFile {
    fn drop(&mut self) {
        cleanup_tmp(&self.0);
    }
}

async fn run_upgrade(
    download: ReleaseDownload,
    idle: Option<IdleGate>,
    handle: &UpgradeHandle,
) -> Result<(), AppError> {
    let target = Path::new(BINARY_INSTALL_PATH);
    let parent = target
        .parent()
        .ok_or_else(|| AppError::Internal("binary install path has no parent".into()))?;
    tokio::fs::create_dir_all(parent).await.map_err(io_error)?;
    let staging = StagingFile(staging_path(&handle.task_id));
    handle.check_cancelled()?;
    let proof = download.download(&staging.0, handle).await?;
    handle
        .phase(UpgradePhase::Hashing, "checking staged binary SHA-256")
        .await?;
    let sha = verify_staged_binary(&staging.0, proof.as_ref(), &handle.cancel).await?;
    handle
        .phase(
            UpgradePhase::Validating,
            "checking executable, upgrade protocol and database compatibility",
        )
        .await?;
    chmod_exec(&staging.0)?;
    run_check(&staging.0, "--help", SANITY_TIMEOUT, &handle.cancel).await?;
    let build_output = run_check(&staging.0, "build-info", SANITY_TIMEOUT, &handle.cancel).await?;
    let build: UpgradeBuild = serde_json::from_slice(&build_output)
        .map_err(|error| AppError::Internal(format!("invalid target build info: {error}")))?;
    if build.upgrade_protocol_version != UPGRADE_PROTOCOL_VERSION {
        return Err(AppError::Conflict("the release binary does not support resumable Router upgrades; the current binary was not replaced".into()));
    }
    run_check(
        &staging.0,
        "check-db",
        DATABASE_SANITY_TIMEOUT,
        &handle.cancel,
    )
    .await?;
    handle
        .update(|next| {
            next.target = Some(build);
            next.target_sha256 = Some(sha);
            next.append_log(
                UpgradeLogLevel::Success,
                "binary and database compatibility checks passed",
            );
            Ok(())
        })
        .await?;
    if let Some(gate) = idle {
        wait_for_idle(handle, &gate).await?;
    }

    // This durable transition and cancellation acceptance share one mutex.
    // Once it succeeds, no later cancel request can stop installation/restart.
    handle
        .phase(
            UpgradePhase::Installing,
            "installing the new binary and preserving the rollback backup",
        )
        .await?;
    let new_path = staging.0.clone();
    let install_path = target.to_path_buf();
    let task_id = handle.task_id.clone();
    tokio::task::spawn_blocking(move || {
        swap_binary(
            &new_path,
            &install_path,
            Path::new(BINARY_ROLLBACK_PATH),
            &task_id,
        )
    })
    .await
    .map_err(io_error)??;
    handle
        .update(|next| {
            next.binary_replaced = true;
            next.append_log(
                UpgradeLogLevel::Success,
                "new binary installed; rollback backup preserved",
            );
            Ok(())
        })
        .await?;
    std::fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(io_error)?;

    let strategy = RestartStrategy::from_manager(detect_service_status().manager);
    // Persist handoff *before* spawning a detached restart child. Never label
    // a successful spawn as a successful upgrade.
    handle
        .update(|next| {
            next.status = UpgradeStatus::Restarting;
            next.phase = UpgradePhase::Restarting;
            next.progress = None;
            next.append_log(
                UpgradeLogLevel::Info,
                format!(
                    "scheduling restart via {}; waiting for the new process",
                    strategy.label()
                ),
            );
            Ok(())
        })
        .await?;
    schedule_restart(strategy)?;
    Ok(())
}

/// Publish activity and any change of wait state in the same journal write.
async fn publish_idle_wait(
    handle: &UpgradeHandle,
    activity: ActivitySnapshot,
    ready_in: Option<Duration>,
    relax_now: bool,
) -> Result<(), AppError> {
    handle
        .update(|next| {
            if next.status == UpgradeStatus::Cancelling {
                return Err(cancelled_error());
            }
            let Some(wait) = next.idle_wait.as_mut().filter(|wait| !wait.finished) else {
                return Ok(());
            };
            wait.in_flight = activity.in_flight;
            wait.last_activity_at = Some(activity.last_activity_at().to_rfc3339());
            wait.ready_at = ready_in.map(|delay| {
                (chrono::Utc::now() + chrono::Duration::from_std(delay).unwrap_or_default())
                    .to_rfc3339()
            });
            wait.finished = ready_in == Some(Duration::ZERO);
            let reason = wait.finished.then(|| {
                if relax_now || wait.relaxed_at.is_some() {
                    "no AI requests currently in flight".to_owned()
                } else {
                    format!("no AI request for {} minute(s)", wait.minutes)
                }
            });
            if relax_now {
                wait.relaxed_at = Some(chrono::Utc::now().to_rfc3339());
                next.append_log(
                    UpgradeLogLevel::Info,
                    "idle wait relaxed; waiting only for running AI requests to finish",
                );
            }
            if let Some(reason) = reason {
                next.append_log(UpgradeLogLevel::Info, format!("{reason}; installing now"));
            }
            Ok(())
        })
        .await
        .map(|_| ())
}

/// Prefer the full quiet window, then take the first gap between requests.
/// The wait stays cancellable and skippable, with no installation deadline.
async fn wait_for_idle(handle: &UpgradeHandle, gate: &IdleGate) -> Result<(), AppError> {
    let window = Duration::from_secs(u64::from(gate.minutes) * 60);
    let relax_at = tokio::time::Instant::now() + window.max(IDLE_RELAX_AFTER);
    handle
        .update(|next| {
            if next.status == UpgradeStatus::Cancelling || handle.cancel.is_cancelled() {
                return Err(cancelled_error());
            }
            next.phase = UpgradePhase::WaitingIdle;
            next.progress = None;
            let wait = next
                .idle_wait
                .get_or_insert_with(|| UpgradeIdleWait::new(gate.minutes));
            wait.since = Some(chrono::Utc::now().to_rfc3339());
            next.append_log(
                UpgradeLogLevel::Info,
                format!(
                    "new binary is ready; waiting for {} minute(s) without AI requests",
                    gate.minutes
                ),
            );
            Ok(())
        })
        .await?;
    // (busy, last activity mark) last written, and when.
    let mut published: Option<(bool, u64)> = None;
    let mut published_at = tokio::time::Instant::now();
    let mut relaxed = false;
    loop {
        handle.check_cancelled()?;
        if handle.skip_idle.is_cancelled() {
            return Ok(());
        }
        let now = tokio::time::Instant::now();
        let activity = gate.activity.snapshot();
        let remaining = activity.remaining(window);
        let busy = remaining.is_none();
        // Give a full quiet window priority if it ends exactly at the threshold.
        let relax_in = relax_at.saturating_duration_since(now);
        let relax_now = !relaxed && relax_in.is_zero() && remaining != Some(Duration::ZERO);
        relaxed |= relax_now;
        // A running request has no ETA, even after relaxing.
        let ready_in = remaining.map(|quiet_in| quiet_in.min(relax_in));
        let finished = ready_in == Some(Duration::ZERO);
        let key = (busy, activity.last_activity_mark);
        let changed = published != Some(key);
        let busy_flipped = published.is_some_and(|(was_busy, _)| was_busy != busy);
        // While quiet, a change means a short request moved the ready time:
        // publish it so the panel never shows a time that already passed.
        // While busy, the mark moves constantly, so writes are spaced out.
        let publish_activity = changed
            && (published.is_none()
                || !busy
                || busy_flipped
                || published_at.elapsed() >= IDLE_PUBLISH_INTERVAL);
        if relax_now || finished || publish_activity {
            publish_idle_wait(handle, activity, ready_in, relax_now).await?;
            if finished {
                return Ok(());
            }
            published = Some(key);
            published_at = tokio::time::Instant::now();
        }
        let pause = if relaxed {
            RELAXED_IDLE_POLL
        } else {
            remaining.unwrap_or(IDLE_POLL).min(IDLE_POLL).min(relax_in)
        };
        tokio::select! {
            biased;
            _ = handle.cancel.cancelled() => return Err(cancelled_error()),
            _ = handle.skip_idle.cancelled() => return Ok(()),
            _ = tokio::time::sleep_until(now + pause) => {}
        }
    }
}

/// Release CI runs the installed updater's offline verifier on the exact pair it publishes.
pub async fn verify_release_files(asset: &Path, bundle: &Path) -> anyhow::Result<()> {
    let mut bytes = Vec::new();
    tokio::fs::File::open(bundle)
        .await?
        .take(MAX_BUNDLE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    let proof = release_attestation::verify(&bytes)?;
    verify_staged_binary(asset, Some(&proof), &CancellationToken::new()).await?;
    Ok(())
}

async fn verify_staged_binary(
    path: &Path,
    proof: Option<&VerifiedRelease>,
    cancel: &CancellationToken,
) -> Result<String, AppError> {
    if let Some(proof) = proof
        && tokio::fs::metadata(path).await.map_err(io_error)?.len() != proof.size
    {
        return Err(AppError::Internal(
            "staged file differs from the signed release size".into(),
        ));
    }
    let sha = sha256_of_file(path, cancel).await?;
    if let Some(proof) = proof {
        proof
            .check_digest(&sha)
            .map_err(|err| AppError::Internal(err.to_string()))?;
    }
    Ok(sha)
}

fn chmod_exec(path: &Path) -> Result<(), AppError> {
    let mut permissions = std::fs::metadata(path).map_err(io_error)?.permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).map_err(io_error)
}

async fn read_output(pipe: Option<impl AsyncRead + Unpin>) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(pipe) = pipe {
        pipe.take(64 * 1024).read_to_end(&mut bytes).await?;
    }
    Ok(bytes)
}

// Released versions report these three migration-history errors on stderr.
// Other failures (including an unrelated checksum error) are inconclusive.
fn incompatible_database(stderr: &str) -> bool {
    let numbered = |prefix: &str, suffix: &str| {
        stderr
            .split_once(prefix)
            .and_then(|(_, s)| s.split_once(suffix))
            .is_some_and(|(version, _)| version.parse::<i64>().is_ok())
    };
    numbered(
        "database schema version ",
        " is newer than this binary supports",
    ) || numbered(
        "unsupported database migration history: expected version ",
        ", found ",
    ) || numbered("database migration ", " checksum mismatch: expected ")
}

enum CheckFailure {
    Incompatible(String),
    Other(AppError),
}

// Upgrades retain their existing errors. Only rollback distinguishes refusals.
impl From<CheckFailure> for AppError {
    fn from(failure: CheckFailure) -> Self {
        match failure {
            CheckFailure::Incompatible(message) => Self::Internal(message),
            CheckFailure::Other(error) => error,
        }
    }
}

async fn run_check(
    path: &Path,
    argument: &str,
    deadline: Duration,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, CheckFailure> {
    if cancel.is_cancelled() {
        return Err(CheckFailure::Other(cancelled_error()));
    }
    let mut child = Command::new(path)
        .arg(argument)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| CheckFailure::Other(io_error(err)))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = tokio::time::timeout(deadline, async {
            tokio::try_join!(child.wait(), read_output(stdout), read_output(stderr))
        }) => Some(result),
    };
    match result {
        Some(Ok(Ok((status, output, _)))) if status.success() => Ok(output),
        Some(Ok(Ok((status, _, error)))) => {
            let stderr = String::from_utf8_lossy(&error);
            let message = format!("{argument} exited with {status}: {}", stderr.trim());
            if argument == "check-db" && status.code().is_some() && incompatible_database(&stderr) {
                Err(CheckFailure::Incompatible(message))
            } else {
                Err(CheckFailure::Other(AppError::Internal(message)))
            }
        }
        other => {
            // timeout/drop alone does not reliably reap a Tokio child. Both
            // cancellation and deadline paths explicitly kill and wait.
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(CheckFailure::Other(match other {
                None => cancelled_error(),
                Some(Err(_)) => AppError::Internal(format!("{argument} timed out")),
                Some(Ok(Err(error))) => io_error(error),
                _ => unreachable!(),
            }))
        }
    }
}

async fn sanity_exec(path: &Path, database_timeout: Duration) -> Result<(), CheckFailure> {
    let token = CancellationToken::new();
    run_check(path, "--help", SANITY_TIMEOUT, &token).await?;
    run_check(path, "check-db", database_timeout, &token).await?;
    Ok(())
}

pub(super) async fn probe_rollback(path: &Path) -> RollbackInfo {
    let state = match sanity_exec(path, DATABASE_SANITY_TIMEOUT).await {
        Ok(()) => RollbackState::Ready,
        Err(CheckFailure::Incompatible(_)) => RollbackState::Incompatible,
        Err(CheckFailure::Other(_)) => RollbackState::CheckFailed,
    };
    let build = run_check(
        path,
        "build-info",
        SANITY_TIMEOUT,
        &CancellationToken::new(),
    )
    .await
    .ok()
    .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    RollbackInfo { state, build }
}

async fn sha256_of_file(path: &Path, cancel: &CancellationToken) -> Result<String, AppError> {
    let mut file = tokio::fs::File::open(path).await.map_err(io_error)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let count = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(cancelled_error()),
            result = file.read(&mut buffer) => result.map_err(io_error)?,
        };
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn running_executable() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        PathBuf::from("/proc/self/exe")
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::env::current_exe().unwrap_or_else(|_| PathBuf::from(BINARY_INSTALL_PATH))
    }
}

fn swap_binary(
    new_path: &Path,
    target: &Path,
    backup: &Path,
    task_id: &str,
) -> Result<(), AppError> {
    // Copy the old executable to a staged backup, then atomically replace each
    // path. There is never a gap in which the install target is missing.
    let staged_backup = StagingFile(backup_staging_path(task_id));
    if target.exists() {
        std::fs::copy(target, &staged_backup.0).map_err(io_error)?;
        std::fs::File::open(&staged_backup.0)
            .and_then(|file| file.sync_all())
            .map_err(io_error)?;
        std::fs::rename(&staged_backup.0, backup).map_err(io_error)?;
        if let Some(parent) = backup.parent() {
            std::fs::File::open(parent)
                .and_then(|directory| directory.sync_all())
                .map_err(io_error)?;
        }
    }
    std::fs::rename(new_path, target).map_err(io_error)
}

fn cleanup_tmp(file: &Path) {
    if let Err(error) = std::fs::remove_file(file) {
        if error.kind() != std::io::ErrorKind::NotFound {
            warn!(path = %file.display(), %error, "cleanup upgrade file failed");
        }
    }
}

async fn remove_staging(path: &Path) -> Result<(), AppError> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(AppError::coded_conflict(
            "UPGRADE_CLEANUP_FAILED",
            format!("upgrade stopped but the staged file could not be removed: {error}"),
            serde_json::json!({}),
        )),
    }
}

async fn remove_task_staging(task_id: &str) -> Result<(), AppError> {
    let download = remove_staging(&staging_path(task_id)).await;
    let backup = remove_staging(&backup_staging_path(task_id)).await;
    download.and(backup)
}

fn io_error(error: impl std::fmt::Display) -> AppError {
    AppError::Internal(format!("upgrade I/O: {error}"))
}

pub type SharedUpgradeRegistry = Arc<UpgradeRegistry>;

/// Write a program that a test runs next. Another process does the writing: a
/// child forked by a parallel test could still hold our own write descriptor,
/// and running the file would then fail with "text file busy".
#[cfg(test)]
pub(super) fn write_test_program(path: &Path, script: &str) {
    let source = path.with_extension("source");
    std::fs::write(&source, script).unwrap();
    let status = std::process::Command::new("install")
        .args(["-m", "700"])
        .args([source.as_path(), path])
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDirectory;
    use futures_util::poll;

    const NEWER: &str = "database schema version 231 is newer than this binary supports";
    const HISTORY: &str = "unsupported database migration history: expected version 2, found 3";
    const CHECKSUM: &str = "database migration 1 checksum mismatch: expected abc, found def";

    #[test]
    fn published_rollback_errors_match_real_compatibility_failures() {
        let conn = crate::db::Connection::open_in_memory().unwrap();
        crate::schema::apply(&conn).unwrap();
        for sql in [
            "INSERT INTO schema_migrations SELECT MAX(version)+1, 'extra', 'test' FROM schema_migrations",
            "DELETE FROM schema_migrations WHERE version=1",
            "UPDATE schema_migrations SET version=1, checksum='modified' WHERE version=2",
        ] {
            conn.execute(sql, []).unwrap();
            let error = crate::schema::check_compatibility(&conn)
                .unwrap_err()
                .to_string();
            assert!(incompatible_database(&error), "{error}");
        }
        assert!(!incompatible_database(
            "download checksum mismatch: expected abc, found def"
        ));
    }

    fn rollback_files(dir: &TestDirectory, check: &str) -> (PathBuf, PathBuf) {
        let target = dir.path().join("router");
        let bak = dir.path().join("router.bak");
        std::fs::write(&target, "current").unwrap();
        write_test_program(
            &bak,
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n--help) exit 0;;\ncheck-db) {check};;\n*) exit 2;;\nesac\n"
            ),
        );
        (target, bak)
    }

    fn file_snapshot(path: &Path) -> (Vec<u8>, std::time::SystemTime, u32) {
        let meta = std::fs::metadata(path).unwrap();
        (
            std::fs::read(path).unwrap(),
            meta.modified().unwrap(),
            meta.permissions().mode(),
        )
    }

    #[tokio::test]
    async fn compatible_rollback_swaps_files_and_schedules_one_restart() {
        let dir = TestDirectory::new().unwrap();
        let (target, bak) = rollback_files(&dir, "echo checked > \"$0.checked\"");
        let current = file_snapshot(&target);
        let previous = file_snapshot(&bak);
        let registry = UpgradeRegistry::new();
        let mut restarts = 0;
        let response = rollback_at(
            registry.reserve_service_action().await.unwrap(),
            &target,
            &bak,
            DATABASE_SANITY_TIMEOUT,
            || {
                restarts += 1;
                Ok(RestartStrategy::Nohup)
            },
        )
        .await
        .unwrap();
        assert!(response.ok);
        assert!(dir.path().join("router.bak.checked").exists());
        assert_eq!(file_snapshot(&target), previous);
        assert_eq!(file_snapshot(&bak), current);
        assert_eq!(restarts, 1);
        assert!(registry.reserve_service_action().await.is_err());
    }

    #[tokio::test]
    async fn rollback_rechecks_even_after_a_ready_preview() {
        let dir = TestDirectory::new().unwrap();
        let (target, bak) = rollback_files(
            &dir,
            &format!("if test -f \"$0.changed\"; then echo '{NEWER}' >&2; exit 1; fi"),
        );
        let registry = UpgradeRegistry::new();
        let preview = registry.rollback_cache.lookup(&bak).await;
        assert_eq!(preview.state, RollbackState::Ready);
        assert!(preview.build.is_none(), "build-info is optional");
        std::fs::write(dir.path().join("router.bak.changed"), "").unwrap();
        let error = rollback_at(
            registry.reserve_service_action().await.unwrap(),
            &target,
            &bak,
            DATABASE_SANITY_TIMEOUT,
            || panic!("a cached preview cannot authorize rollback"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), Some("ROLLBACK_DATABASE_INCOMPATIBLE"));
    }

    #[tokio::test]
    async fn refused_rollback_preserves_both_files_and_releases_the_operation() {
        let registry = UpgradeRegistry::new();
        for (script, code) in [
            (
                format!("echo '{NEWER}' >&2; exit 1"),
                "ROLLBACK_DATABASE_INCOMPATIBLE",
            ),
            (
                format!("echo '{HISTORY}' >&2; exit 1"),
                "ROLLBACK_DATABASE_INCOMPATIBLE",
            ),
            (
                format!("echo '{CHECKSUM}' >&2; exit 1"),
                "ROLLBACK_DATABASE_INCOMPATIBLE",
            ),
            (
                "echo 'database busy' >&2; exit 1".into(),
                "ROLLBACK_CHECK_FAILED",
            ),
            ("while :; do :; done".into(), "ROLLBACK_CHECK_FAILED"),
            ("exit 0".into(), "ROLLBACK_CHECK_FAILED"),
        ] {
            let dir = TestDirectory::new().unwrap();
            let (target, bak) = rollback_files(&dir, &script);
            if script == "exit 0" {
                std::fs::set_permissions(&bak, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            let current = file_snapshot(&target);
            let previous = file_snapshot(&bak);
            let deadline = if script.starts_with("while") {
                Duration::from_millis(1)
            } else {
                DATABASE_SANITY_TIMEOUT
            };
            let error = rollback_at(
                registry.reserve_service_action().await.unwrap(),
                &target,
                &bak,
                deadline,
                || panic!("refusal must never restart"),
            )
            .await
            .unwrap_err();
            assert_eq!(error.code(), Some(code), "{error}");
            assert!(matches!(
                error,
                AppError::Coded {
                    status: axum::http::StatusCode::CONFLICT,
                    ..
                }
            ));
            if script.starts_with("while") {
                assert!(error.to_string().contains("check-db timed out"));
            }
            assert_eq!(file_snapshot(&target), current);
            assert_eq!(file_snapshot(&bak), previous);
            assert!(registry.reserve_service_action().await.is_ok());
        }
    }

    fn idle_task(minutes: u32) -> (UpgradeHandle, IdleGate) {
        let handle = UpgradeHandle::new(
            UpgradeTaskSnapshot::with_idle_wait("boot", Some("operator".into()), Some(minutes)),
            None,
            Arc::default(),
        );
        let gate = IdleGate {
            minutes,
            activity: Arc::new(ServiceActivity::default()),
        };
        (handle, gate)
    }

    #[tokio::test(start_paused = true)]
    async fn idle_wait_holds_while_requests_run_and_restarts_the_window() {
        let (handle, gate) = idle_task(1);
        gate.activity.begin();
        let activity = gate.activity.clone();
        let worker = handle.clone();
        let wait = tokio::spawn(async move { wait_for_idle(&worker, &gate).await });
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert!(!wait.is_finished());
        let snapshot = handle.snapshot().await;
        assert_eq!(snapshot.phase, UpgradePhase::WaitingIdle);
        assert!(snapshot.can_cancel);
        let idle = snapshot.idle_wait.unwrap();
        assert_eq!(idle.in_flight, 1);
        assert!(idle.ready_at.is_none());

        activity.end();
        tokio::time::sleep(Duration::from_secs(50)).await;
        assert!(!wait.is_finished());
        // A short request restarts the quiet window.
        activity.begin();
        activity.end();
        tokio::time::sleep(Duration::from_secs(59)).await;
        assert!(!wait.is_finished());
        tokio::time::timeout(Duration::from_secs(2), wait)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let snapshot = handle.snapshot().await;
        assert!(snapshot.idle_wait.unwrap().relaxed_at.is_none());
        assert_eq!(
            snapshot.logs.last().unwrap().message,
            "no AI request for 1 minute(s); installing now"
        );
        // The phase is still waiting until installation takes the task lock;
        // a late "upgrade now" must not claim this install for an admin.
        assert_eq!(
            handle.skip_idle_wait("operator").await.unwrap_err().code(),
            Some("UPGRADE_NOT_WAITING")
        );
        assert!(!handle.snapshot().await.idle_wait.unwrap().skipped);
    }

    #[tokio::test(start_paused = true)]
    async fn idle_wait_relaxes_once_and_takes_the_first_gap_after_overlapping_requests() {
        for (minutes, threshold) in [(1, 600), (30, 1800)] {
            let (handle, gate) = idle_task(minutes);
            gate.activity.begin();
            let mut wait = std::pin::pin!(wait_for_idle(&handle, &gate));
            assert!(poll!(&mut wait).is_pending());
            tokio::time::sleep(Duration::from_secs(threshold - 1)).await;
            gate.activity.begin();
            assert!(poll!(&mut wait).is_pending());
            let before = handle.snapshot().await.idle_wait.unwrap();
            assert!(before.relaxed_at.is_none());
            assert_eq!(before.in_flight, 2);

            gate.activity.end();
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(poll!(&mut wait).is_pending());
            let idle = handle.snapshot().await.idle_wait.unwrap();
            assert!(idle.relaxed_at.is_some());
            assert_eq!(idle.in_flight, 1);
            assert!(!idle.finished);

            // More traffic cannot restart the original quiet window.
            gate.activity.begin();
            gate.activity.end();
            tokio::time::sleep(Duration::from_secs(3600)).await;
            assert!(poll!(&mut wait).is_pending());
            gate.activity.end();
            tokio::time::timeout(Duration::from_millis(300), wait)
                .await
                .unwrap()
                .unwrap();
            let snapshot = handle.snapshot().await;
            let done = snapshot.idle_wait.unwrap();
            assert_eq!(done.relaxed_at, idle.relaxed_at);
            assert!(done.finished && !done.skipped);
            assert_eq!(done.in_flight, 0);
            assert_eq!(
                snapshot
                    .logs
                    .iter()
                    .filter(|line| line.message.contains("idle wait relaxed"))
                    .count(),
                1
            );
            assert_eq!(
                snapshot.logs.last().unwrap().message,
                "no AI requests currently in flight; installing now"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn idle_wait_at_threshold_prefers_a_full_window_but_accepts_a_short_gap() {
        for recent_request in [false, true] {
            let (handle, gate) = idle_task(10);
            let mut wait = std::pin::pin!(wait_for_idle(&handle, &gate));
            assert!(poll!(&mut wait).is_pending());
            tokio::time::sleep(Duration::from_secs(599)).await;
            if recent_request {
                gate.activity.begin();
                gate.activity.end();
            }
            assert!(poll!(&mut wait).is_pending());
            tokio::time::timeout(Duration::from_millis(1100), wait)
                .await
                .unwrap()
                .unwrap();
            let idle = handle.snapshot().await.idle_wait.unwrap();
            assert_eq!(idle.relaxed_at.is_some(), recent_request);
            assert!(idle.finished);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn idle_wait_can_be_skipped_or_cancelled_before_and_after_relaxing() {
        for seconds in [10, 601] {
            for skip in [true, false] {
                let (handle, gate) = idle_task(1);
                gate.activity.begin();
                let mut wait = std::pin::pin!(wait_for_idle(&handle, &gate));
                assert!(poll!(&mut wait).is_pending());
                tokio::time::sleep(Duration::from_secs(seconds)).await;
                assert!(poll!(&mut wait).is_pending());
                let idle = handle.snapshot().await.idle_wait.unwrap();
                assert_eq!(idle.relaxed_at.is_some(), seconds >= 600);
                if skip {
                    let skipped = handle.skip_idle_wait("operator").await.unwrap();
                    assert!(skipped.idle_wait.unwrap().skipped);
                    wait.await.unwrap();
                    continue;
                }
                handle.cancel().await.unwrap();
                assert!(wait.await.is_err());
                handle
                    .finish(UpgradeStatus::Cancelled, None, "cancelled")
                    .await;
                // Older binaries cannot parse the waiting phase in a finished journal.
                let finished = handle.snapshot().await;
                assert_eq!(finished.phase, UpgradePhase::Validating);
                assert!(
                    !serde_json::to_string(&finished)
                        .unwrap()
                        .contains("waiting_idle")
                );
                assert_eq!(
                    handle.skip_idle_wait("operator").await.unwrap_err().code(),
                    Some("UPGRADE_NOT_WAITING")
                );
            }
        }
    }

    #[tokio::test]
    async fn signed_candidate_size_and_digest_are_checked_while_the_file_is_still_nonexecutable() {
        let path = std::env::temp_dir().join(format!("router-staged-proof-{}", Uuid::new_v4()));
        let staging = StagingFile(path.clone());
        let bytes = b"\x7fELFfixture";
        tokio::fs::write(&path, bytes).await.unwrap();
        let proof = VerifiedRelease {
            size: bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(bytes)),
        };
        let cancel = CancellationToken::new();
        assert_eq!(
            verify_staged_binary(&path, Some(&proof), &cancel)
                .await
                .unwrap(),
            proof.sha256
        );
        tokio::fs::write(&path, b"\x7fELFchanged").await.unwrap();
        assert!(
            verify_staged_binary(&path, Some(&proof), &cancel)
                .await
                .unwrap_err()
                .to_string()
                .contains("SHA-256")
        );
        tokio::fs::write(&path, b"\x7fELF").await.unwrap();
        assert!(
            verify_staged_binary(&path, Some(&proof), &cancel)
                .await
                .unwrap_err()
                .to_string()
                .contains("size")
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o111,
            0
        );
        drop(staging);
        assert!(!path.exists());
    }

    /// A loopback port nothing listens on: probes are refused at once.
    async fn closed_port() -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        address
    }

    #[tokio::test]
    async fn a_process_that_never_becomes_ready_fails_and_unblocks_rollback() {
        let registry = UpgradeRegistry::new();
        let mut snapshot = UpgradeTaskSnapshot::new("old-boot", None);
        snapshot.status = UpgradeStatus::Restarting;
        snapshot.phase = UpgradePhase::Verifying;
        snapshot.binary_replaced = true;
        *registry.inner.lock().await = Some(UpgradeHandle::new(snapshot, None, Arc::default()));
        assert!(registry.reserve_service_action().await.is_err());

        let (http, ssh) = (closed_port().await, closed_port().await);
        registry
            .confirm_after_startup_within(http, ssh, Duration::ZERO)
            .await
            .unwrap();
        let task = registry.current().await.unwrap().snapshot().await;
        assert_eq!(task.status, UpgradeStatus::Failed);
        assert!(task.binary_replaced, "rollback needs the installed fact");
        assert!(task.error.unwrap().contains("HTTP/database and SSH"));
        assert!(registry.reserve_service_action().await.is_ok());
    }

    #[tokio::test]
    async fn ssh_readiness_needs_the_server_banner_not_just_a_bound_port() {
        // Bound but never accepting: the kernel backlog completes the TCP
        // handshake, yet no SSH server speaks.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        assert!(!ssh_banner_ready(silent.local_addr().unwrap()).await);
        assert!(!ssh_banner_ready(closed_port().await).await);

        let serving = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = serving.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let (mut socket, _) = serving.accept().await.unwrap();
            socket.write_all(b"SSH-2.0-test\r\n").await.unwrap();
        });
        assert!(ssh_banner_ready(address).await);
    }

    #[test]
    fn a_restarted_process_never_reuses_a_served_revision() {
        assert!(restarted_revision(7) > 7);
        assert_eq!(restarted_revision(u64::MAX - 1), u64::MAX);
    }

    #[tokio::test]
    async fn service_actions_share_the_upgrade_exclusion_lock() {
        let registry = UpgradeRegistry::new();
        let operation = registry.reserve_service_action().await.unwrap();
        assert_eq!(
            registry
                .reserve_service_action()
                .await
                .err()
                .unwrap()
                .code(),
            Some("SERVICE_OPERATION_IN_PROGRESS")
        );
        drop(operation);
        assert!(registry.reserve_service_action().await.is_ok());
    }

    #[tokio::test]
    async fn stale_cancellation_cannot_replace_a_new_task_journal() {
        let root =
            std::env::temp_dir().join(format!("router-upgrade-stale-cancel-{}", Uuid::new_v4()));
        let path = root.join("current.json");
        let registry = UpgradeRegistry::empty(Some(path.clone()));
        let old = UpgradeTaskSnapshot::new("old-boot", None);
        let old_id = old.task_id;
        let snapshot = UpgradeTaskSnapshot::new("new-boot", None);
        let task_id = snapshot.task_id.clone();
        let handle = UpgradeHandle::new(snapshot, Some(path.clone()), Arc::default());
        handle.update(|_| Ok(())).await.unwrap();
        *registry.inner.lock().await = Some(handle);
        assert_eq!(
            registry.cancel(&old_id).await.unwrap_err().code(),
            Some("UPGRADE_TASK_CHANGED")
        );
        assert_eq!(load_snapshot(path).await.unwrap().unwrap().task_id, task_id);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_corrupt_journal_fences_actions_without_blocking_router_startup() {
        let root = std::env::temp_dir().join(format!("router-upgrade-corrupt-{}", Uuid::new_v4()));
        std::fs::create_dir_all(root.join("upgrade")).unwrap();
        std::fs::write(root.join("upgrade/current.json"), b"invalid journal").unwrap();
        let registry = UpgradeRegistry::open(&root).await;
        assert_eq!(
            registry.snapshot(None).await.unwrap_err().code(),
            Some("UPGRADE_JOURNAL_UNAVAILABLE")
        );
        assert_eq!(
            registry
                .reserve_service_action()
                .await
                .err()
                .unwrap()
                .code(),
            Some("UPGRADE_JOURNAL_UNAVAILABLE")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_new_task_write_failure_is_visible_with_an_older_result() {
        let registry = UpgradeRegistry::new();
        let mut previous = UpgradeTaskSnapshot::new("old-boot", None);
        previous.status = UpgradeStatus::Cancelled;
        previous.can_cancel = false;
        let handle = UpgradeHandle::new(previous, None, registry.storage_fault.clone());
        *registry.inner.lock().await = Some(handle);
        registry.storage_fault.store(true, Ordering::SeqCst);
        let snapshot = registry.snapshot(None).await.unwrap().unwrap();
        assert!(snapshot.persistence_error);
        assert!(!snapshot.can_cancel);
        assert_eq!(
            registry
                .reserve_service_action()
                .await
                .err()
                .unwrap()
                .code(),
            Some("UPGRADE_JOURNAL_UNAVAILABLE")
        );
    }
}

pub async fn rollback_to_previous_binary(
    operation: ServiceActionGuard,
) -> Result<RollbackResponse, AppError> {
    rollback_at(
        operation,
        Path::new(BINARY_INSTALL_PATH),
        Path::new(BINARY_ROLLBACK_PATH),
        DATABASE_SANITY_TIMEOUT,
        || {
            let strategy = RestartStrategy::from_manager(detect_service_status().manager);
            schedule_restart(strategy)?;
            Ok(strategy)
        },
    )
    .await
}

async fn rollback_at(
    operation: ServiceActionGuard,
    target: &Path,
    bak: &Path,
    database_timeout: Duration,
    restart: impl FnOnce() -> Result<RestartStrategy, AppError>,
) -> Result<RollbackResponse, AppError> {
    // Never trust a preview. Even chmod would mutate the backup on refusal.
    sanity_exec(bak, database_timeout)
        .await
        .map_err(|failure| {
            let code = match failure {
                CheckFailure::Incompatible(_) => "ROLLBACK_DATABASE_INCOMPATIBLE",
                CheckFailure::Other(_) => "ROLLBACK_CHECK_FAILED",
            };
            AppError::coded_conflict(
                code,
                AppError::from(failure).to_string(),
                serde_json::Value::Null,
            )
        })?;

    let rollback_tmp = target.with_file_name(format!(
        "tokenswitch-router.rollback-current-{}",
        Uuid::new_v4()
    ));
    if target.exists() {
        std::fs::rename(target, &rollback_tmp)
            .map_err(|err| AppError::Internal(format!("stage current binary failed: {err}")))?;
    }
    if let Err(err) = std::fs::rename(bak, target) {
        if rollback_tmp.exists() {
            let _ = std::fs::rename(&rollback_tmp, target);
        }
        return Err(AppError::Internal(format!(
            "restore rollback backup failed: {err}"
        )));
    }
    if rollback_tmp.exists() {
        if let Err(err) = std::fs::rename(&rollback_tmp, bak) {
            warn!(
                current = %rollback_tmp.display(),
                backup = %bak.display(),
                error = %err,
                "failed to preserve replaced binary as rollback backup"
            );
            cleanup_tmp(&rollback_tmp);
        }
    }
    let strategy = restart()?;
    operation.restart_scheduled();
    Ok(RollbackResponse {
        ok: true,
        strategy: strategy.label().to_string(),
        backup_path: bak.display().to_string(),
    })
}
