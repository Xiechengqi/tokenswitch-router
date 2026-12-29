use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OnceCell};

use crate::error::AppError;

pub const SERVICE_UNIT: &str = "tokenswitch-router.service";
pub const BINARY_INSTALL_PATH: &str = "/usr/local/bin/tokenswitch-router";
pub const BINARY_ROLLBACK_PATH: &str = "/usr/local/bin/tokenswitch-router.bak";
pub const SERVICE_LOG_PATH: &str = "/var/log/tokenswitch-router.log";
pub const RELEASE_BINARY_URL: &str = "https://github.com/Xiechengqi/tokenswitch-router/releases/download/latest/tokenswitch-router-linux-amd64";

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServiceManager {
    Systemd,
    Nohup,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildInfo {
    pub version: &'static str,
    pub commit: &'static str,
    pub build_time: &'static str,
    pub upgrade_protocol_version: u32,
}

pub fn build_info() -> BuildInfo {
    BuildInfo {
        version: env!("CARGO_PKG_VERSION"),
        commit: option_env!("GIT_COMMIT").unwrap_or("dev"),
        build_time: option_env!("BUILD_TIME").unwrap_or("unknown"),
        upgrade_protocol_version: crate::admin::upgrade_task::UPGRADE_PROTOCOL_VERSION,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStatus {
    pub manager: ServiceManager,
    pub active: bool,
    pub unit_name: Option<&'static str>,
    pub active_state: Option<String>,
    pub unit_file_state: Option<String>,
}

/// Inspect systemd for the configured unit. Returns `ServiceManager::Systemd`
/// only when `systemctl show` reports the unit exists and is currently
/// active; everything else falls back to nohup mode.
pub fn detect_service_status() -> ServiceStatus {
    let output = Command::new("systemctl")
        .args([
            "--no-pager",
            "show",
            "--property=ActiveState",
            "--property=UnitFileState",
            "--property=LoadState",
            SERVICE_UNIT,
        ])
        .output();

    let Ok(output) = output else {
        return nohup_status();
    };
    if !output.status.success() {
        return nohup_status();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut active_state = None;
    let mut unit_file_state = None;
    let mut load_state = None;
    for line in stdout.lines() {
        if let Some(v) = line.strip_prefix("ActiveState=") {
            active_state = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("UnitFileState=") {
            unit_file_state = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("LoadState=") {
            load_state = Some(v.to_string());
        }
    }
    let loaded_known = load_state
        .as_deref()
        .map(|s| s != "not-found" && s != "masked")
        .unwrap_or(false);
    if !loaded_known {
        return nohup_status();
    }
    let active = active_state.as_deref() == Some("active");
    ServiceStatus {
        manager: ServiceManager::Systemd,
        active,
        unit_name: Some(SERVICE_UNIT),
        active_state,
        unit_file_state,
    }
}

fn nohup_status() -> ServiceStatus {
    ServiceStatus {
        manager: ServiceManager::Nohup,
        active: true,
        unit_name: None,
        active_state: Some("running".into()),
        unit_file_state: None,
    }
}

// A public request must not launch systemctl. The running process can tell
// whether it belongs to our systemd unit without exposing the unit's details.
pub fn public_service_status() -> ServiceStatus {
    if std::fs::read_to_string("/proc/self/cgroup").is_ok_and(|groups| {
        groups
            .lines()
            .any(|line| line.split('/').any(|part| part == SERVICE_UNIT))
    }) {
        ServiceStatus {
            manager: ServiceManager::Systemd,
            active_state: Some("active".into()),
            ..nohup_status()
        }
    } else {
        nohup_status()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RollbackState {
    Ready,
    Incompatible,
    CheckFailed,
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RollbackBuild {
    version: String,
    commit: String,
    build_time: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RollbackInfo {
    pub(super) state: RollbackState,
    #[serde(flatten)]
    pub(super) build: Option<RollbackBuild>,
}

struct CachedRollback {
    key: (SystemTime, u64),
    result: Arc<OnceCell<RollbackInfo>>,
}

#[derive(Default)]
pub struct RollbackCache(Mutex<Option<CachedRollback>>);

impl RollbackCache {
    pub async fn preview(&self, is_admin: bool, path: &Path) -> Option<RollbackInfo> {
        if !is_admin {
            return None;
        }
        tokio::time::timeout(Duration::from_secs(3), self.lookup(path))
            .await
            .ok()
    }

    pub(super) async fn lookup(&self, path: &Path) -> RollbackInfo {
        let failed = RollbackInfo {
            state: RollbackState::CheckFailed,
            build: None,
        };
        let key = match tokio::fs::metadata(path).await {
            Ok(meta) => match meta.modified() {
                Ok(time) => (time, meta.len()),
                Err(_) => return failed,
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                *self.0.lock().await = None;
                return RollbackInfo {
                    state: RollbackState::Missing,
                    build: None,
                };
            }
            Err(_) => return failed,
        };
        let path = path.to_owned();
        self.check(
            key,
            async move { super::upgrade::probe_rollback(&path).await },
        )
        .await
        .unwrap_or(failed)
    }

    async fn check(
        &self,
        key: (SystemTime, u64),
        probe: impl Future<Output = RollbackInfo> + Send + 'static,
    ) -> Option<RollbackInfo> {
        let mut cache = self.0.lock().await;
        if let Some(entry) = cache.as_ref() {
            if entry.key != key
                || entry
                    .result
                    .get()
                    .is_some_and(|info| info.state == RollbackState::CheckFailed)
            {
                *cache = None;
            }
        }
        let entry = cache.get_or_insert_with(|| CachedRollback {
            key,
            result: Arc::default(),
        });
        if let Some(info) = entry.result.get() {
            return Some(info.clone());
        }
        let result = entry.result.clone();
        drop(cache);
        // Only the HTTP waiter times out. A detached task owns the child until
        // run_check has waited for it, even if every request has gone away.
        tokio::spawn(async move { result.get_or_init(|| probe).await.clone() })
            .await
            .ok()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestReleaseMeta {
    pub binary_url: String,
    pub available: bool,
    pub etag: Option<String>,
    pub content_length: Option<u64>,
    pub error: Option<String>,
}

pub async fn fetch_latest_release_meta(client: &reqwest::Client) -> LatestReleaseMeta {
    let mut meta = LatestReleaseMeta {
        binary_url: RELEASE_BINARY_URL.to_string(),
        available: false,
        etag: None,
        content_length: None,
        error: None,
    };
    match client
        .head(RELEASE_BINARY_URL)
        .timeout(Duration::from_secs(8))
        .send()
        .await
    {
        Ok(resp) => {
            if resp.status().is_success() || resp.status().is_redirection() {
                meta.available = true;
                if let Some(value) = resp.headers().get("etag") {
                    meta.etag = value.to_str().ok().map(str::to_string);
                }
                if let Some(value) = resp.headers().get("content-length") {
                    meta.content_length = value.to_str().ok().and_then(|v| v.trim().parse().ok());
                }
            } else {
                meta.error = Some(format!("HTTP {}", resp.status()));
            }
        }
        Err(err) => {
            meta.error = Some(err.to_string());
        }
    }
    meta
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionResponse {
    pub version: &'static str,
    pub commit: &'static str,
    pub build_time: &'static str,
    pub binary_path: &'static str,
    pub rollback_path: &'static str,
    pub rollback_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollback: Option<RollbackInfo>,
    pub uptime_secs: u64,
    pub service: ServiceStatus,
    pub latest: LatestReleaseMeta,
}

pub fn uptime_secs_from(start: Instant) -> u64 {
    start.elapsed().as_secs()
}

pub fn ensure_binary_writable() -> Result<(), AppError> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = match std::fs::metadata(BINARY_INSTALL_PATH) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(AppError::Internal(format!(
                "stat {BINARY_INSTALL_PATH} failed: {err}"
            )));
        }
    };
    let mode = metadata.permissions().mode();
    if mode & 0o200 == 0 {
        return Err(AppError::Forbidden(format!(
            "binary at {BINARY_INSTALL_PATH} is not writable by this process"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDirectory;
    use std::fs;

    fn backup(dir: &TestDirectory) -> std::path::PathBuf {
        let path = dir.path().join("router.bak");
        crate::admin::upgrade::write_test_program(
            &path,
            r#"#!/bin/sh
echo "$1" >> "$0.calls"
case "$1" in
  --help) exit 0;;
  check-db)
    if test -f "$0.busy"; then echo busy >&2; exit 1; fi
    if test -f "$0.newer"; then echo 'database schema version 231 is newer than this binary supports' >&2; exit 1; fi;;
  build-info) echo '{"version":"1.2","commit":"1a2b3c4","buildTime":"2026-12-28T18:20:00Z","upgradeProtocolVersion":1}';;
  *) exit 2;;
esac
"#,
        );
        path
    }

    #[tokio::test]
    async fn public_version_omits_rollback_and_does_not_probe_the_backup() {
        let dir = TestDirectory::new().unwrap();
        let bak = backup(&dir);
        let cache = RollbackCache::default();
        let response = VersionResponse {
            version: "2",
            commit: "current",
            build_time: "now",
            binary_path: "router",
            rollback_path: "router.bak",
            rollback_available: true,
            rollback: cache.preview(false, &bak).await,
            uptime_secs: 1,
            service: public_service_status(),
            latest: LatestReleaseMeta {
                binary_url: String::new(),
                available: false,
                etag: None,
                content_length: None,
                error: None,
            },
        };
        let json = serde_json::to_value(response).unwrap();
        assert!(json.get("rollback").is_none());
        assert_eq!(json["rollbackAvailable"], true);
        assert_eq!(json["rollbackPath"], "router.bak");
        assert!(!dir.path().join("router.bak.calls").exists());
        assert!(cache.preview(true, &bak).await.is_some());
        assert!(cache.preview(false, &bak).await.is_none());
    }

    #[tokio::test]
    async fn preview_shares_one_probe_until_mtime_or_size_changes() {
        let dir = TestDirectory::new().unwrap();
        let cache = RollbackCache::default();
        let bak = backup(&dir);
        let calls = || fs::read_to_string(dir.path().join("router.bak.calls")).unwrap();
        let read = || cache.lookup(&bak);
        let (a, b, c) = tokio::join!(read(), read(), read());
        for info in [a, b, c, read().await] {
            assert_eq!(
                serde_json::to_value(info).unwrap(),
                serde_json::json!({
                    "state": "ready", "version": "1.2", "commit": "1a2b3c4", "buildTime": "2026-12-28T18:20:00Z"
                })
            );
        }
        assert_eq!(calls(), "--help\ncheck-db\nbuild-info\n");

        fs::write(dir.path().join("router.bak.newer"), "").unwrap();
        let fixed = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let set_time = || fs::File::open(&bak).unwrap().set_modified(fixed).unwrap();
        set_time();
        for _ in 0..2 {
            assert_eq!(read().await.state, RollbackState::Incompatible);
        }
        assert_eq!(calls().lines().count(), 6);
        let script = fs::read_to_string(&bak).unwrap();
        crate::admin::upgrade::write_test_program(&bak, &(script + "\n"));
        set_time();
        assert_eq!(read().await.state, RollbackState::Incompatible);
        assert_eq!(calls().lines().count(), 9);
        fs::remove_file(&bak).unwrap();
        assert_eq!(read().await.state, RollbackState::Missing);
        assert_eq!(calls().lines().count(), 9);
    }

    #[tokio::test]
    async fn preview_retries_a_failed_check_for_the_same_file() {
        let dir = TestDirectory::new().unwrap();
        let cache = RollbackCache::default();
        let bak = backup(&dir);
        let busy = dir.path().join("router.bak.busy");
        fs::write(&busy, "").unwrap();
        assert_eq!(cache.lookup(&bak).await.state, RollbackState::CheckFailed);
        fs::remove_file(busy).unwrap();
        assert_eq!(cache.lookup(&bak).await.state, RollbackState::Ready);
    }

    #[tokio::test(start_paused = true)]
    async fn timing_out_the_only_waiter_keeps_the_probe_running() {
        let cache = RollbackCache::default();
        let key = (SystemTime::UNIX_EPOCH, 1);
        let (finish, wait) = tokio::sync::oneshot::channel();
        let probe = cache.check(key, async move {
            wait.await.unwrap();
            RollbackInfo {
                state: RollbackState::Ready,
                build: None,
            }
        });
        assert!(
            tokio::time::timeout(Duration::from_secs(3), probe)
                .await
                .is_err()
        );
        finish.send(()).unwrap();
        let info = cache
            .check(key, async { panic!("unexpected second probe") })
            .await
            .unwrap();
        assert_eq!(info.state, RollbackState::Ready);
    }
}
