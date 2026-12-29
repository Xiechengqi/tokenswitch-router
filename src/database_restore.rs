//! Offline only. Once the marker is durable the only recovery operation is
//! rolling forward. Never open SQLite on the live names during this protocol.
use std::fs::{self, File};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::{Config, DatabaseMode};
use crate::database_backup::{backup_time, metadata, private_file, quick_check, temporary};
use crate::process_lock::ProcessLock;
use crate::secure_file::{AtomicCreateOutcome, atomic_create_file_mode, sync_directory};

const HELP: &str = "Database restore incomplete. Keep Router stopped. Preserve the marker, temporary file and all .before-restore files. Recover the original files or restore a verified backup into an isolated directory before restarting. See docs/operations/runbook-database-backup.md";
const SUFFIXES: [&str; 3] = ["", "-wal", "-shm"];

// canonicalize alone fails during the interval in which the symlink's target
// has been moved aside and the new database has not yet taken its place.
fn resolve(path: &Path) -> Result<PathBuf> {
    let mut path = std::path::absolute(path)?;
    for _ in 0..40 {
        if !metadata(&path)?.is_some_and(|m| m.is_symlink()) {
            return Ok(path);
        }
        path = path.with_file_name(fs::read_link(&path)?);
    }
    bail!("too many database symlinks")
}

fn sibling(db: &Path, suffix: &str) -> Result<PathBuf> {
    let mut name = db.file_name().context("invalid database name")?.to_owned();
    name.push(suffix);
    Ok(db.with_file_name(name))
}

/// Working files carry the name of their database, because another Router may
/// keep its own database in the same directory.
fn prefix(db: &Path) -> Result<String> {
    let name = db
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid database name")?;
    Ok(format!(".{name}.router-restore-"))
}

