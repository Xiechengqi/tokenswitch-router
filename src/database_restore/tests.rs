use super::*;
use crate::database_backup::{Backups, tests::fixture};

fn time() -> DateTime<Utc> {
    DateTime::from_timestamp(1, 0).unwrap()
}

fn archive(config: &Config, newer: bool) -> PathBuf {
    let mut source = config.clone();
    source.database.path = source.data_dir.join("source.db");
    let conn = crate::test_support::database_at(&source.database.path).unwrap();
    conn.execute_batch(
        "CREATE TABLE restored(x INTEGER, y INTEGER AS (x+1) STORED);
        INSERT INTO restored(x) VALUES(1),(2),(3)",
    )
    .unwrap();
    if newer {
        conn.execute("INSERT INTO schema_migrations SELECT max(version)+1,'future','test' FROM schema_migrations", []).unwrap();
    }
    Backups::new(&source, 0).before_migration(1);
    fs::read_dir(source.data_dir.join("backups"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| backup_time(p) == Some(time()))
        .unwrap()
}

fn old(db: &Path) {
    for suffix in SUFFIXES {
        fs::write(sibling(db, suffix).unwrap(), format!("original{suffix}")).unwrap();
    }
}

fn intact(db: &Path, saved: bool) {
    for suffix in SUFFIXES {
        let end = if saved {
            ".before-restore-19700101T000001Z"
        } else {
            ""
        };
        let file = sibling(db, &format!("{suffix}{end}")).unwrap();
        assert_eq!(
            fs::read(file).unwrap(),
            format!("original{suffix}").as_bytes()
        );
    }
}

fn restored(db: &Path) {
    intact(db, true);
    for suffix in ["-shm", "-wal", ".restore.json"] {
        assert!(!sibling(db, suffix).unwrap().exists());
    }
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    quick_check(&conn).unwrap();
    assert_eq!(
        conn.query_row("SELECT count(*),sum(y) FROM restored", [], |r| Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?
        )))
        .unwrap(),
        (3, 9)
    );
}

#[test]
fn ordinary_restore_preserves_old_files_and_permissions() {
    let (_dir, config) = fixture();
    let db = &config.database.path;
    old(db);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: geteuid has no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            std::os::unix::fs::chown(db, Some(65534), Some(65534)).unwrap();
        }
        fs::set_permissions(db, fs::Permissions::from_mode(0o640)).unwrap();
    }
    #[cfg(unix)]
    let owner = {
        use std::os::unix::fs::MetadataExt;
        let meta = db.metadata().unwrap();
        (meta.uid(), meta.gid())
    };
    let input = archive(&config, false);
    restore(&config, &input, time(), || {
        intact(db, false);
        Ok(())
    })
    .unwrap();
    restored(db);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        use std::os::unix::fs::PermissionsExt;
        let meta = db.metadata().unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o640);
        assert_eq!((meta.uid(), meta.gid()), owner);
    }
}

#[test]
fn every_interruption_resumes_even_with_a_dangling_database_link() {
    let (_dir, mut config) = fixture();
    let input = archive(&config, false);
    for step in 0..=8 {
        let folder = config.data_dir.join(step.to_string());
        fs::create_dir(&folder).unwrap();
        let db = folder.join("actual.db");
        old(&db);
        config.database.path = db.clone();
        #[cfg(unix)]
        {
            config.database.path = folder.join("link");
            std::os::unix::fs::symlink("actual.db", &config.database.path).unwrap();
        }
        let name = format!("{}{}.db", prefix(&db).unwrap(), uuid::Uuid::new_v4());
        prepare(&db, &input, &folder.join(&name)).unwrap();
        let plan = Marker::plan(&db, name, time()).unwrap();
        finish(&db, Some(plan), Some(step)).unwrap();
        assert_eq!(sibling(&db, ".restore.json").unwrap().exists(), step < 7);
        assert_eq!(db.exists(), !(1..=4).contains(&step));
        let _lock = ProcessLock::acquire(&config.data_dir).unwrap();
        resume(&config).unwrap();
        resume(&config).unwrap();
        restored(&db);
        #[cfg(unix)]
        assert!(config.database.path.is_symlink());
    }
}

