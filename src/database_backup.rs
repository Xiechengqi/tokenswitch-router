//! Online copies of the business database. Never open the live file with File:
//! closing even an unrelated descriptor drops this process's SQLite record locks.
pub(crate) mod offsite;

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Seek};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, NaiveDateTime, Utc};
use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::{
    ServerState,
    api::require_admin_session,
    config::{Config, DatabaseMode},
    error::AppError,
    secure_file,
};

pub(crate) type Alerts = (Result<Option<Warning>>, Option<offsite::Warning>);

pub(crate) const KIND: &str = "database_backup_stale";
const HOUR: i64 = 3600;
const FORMAT: &str = "%Y%m%dT%H%M%SZ";
const TEMP: &str = ".router-backup-";
const KEYS: [&str; 3] = [
    "market-payment-master-key",
    "token-market-master-key",
    "request-moderation-master-key",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    Daily,
    /// Started by an administrator. Kept apart so that pressing the button
    /// several times cannot push out the copies of earlier days.
    Manual,
    BeforeMigration,
}

impl Kind {
    const ALL: [Self; 3] = [Self::Daily, Self::Manual, Self::BeforeMigration];

    fn name(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Manual => "manual",
            Self::BeforeMigration => "before-migration",
        }
    }

    fn keep(self) -> usize {
        match self {
            Self::Daily => 7,
            Self::Manual | Self::BeforeMigration => 3,
        }
    }
}

fn parse_name(name: &str) -> Option<(i64, Kind, u32)> {
    let (time, tail) = name.strip_suffix(".db.zst")?.split_once('-')?;
    let (kind, version) = tail.rsplit_once('-')?;
    let kind = match kind {
        "daily" => Kind::Daily,
        "manual" => Kind::Manual,
        "before-migration" => Kind::BeforeMigration,
        _ => return None,
    };
    if version.len() != 4 || !version.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let dt = NaiveDateTime::parse_from_str(time, FORMAT).ok()?.and_utc();
    if time.len() != 16 || dt.format(FORMAT).to_string() != time {
        return None;
    }
    let version = version.parse().ok()?;
    (version > 0).then_some((dt.timestamp(), kind, version))
}