/// Without a marker nothing refers to these files. A command that was stopped
/// at the prompt leaves one as large as the database.
fn discard_unused(db: &Path) -> Result<()> {
    let prefix = prefix(db)?;
    let dir = db.parent().context("missing database directory")?;
    if metadata(dir)?.is_none() {
        return Ok(());
    }
    for item in fs::read_dir(dir)? {
        let item = item?;
        if item.file_type()?.is_file()
            && item
                .file_name()
                .to_str()
                .is_some_and(|n| temporary(n, &prefix))
        {
            fs::remove_file(item.path())?;
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct Identity {
    size: u64,
    #[cfg(unix)]
    inode: u64,
}

fn identity(path: &Path) -> Result<Option<Identity>> {
    let Some(m) = metadata(path)? else {
        return Ok(None);
    };
    ensure!(m.is_file(), "expected a regular file at {}", path.display());
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Ok(Some(Identity {
        size: m.len(),
        #[cfg(unix)]
        inode: m.ino(),
    }))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    temporary: String,
    previous: String,
    new: Identity,
    old: [Option<Identity>; 3],
}

impl Marker {
    fn plan(db: &Path, temporary: String, now: DateTime<Utc>) -> Result<Self> {
        let previous = sibling(
            db,
            &format!(".before-restore-{}", now.format("%Y%m%dT%H%M%SZ")),
        )?;
        let previous = previous
            .file_name()
            .and_then(|n| n.to_str())
            .context("invalid database name")?
            .to_owned();
        let new = identity(&db.with_file_name(&temporary))?.context("missing restore file")?;
        let old = [
            identity(db)?,
            identity(&sibling(db, "-wal")?)?,
            identity(&sibling(db, "-shm")?)?,
        ];
        Ok(Self {
            temporary,
            previous,
            new,
            old,
        })
    }

    fn stamp(&self, db: &Path) -> Result<&str> {
        let id = self
            .temporary
            .strip_prefix(&prefix(db)?)
            .and_then(|n| n.strip_suffix(".db"))
            .context("invalid restore temporary name")?;
        ensure!(
            uuid::Uuid::parse_str(id)?.to_string() == id && self.new.size >= 100,
            "invalid restore file"
        );
        let name = db
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid database name")?;
        let stamp = self
            .previous
            .strip_prefix(name)
            .and_then(|s| s.strip_prefix(".before-restore-"))
            .context("invalid saved database name")?;
        ensure!(
            stamp.len() == 16
                && chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%dT%H%M%SZ").is_ok(),
            "invalid restore time"
        );
        Ok(stamp)
    }
}

#[cfg(target_os = "linux")]
fn move_new(from: &Path, to: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both paths are NUL terminated and live throughout renameat2.
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn move_new(from: &Path, to: &Path) -> Result<()> {
    ensure!(metadata(to)?.is_none(), "restore destination exists");
    fs::rename(from, to)?;
    Ok(())
}

// Check the entire set before moving even the first file. A missing temporary
// file is safe only when its recorded inode is already at the live name.
fn finish(db: &Path, plan: Option<Marker>, #[cfg(test)] stop: Option<usize>) -> Result<()> {
    let dir = db.parent().context("missing database directory")?;
    let marker = sibling(db, ".restore.json")?;
    let starting = plan.is_some();
    let plan = if let Some(plan) = plan {
        plan
    } else {
        let Some(meta) = metadata(&marker)? else {
            return Ok(());
        };
        ensure!(
            meta.is_file() && meta.len() <= 4096,
            "invalid restore marker"
        );
        serde_json::from_slice(&fs::read(&marker)?)?
    };
    let stamp = plan.stamp(db)?;
    let temp = db.with_file_name(&plan.temporary);
    let pending = identity(&temp)?;
    let installed = pending.is_none();
    ensure!(
        if installed {
            !starting && identity(db)? == Some(plan.new)
        } else {
            pending == Some(plan.new)
        },
        "missing or changed restored database"
    );
    ensure!(
        metadata(&sibling(db, "-journal")?)?.is_none(),
        "unexpected rollback journal"
    );
    let mut moves = Vec::new();
    for (index, suffix) in SUFFIXES.iter().enumerate() {
        let live = sibling(db, suffix)?;
        let saved = sibling(db, &format!("{suffix}.before-restore-{stamp}"))?;
        let old = plan.old[index];
        let kept = identity(&saved)?;
        let current = if installed && index == 0 {
            None
        } else {
            identity(&live)?
        };
        if !installed && kept.is_none() && current == old {
            if old.is_some() {
                moves.push((index, live, saved));
            }
        } else {
            ensure!(
                !starting && current.is_none() && kept == old,
                "missing or conflicting file for {}",
                live.display()
            );
        }
    }

    if starting {
        ensure!(
            atomic_create_file_mode(&marker, &serde_json::to_vec(&plan)?, 0o600)?
                == AtomicCreateOutcome::Created,
            "restore already in progress"
        );
    }
    #[cfg(test)]
    if stop == Some(0) {
        return Ok(());
    }
    for (_index, live, saved) in moves {
        move_new(&live, &saved)?;
        #[cfg(test)]
        if stop == Some(_index + 1) {
            return Ok(());
        }
    }
    // Persist all three old names before publishing a database that must
    // never be opened with the previous WAL.
    sync_directory(dir)?;
    #[cfg(test)]
    if stop == Some(4) {
        return Ok(());
    }
    if !installed {
        move_new(&temp, db)?;
    }
    #[cfg(test)]
    if stop == Some(5) {
        return Ok(());
    }
    sync_directory(dir)?;
    #[cfg(test)]
    if stop == Some(6) {
        return Ok(());
    }
    fs::remove_file(marker)?;
    #[cfg(test)]
    if stop == Some(7) {
        return Ok(());
    }
    sync_directory(dir)?;
    #[cfg(test)]
    if stop == Some(8) {
        return Ok(());
    }
    Ok(())
}

pub(crate) fn resume(config: &Config) -> Result<()> {
    if config.database.mode == DatabaseMode::Local {
        let db = resolve(&config.database.path).context(HELP)?;
        finish(
            &db,
            None,
            #[cfg(test)]
            None,
        )
        .context(HELP)?;
        if let Err(error) = discard_unused(&db) {
            tracing::warn!(%error, "cannot remove unused restore files");
        }
        if metadata(&config.database.path)?.is_some_and(|m| m.is_symlink()) {
            ensure!(
                db.is_file(),
                "database link has no target: {}. Check that its disk is mounted",
                db.display()
            );
        }
    }
    Ok(())
}

pub(crate) fn ensure_idle(path: &Path) -> Result<()> {
    ensure!(
        metadata(&sibling(&resolve(path)?, ".restore.json")?)?.is_none(),
        "{HELP}"
    );
    Ok(())
}

fn prepare(db: &Path, input: &Path, temp: &Path) -> Result<()> {
    let mut src = zstd::Decoder::new(File::open(input)?)?;
    let mut file = private_file(temp)?;
    ensure!(
        io::copy(&mut src, &mut file)? >= 100,
        "empty database backup"
    );
    crate::db::initialize_sqlite_runtime()?;
    {
        let conn = rusqlite::Connection::open_with_flags(
            temp,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        quick_check(&conn)?;
        let version: i64 =
            conn.query_row("SELECT max(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })?;
        ensure!(version > 0, "empty migration history");
    }
    {
        let conn = crate::db::Connection::open(temp)?;
        crate::schema::check_compatibility(&conn)?;
    }
    if let Some(meta) = metadata(db)? {
        ensure!(meta.is_file(), "invalid current database");
        // Run as root, the restored file must still belong to the service.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, fchown};
            let new = file.metadata()?;
            if (new.uid(), new.gid()) != (meta.uid(), meta.gid()) {
                fchown(&file, Some(meta.uid()), Some(meta.gid()))
                    .context("run this command as the owner of the current database")?;
            }
        }
        file.set_permissions(meta.permissions())?;
    }
    // Only this one file is moved into place. Nothing may be left in a log.
    for suffix in ["-wal", "-journal"] {
        ensure!(
            metadata(&sibling(temp, suffix)?)?.is_none(),
            "restored database is not a single file"
        );
    }
    file.sync_all()?;
    Ok(())
}

fn confirm(db: &Path, input: &Path, yes: bool) -> Result<()> {
    let time = backup_time(input)
        .map(|t| t.to_rfc3339())
        .unwrap_or_else(|| "unknown (file renamed)".into());
    eprintln!(
        "Database: {}\nBackup time: {time}\nThis will discard all top-ups, orders and rentals after the backup.\n这之后的充值、订单和出租记录都会丢。",
        db.display()
    );
    if !yes {
        ensure!(
            io::stdin().is_terminal(),
            "confirmation requires a terminal or --yes"
        );
        eprint!("Restore database? [y/N] ");
        io::stderr().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        ensure!(line.trim().eq_ignore_ascii_case("y"), "cancelled");
    }
    Ok(())
}

fn restore(
    config: &Config,
    input: &Path,
    now: DateTime<Utc>,
    approve: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let _lock = ProcessLock::acquire(&config.data_dir)?;
    ensure!(
        config.database.mode == DatabaseMode::Local,
        "restore-db is unavailable for Turso"
    );
    resume(config)?;
    let db = resolve(&config.database.path)?;
    let name = format!("{}{}.db", prefix(&db)?, uuid::Uuid::new_v4());
    let temp = db.with_file_name(&name);
    let marker = sibling(&db, ".restore.json")?;
    let result = (|| -> Result<()> {
        prepare(&db, input, &temp)?;
        let plan = Marker::plan(&db, name, now)?;
        approve()?;
        eprintln!("Previous database will be saved as {}", plan.previous);
        finish(
            &db,
            Some(plan),
            #[cfg(test)]
            None,
        )
        .context(HELP)
    })();
    // An error syncing the marker may leave a visible marker. Preserve its
    // input even then, including when the marker cannot be inspected.
    if result.is_err() && matches!(metadata(&marker), Ok(None)) {
        let _ = fs::remove_file(temp);
    }
    result
}

pub(crate) fn command(config: Config, args: Vec<String>) -> Result<()> {
    let (path, yes) = match args.as_slice() {
        [path] if path != "--yes" => (path, false),
        [path, flag] if flag == "--yes" => (path, true),
        [flag, path] if flag == "--yes" => (path, true),
        _ => bail!("usage: tokenswitch-router restore-db FILE [--yes]"),
    };
    restore(&config, Path::new(path), Utc::now(), || {
        confirm(&config.database.path, Path::new(path), yes)
    })?;
    println!("Database restored. Review changes since the backup before reopening the site.");
    Ok(())
}

#[cfg(test)]
mod tests;
