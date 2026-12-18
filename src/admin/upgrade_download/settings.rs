use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::{MAX_BYTES_PER_SECOND, proxy_prefix};
use crate::{error::AppError, secure_file::atomic_replace_file_mode};

const FILE_NAME: &str = "upgrade-download-settings.json";
// Kept apart from the download file: that format denies unknown fields, so a
// rolled-back Router could no longer read it (and its upgrade dialog would
// refuse to open) if this group lived there.
const IDLE_FILE_NAME: &str = "upgrade-idle-settings.json";
pub const MAX_IDLE_MINUTES: u32 = 24 * 60;
// The Router already holds a process lock on its data directory. Keep each
// browser's read/modify/write together even if its HTTP request disconnects.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
enum RateUnit {
    #[default]
    #[serde(rename = "B/s")]
    Bytes,
    #[serde(rename = "KiB/s")]
    Kib,
    #[serde(rename = "MiB/s")]
    Mib,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rate {
    value: Option<u64>,
    unit: RateUnit,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ProxyMode {
    #[default]
    Direct,
    Sina,
    Custom,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Proxy {
    mode: ProxyMode,
    custom_url: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadSettings {
    #[serde(default)]
    revision: u64,
    rate: Rate,
    proxy: Proxy,
}

/// Wait until no AI request has run for `minutes` before installing and
/// restarting. `None` upgrades right away.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IdleSettings {
    minutes: Option<u32>,
}

impl IdleSettings {
    fn validate(&self) -> Result<(), AppError> {
        if self
            .minutes
            .is_some_and(|minutes| !(1..=MAX_IDLE_MINUTES).contains(&minutes))
        {
            return Err(AppError::BadRequest(format!(
                "upgrade idle wait must be 1 to {MAX_IDLE_MINUTES} minutes"
            )));
        }
        Ok(())
    }
}

/// What the admin API returns: both files under the download file's revision.
#[derive(Serialize)]
pub struct UpgradeSettings {
    #[serde(flatten)]
    download: DownloadSettings,
    idle: IdleSettings,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsPatch {
    expected_revision: Option<u64>,
    rate: Option<Rate>,
    proxy: Option<Proxy>,
    idle: Option<IdleSettings>,
}

impl DownloadSettings {
    fn validate(&mut self) -> Result<(), AppError> {
        let multiplier = match self.rate.unit {
            RateUnit::Bytes => 1,
            RateUnit::Kib => 1024,
            RateUnit::Mib => 1024 * 1024,
        };
        if self
            .rate
            .value
            .is_some_and(|v| !(1..=MAX_BYTES_PER_SECOND / multiplier).contains(&v))
        {
            return Err(AppError::BadRequest(
                "invalid upgrade download speed limit".into(),
            ));
        }
        if let Some(raw) = &self.proxy.custom_url {
            self.proxy.custom_url =
                Some(proxy_prefix(raw)?.as_str().trim_end_matches('/').to_owned());
        } else if matches!(self.proxy.mode, ProxyMode::Custom) {
            return Err(AppError::BadRequest(
                "a custom download proxy requires an HTTPS prefix".into(),
            ));
        }
        Ok(())
    }
}

fn storage_error(error: impl std::fmt::Display) -> AppError {
    AppError::Internal(format!("Router upgrade download settings: {error}"))
}

fn read(path: &Path) -> Result<DownloadSettings, AppError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(DownloadSettings::default()),
        Err(error) => return Err(storage_error(error)),
    };
    // A serialized setting contains at most one 2048-byte URL.
    let mut bytes = Vec::new();
    file.take(8193)
        .read_to_end(&mut bytes)
        .map_err(storage_error)?;
    if bytes.len() > 8192 {
        return Err(storage_error("settings file is too large"));
    }
    let mut settings: DownloadSettings = serde_json::from_slice(&bytes).map_err(storage_error)?;
    settings.validate().map_err(storage_error)?;
    Ok(settings)
}

fn read_idle(path: &Path) -> Result<IdleSettings, AppError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(IdleSettings::default()),
        Err(error) => return Err(storage_error(error)),
    };
    let mut bytes = Vec::new();
    file.take(1025)
        .read_to_end(&mut bytes)
        .map_err(storage_error)?;
    if bytes.len() > 1024 {
        return Err(storage_error("idle settings file is too large"));
    }
    let settings: IdleSettings = serde_json::from_slice(&bytes).map_err(storage_error)?;
    settings.validate().map_err(storage_error)?;
    Ok(settings)
}

fn read_all(data_dir: &Path) -> Result<UpgradeSettings, AppError> {
    Ok(UpgradeSettings {
        download: read(&data_dir.join(FILE_NAME))?,
        idle: read_idle(&data_dir.join(IDLE_FILE_NAME))?,
    })
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), AppError> {
    atomic_replace_file_mode(
        path,
        &serde_json::to_vec(value).map_err(storage_error)?,
        0o600,
    )
    .map_err(storage_error)
}

pub async fn load(data_dir: PathBuf) -> Result<UpgradeSettings, AppError> {
    tokio::task::spawn_blocking(move || read_all(&data_dir))
        .await
        .map_err(storage_error)?
}

pub async fn update(data_dir: PathBuf, patch: SettingsPatch) -> Result<UpgradeSettings, AppError> {
    tokio::task::spawn_blocking(move || {
        let _lock = WRITE_LOCK.lock().map_err(storage_error)?;
        let UpgradeSettings {
            download: mut settings,
            mut idle,
        } = read_all(&data_dir)?;
        if patch
            .expected_revision
            .is_some_and(|revision| revision != settings.revision)
        {
            return Err(AppError::coded_conflict(
                "UPGRADE_SETTINGS_CHANGED",
                "upgrade download settings changed",
                serde_json::json!({ "revision": settings.revision }),
            ));
        }
        if patch.rate.is_none() && patch.proxy.is_none() && patch.idle.is_none() {
            return Err(AppError::BadRequest(
                "expected a rate, proxy or idle setting".into(),
            ));
        }
        if let Some(rate) = patch.rate {
            settings.rate = rate;
        }
        if let Some(proxy) = patch.proxy {
            settings.proxy = proxy;
        }
        settings.validate()?;
        let idle_changed = patch.idle.is_some();
        if let Some(next) = patch.idle {
            next.validate()?;
            idle = next;
        }
        settings.revision = settings
            .revision
            .checked_add(1)
            .ok_or_else(|| storage_error("revision overflow"))?;
        // Write the idle group first: the download file carries the shared
        // revision, so a failure between the two writes is retried rather
        // than silently acknowledged.
        if idle_changed {
            write_json(&data_dir.join(IDLE_FILE_NAME), &idle)?;
        }
        write_json(&data_dir.join(FILE_NAME), &settings)?;
        Ok(UpgradeSettings {
            download: settings,
            idle,
        })
    })
    .await
    .map_err(storage_error)?
}