pub(crate) fn backup_time(path: &Path) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(parse_name(path.file_name()?.to_str()?)?.0, 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
#[error("{self:?}")]
pub(crate) enum Reason {
    NoSpace,
    WriteFailed,
    CheckFailed,
    Other,
}

impl Reason {
    fn classify(err: &anyhow::Error) -> Self {
        if let Some(code) = err.downcast_ref::<Self>() {
            return *code;
        }
        if let Some(e) = err.downcast_ref::<io::Error>() {
            return if e.raw_os_error() == Some(libc::ENOSPC) {
                Self::NoSpace
            } else {
                Self::WriteFailed
            };
        }
        if let Some(rusqlite::Error::SqliteFailure(e, _)) = err.downcast_ref::<rusqlite::Error>() {
            use rusqlite::ErrorCode::*;
            return match e.code {
                DiskFull => Self::NoSpace,
                ReadOnly | CannotOpen | SystemIoFailure | PermissionDenied => Self::WriteFailed,
                DatabaseCorrupt | NotADatabase => Self::CheckFailed,
                _ => Self::Other,
            };
        }
        Self::Other
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Failure {
    at: i64,
    kind: Kind,
    reason: Reason,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    first_at: i64,
    failure: Option<Failure>,
    // A failed daily retry must not clear the earlier upgrade warning.
    before_failed: bool,
}

#[derive(Clone, Debug, Serialize)]
struct Entry {
    at: i64,
    kind: Kind,
    #[serde(skip)]
    version: u32,
    bytes: u64,
    path: PathBuf,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct View {
    turso: bool,
    running: bool,
    files: Vec<Entry>,
    failure: Option<Failure>,
    directory: PathBuf,
    key_files: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    offsite: Option<offsite::View>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Warning {
    pub(crate) reason: Option<Reason>,
    pub(crate) before_failed: bool,
}

#[cfg_attr(test, derive(Default))]
pub(crate) struct Backups {
    db: PathBuf,
    dir: PathBuf,
    turso: bool,
    started: i64,
    gate: Arc<AsyncMutex<()>>,
    pub(crate) process_lock: std::sync::OnceLock<Arc<crate::process_lock::ProcessLock>>,
    // If even status.json could not be written, keep the retry deadline.
    unsaved: Mutex<Option<Status>>,
    offsite: offsite::Manager,
}

pub(crate) fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.create_new(true).write(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

pub(crate) fn quick_check(db: &Connection) -> Result<()> {
    let result: String = db
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .context(Reason::CheckFailed)?;
    ensure!(result == "ok", Reason::CheckFailed);
    Ok(())
}

fn snapshot(source: &Path, temp: &Path) -> Result<u32> {
    crate::db::initialize_sqlite_runtime()?;
    private_file(temp)?;
    let mut target = Connection::open_with_flags(temp, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    {
        let reader = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let copy = Backup::new(&reader, &mut target)?;
        ensure!(
            copy.step(-1)? == StepResult::Done,
            "incomplete SQLite backup"
        );
    }
    let mode: String = target.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))?;
    ensure!(mode == "delete", Reason::CheckFailed);
    quick_check(&target)?;
    let version = target.query_row("SELECT max(version) FROM schema_migrations", [], |r| {
        r.get(0)
    })?;
    ensure!((1..=9999).contains(&version), Reason::CheckFailed);
    Ok(version)
}

fn compress(temp: &Path, compressed: &Path) -> Result<()> {
    let mut encoder = zstd::Encoder::new(private_file(compressed)?, 3)?;
    encoder.include_checksum(true)?;
    let bytes = io::copy(&mut File::open(temp)?, &mut encoder)?;
    let mut file = encoder.finish()?;
    file.rewind()?;
    let mut decoder = zstd::Decoder::new(&file).context(Reason::CheckFailed)?;
    ensure!(
        io::copy(&mut decoder, &mut io::sink()).context(Reason::CheckFailed)? == bytes,
        Reason::CheckFailed
    );
    file.sync_all()?;
    Ok(())
}

/// The newest files to keep, from a list sorted newest first. A start that
/// keeps failing part way through an upgrade copies the same version again and
/// again, which must not push out the copy from before the upgrade.
fn kept(files: &[Entry], kind: Kind, limit: usize) -> Vec<&Entry> {
    let mut versions = HashSet::new();
    files
        .iter()
        .filter(|f| f.kind == kind && (kind != Kind::BeforeMigration || versions.insert(f.version)))
        .take(limit)
        .collect()
}

/// A file dated by a clock that was wrong must not stand in for a recent one.
fn dated(entry: &&Entry, now: i64) -> bool {
    entry.at <= now.saturating_add(HOUR)
}

fn retry(failure: Failure, now: i64) -> bool {
    !(0..HOUR).contains(&now.saturating_sub(failure.at))
}

/// Whether a name is a working file that this program made under `prefix`.
pub(crate) fn temporary(name: &str, prefix: &str) -> bool {
    let Some(rest) = name.strip_prefix(prefix) else {
        return false;
    };
    let Some((id, suffix)) = rest.split_once('.') else {
        return false;
    };
    uuid::Uuid::try_parse(id).is_ok()
        && matches!(suffix, "db" | "db-wal" | "db-shm" | "db-journal" | "zst")
}

impl Backups {
    #[cfg(test)]
    pub(crate) fn disabled() -> Arc<Self> {
        Arc::new(Self {
            turso: true,
            ..Self::default()
        })
    }

    pub(crate) fn new(config: &Config, started: i64) -> Arc<Self> {
        Arc::new(Self {
            db: config.database.path.clone(),
            dir: config.data_dir.join("backups"),
            turso: config.database.mode == DatabaseMode::Turso,
            started,
            gate: Arc::default(),
            process_lock: Default::default(),
            unsaved: Mutex::default(),
            offsite: Default::default(),
        })
    }

    fn directory(&self, create: bool) -> Result<bool> {
        if metadata(&self.dir)?.is_none() {
            if !create {
                return Ok(false);
            }
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&self.dir)?;
        }
        ensure!(
            fs::symlink_metadata(&self.dir)?.is_dir(),
            Reason::WriteFailed
        );
        if create {
            secure_file::enforce_file_mode(&self.dir, 0o700)?;
        }
        Ok(true)
    }

    fn status(&self) -> Result<Option<Status>> {
        if !self.directory(false)? {
            return Ok(None);
        }
        let path = self.dir.join("status.json");
        let Some(meta) = metadata(&path)? else {
            return Ok(None);
        };
        ensure!(meta.is_file() && meta.len() <= 4096, Reason::CheckFailed);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(meta.nlink() == 1, Reason::CheckFailed);
        }
        Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
    }

    fn save(&self, status: Status) -> Result<()> {
        self.directory(true)?;
        let path = self.dir.join("status.json");
        ensure!(
            metadata(&path)?.is_none_or(|m| m.is_file()),
            Reason::WriteFailed
        );
        secure_file::atomic_replace_file_mode(&path, &serde_json::to_vec(&status)?, 0o600)
    }

    fn scan(&self, cleanup: Option<&OwnedMutexGuard<()>>) -> Result<Vec<Entry>> {
        let mut files = Vec::new();
        if !self.directory(false)? {
            return Ok(files);
        }
        for item in fs::read_dir(&self.dir)? {
            let path = item?.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(meta) = metadata(&path)? else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            if let Some((at, kind, version)) = parse_name(name) {
                files.push(Entry {
                    at,
                    kind,
                    version,
                    bytes: meta.len(),
                    path,
                });
            } else if cleanup.is_some() && temporary(name, TEMP) {
                fs::remove_file(path)?;
            }
        }
        files.sort_unstable_by_key(|e| std::cmp::Reverse(e.at));
        Ok(files)
    }

    fn prune(&self, guard: &OwnedMutexGuard<()>) -> Result<()> {
        let files = self.scan(Some(guard))?;
        let keep: Vec<_> = Kind::ALL
            .into_iter()
            .flat_map(|kind| kept(&files, kind, kind.keep()))
            .collect();
        for entry in &files {
            if !keep.iter().any(|k| k.path == entry.path)
                && fs::symlink_metadata(&entry.path)?.is_file()
            {
                fs::remove_file(&entry.path)?;
            }
        }
        Ok(())
    }

    fn publish(
        &self,
        now: i64,
        kind: Kind,
        size: u64,
        free: u64,
        copy: impl FnOnce(&Path, &Path) -> Result<u32>,
    ) -> Result<()> {
        ensure!(
            free >= size.saturating_mul(2).saturating_add(1 << 30),
            Reason::NoSpace
        );
        let base = self.dir.join(format!("{TEMP}{}", uuid::Uuid::new_v4()));
        let temp = base.with_extension("db");
        let compressed = base.with_extension("zst");
        let version = copy(&self.db, &temp)?;
        let time = DateTime::from_timestamp(now, 0).context("invalid backup time")?;
        let path = self.dir.join(format!(
            "{}-{}-{version:04}.db.zst",
            time.format(FORMAT),
            kind.name()
        ));
        compress(&temp, &compressed)?;
        ensure!(metadata(&path)?.is_none(), Reason::WriteFailed);
        fs::rename(compressed, path)?;
        secure_file::sync_directory(&self.dir)
    }

    fn saved_or_pending(&self) -> Result<Option<Status>> {
        let saved = self.status()?;
        Ok(self
            .unsaved
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .or(saved))
    }

    fn remember(&self, status: Status) {
        let result = self.save(status);
        *self.unsaved.lock().unwrap_or_else(|e| e.into_inner()) = result.is_err().then_some(status);
        if let Err(error) = result {
            tracing::warn!(%error, "cannot persist database backup status");
        }
    }

    fn initial(&self) -> Status {
        Status {
            first_at: self.started,
            failure: None,
            before_failed: false,
        }
    }

    fn attempt(&self, guard: OwnedMutexGuard<()>, kind: Kind, now: i64) {
        self.attempt_with(guard, kind, now, |dir| fs2::available_space(dir), snapshot);
    }

    fn attempt_with(
        &self,
        guard: OwnedMutexGuard<()>,
        kind: Kind,
        now: i64,
        space: impl FnOnce(&Path) -> io::Result<u64>,
        copy: impl FnOnce(&Path, &Path) -> Result<u32>,
    ) {
        let start = Instant::now();
        let size = fs::metadata(&self.db).map(|m| m.len());
        let bytes = size.as_ref().copied().unwrap_or_default();
        tracing::info!(?kind, bytes, elapsed_ms = 0, "starting database backup");
        let mut status = self
            .saved_or_pending()
            .ok()
            .flatten()
            .unwrap_or_else(|| self.initial());
        let result = (|| -> Result<()> {
            self.directory(true)?;
            self.scan(Some(&guard))?;
            self.publish(now, kind, size?, space(&self.dir)?, copy)
        })();
        let elapsed_ms = start.elapsed().as_millis();
        match result {
            Ok(()) => {
                self.offsite.wake.notify_one();
                status.failure = None;
                status.before_failed = false;
                tracing::info!(?kind, bytes, elapsed_ms, "database backup complete");
                if let Err(error) = self.prune(&guard) {
                    tracing::warn!(%error, "database backup cleanup failed");
                }
            }
            Err(error) => {
                status.failure = Some(Failure {
                    at: now,
                    kind,
                    reason: Reason::classify(&error),
                });
                status.before_failed |= kind == Kind::BeforeMigration;
                tracing::warn!(?kind, bytes, elapsed_ms, %error, "database backup failed");
                let _ = self.scan(Some(&guard));
            }
        }
        self.remember(status);
    }

    pub(crate) fn before_migration(&self, now: i64) {
        if !self.turso
            && let Ok(guard) = self.gate.clone().try_lock_owned()
        {
            self.attempt(guard, Kind::BeforeMigration, now);
        }
    }

    fn due(&self, now: i64) -> Result<bool> {
        if self.turso || now.saturating_sub(self.started) < 600 {
            return Ok(false);
        }
        // A result that could not be saved still counts. Otherwise an unreadable
        // status file would start a new copy every minute and push out all others.
        let unsaved = *self.unsaved.lock().unwrap_or_else(|e| e.into_inner());
        let status = match unsaved {
            Some(status) => Some(status),
            None => self.status()?,
        };
        // A failed manual copy says nothing about when the daily one is due.
        if let Some(status) = status
            && let Some(failure) = status.failure
            && (failure.kind != Kind::Manual || status.before_failed)
        {
            return Ok(retry(failure, now));
        }
        let files = self.scan(None)?;
        let daily = files
            .iter()
            .filter(|e| dated(e, now))
            .find(|e| e.kind == Kind::Daily);
        if status.is_none() && daily.is_some() {
            self.remember(self.initial());
        }
        Ok(daily.is_none_or(|e| now.saturating_sub(e.at) >= 24 * HOUR))
    }

    pub(crate) async fn run(self: Arc<Self>) -> Result<()> {
        if self.turso {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
        loop {
            let this = self.clone();
            tokio::task::spawn_blocking(move || {
                let now = Utc::now().timestamp();
                if let Ok(guard) = this.gate.clone().try_lock_owned()
                    && this.due(now).unwrap_or(true)
                {
                    this.attempt(guard, Kind::Daily, now);
                }
            })
            .await?;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }

    fn stale(&self, now: i64) -> Result<Option<Warning>> {
        if self.turso {
            return Ok(None);
        }
        // No record before the first scheduled check is normal. It is not
        // evidence of recovery for an incident that survived a restart.
        let status = self
            .saved_or_pending()?
            .context("backup clock not initialized")?;
        let reason = status.failure.map(|f| f.reason);
        if status.before_failed {
            return Ok(Some(Warning {
                reason,
                before_failed: true,
            }));
        }
        let files = self.scan(None)?;
        let latest = files
            .iter()
            .find(|e| dated(e, now))
            .map_or(status.first_at, |e| e.at);
        if now.saturating_sub(latest) <= 48 * HOUR {
            return Ok(None);
        }
        ensure!(
            now.saturating_sub(self.started) >= HOUR,
            "backup startup grace period"
        );
        Ok(Some(Warning {
            reason,
            before_failed: false,
        }))
    }

    pub(crate) async fn alert(self: &Arc<Self>, now: i64) -> Alerts {
        let this = self.clone();
        tokio::task::spawn_blocking(move || (this.stale(now), this.offsite_alert(now)))
            .await
            .unwrap_or_else(|err| {
                (
                    Err(err.into()),
                    Some(offsite::Warning {
                        reason: Some(offsite::Reason::SettingsUnreadable),
                    }),
                )
            })
    }

    fn view(&self) -> Result<View> {
        let mut view = View {
            turso: self.turso,
            running: false,
            files: vec![],
            failure: None,
            directory: PathBuf::new(),
            key_files: vec![],
            offsite: (!self.turso).then(|| self.offsite_view()),
        };
        if !self.turso {
            view.running = self.gate.try_lock().is_err();
            view.directory = self.dir.clone();
            view.key_files = KEYS.map(|name| self.dir.with_file_name(name)).into();
            view.failure = self.saved_or_pending()?.and_then(|s| s.failure);
            let files = self.scan(None)?;
            for kind in Kind::ALL {
                view.files
                    .extend(kept(&files, kind, kind.keep()).into_iter().cloned());
            }
            view.files.sort_unstable_by_key(|e| std::cmp::Reverse(e.at));
        }
        Ok(view)
    }
}

pub(crate) async fn get(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<View>, AppError> {
    require_admin_session(&state, &headers).await?;
    let backups = state.store.backups.clone();
    tokio::task::spawn_blocking(move || backups.view())
        .await
        .ok()
        .and_then(Result::ok)
        .map(Json)
        .ok_or_else(|| AppError::Internal("database backup status unavailable".into()))
}

pub(crate) async fn post(
    State(state): State<ServerState>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Result<(StatusCode, Json<serde_json::Value>), AppError> {
    let session = require_admin_session(&state, &headers).await?;
    let backups = state.store.backups.clone();
    if backups.turso {
        return Err(AppError::BadRequest(
            "Turso manages database backups".into(),
        ));
    }
    let guard = backups
        .gate
        .clone()
        .try_lock_owned()
        .map_err(|_| AppError::Conflict("database backup in progress".into()))?;
    let metadata = crate::client_meta::extract_client_metadata(&headers, addr);
    state
        .store
        .record_admin_audit(
            Some(&session.email),
            "database_backup.start",
            None,
            metadata.ip.as_deref(),
        )
        .await?;
    tokio::task::spawn_blocking(move || {
        backups.attempt(guard, Kind::Manual, Utc::now().timestamp())
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"started":true})),
    ))
}

#[cfg(test)]
pub(crate) mod tests;