#[test]
fn locked_cancelled_corrupt_newer_and_conflicting_restores_leave_original_bytes() {
    let (_dir, mut config) = fixture();
    let db = &config.database.path;
    old(db);
    let input = archive(&config, false);
    let denied = || -> Result<()> { panic!("must not prompt") };
    let lock = ProcessLock::acquire(&config.data_dir).unwrap();
    assert!(restore(&config, &input, time(), denied).is_err());
    drop(lock);
    config.database.mode = DatabaseMode::Turso;
    assert!(restore(&config, &input, time(), denied).is_err());
    config.database.mode = DatabaseMode::Local;
    assert!(restore(&config, &input, time(), || bail!("cancelled")).is_err());
    intact(db, false);
    let conflict = sibling(db, "-wal.before-restore-19700101T000001Z").unwrap();
    fs::write(&conflict, b"protected").unwrap();
    assert!(restore(&config, &input, time(), || Ok(())).is_err());
    assert_eq!(fs::read(&conflict).unwrap(), b"protected");
    intact(db, false);
    fs::remove_file(&input).unwrap();
    let newer = archive(&config_for_second_source(&config), true);
    let err = restore(&config, &newer, time(), denied).unwrap_err();
    assert!(format!("{err:#}").contains("newer"));
    intact(db, false);
    for bytes in [
        b"bad".to_vec(),
        zstd::encode_all(&[7; 512][..], 3).unwrap(),
        zstd::encode_all(&[][..], 3).unwrap(),
    ] {
        fs::write(&input, bytes).unwrap();
        assert!(restore(&config, &input, time(), denied).is_err());
        intact(db, false);
    }
    assert!(!sibling(db, ".restore.json").unwrap().exists());
}

fn config_for_second_source(config: &Config) -> Config {
    let mut second = config.clone();
    second.data_dir = config.data_dir.join("newer");
    fs::create_dir(&second.data_dir).unwrap();
    second
}

#[test]
fn malformed_marker_or_missing_file_prevents_empty_database_creation() {
    let (_dir, config) = fixture();
    let db = &config.database.path;
    let marker = sibling(db, ".restore.json").unwrap();
    fs::write(&marker, "{}").unwrap();
    assert!(resume(&config).is_err());
    assert!(!db.exists());
    fs::remove_file(&marker).unwrap();
    old(db);
    let input = archive(&config, false);
    let name = format!("{}{}.db", prefix(db).unwrap(), uuid::Uuid::new_v4());
    let temp = db.with_file_name(&name);
    prepare(db, &input, &temp).unwrap();
    let mut plan = Marker::plan(db, name.clone(), time()).unwrap();
    plan.temporary = format!("../{name}");
    fs::write(&marker, serde_json::to_vec(&plan).unwrap()).unwrap();
    assert!(resume(&config).is_err());
    intact(db, false);
    fs::remove_file(&marker).unwrap();
    plan.temporary = name;
    finish(db, Some(plan), Some(1)).unwrap();
    fs::remove_file(temp).unwrap();
    assert!(resume(&config).is_err());
    assert!(ensure_idle(db).is_err());
    assert!(!db.exists() && marker.exists());
}

#[test]
fn a_command_stopped_at_the_prompt_leaves_nothing_after_the_next_start() {
    let (_dir, config) = fixture();
    let db = &config.database.path;
    old(db);
    let own = prefix(db).unwrap();
    let id = uuid::Uuid::new_v4();
    let kept = [
        format!(".other.db.router-restore-{id}.db"),
        format!("{own}not-an-id.db"),
        format!("{own}{id}.txt"),
    ];
    let unused = [format!("{own}{id}.db"), format!("{own}{id}.db-wal")];
    for name in kept.iter().chain(&unused) {
        fs::write(db.with_file_name(name), "x").unwrap();
    }
    #[cfg(unix)]
    let link = {
        let link = db.with_file_name(format!("{own}{}.db", uuid::Uuid::new_v4()));
        std::os::unix::fs::symlink(db, &link).unwrap();
        link
    };
    resume(&config).unwrap();
    intact(db, false);
    assert!(kept.iter().all(|n| db.with_file_name(n).exists()));
    assert!(unused.iter().all(|n| !db.with_file_name(n).exists()));
    #[cfg(unix)]
    assert!(link.is_symlink());
}
