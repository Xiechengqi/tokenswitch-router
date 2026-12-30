use super::*;
use crate::test_support::{TestDirectory, database_at};

pub(crate) fn fixture() -> (TestDirectory, Config) {
    crate::db::initialize_sqlite_runtime().unwrap();
    let dir = TestDirectory::new().unwrap();
    let mut config = crate::store::tests::test_config("backup");
    config.data_dir = dir.path().to_owned();
    config.database.path = dir.path().join("main.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    (dir, config)
}

fn guard(b: &Backups) -> OwnedMutexGuard<()> {
    b.gate.clone().try_lock_owned().unwrap()
}

#[test]
fn only_exact_utc_names_are_eligible() {
    for (name, kind) in [
        ("daily", Kind::Daily),
        ("manual", Kind::Manual),
        ("before-migration", Kind::BeforeMigration),
    ] {
        assert_eq!(
            parse_name(&format!("19700101T000001Z-{name}-0230.db.zst")),
            Some((1, kind, 230))
        );
    }
    for name in [
        "19700230T000001Z-daily-0001.db.zst",
        "19700101T000001Z-daily-1.db.zst",
        "19700101T000001Z-daily-+001.db.zst",
        "19700101T000001Z-daily-0000.db.zst",
        "19700101T000001Z-weekly-0001.db.zst",
        "19700101T000001Z-daily-0001.db.zst.tmp",
        ".router-backup-123.db",
        "中文.db.zst",
    ] {
        assert!(parse_name(name).is_none(), "{name}");
    }
}

#[test]
fn online_copy_includes_committed_wal_pages_and_generated_columns_during_a_write() {
    let (_dir, config) = fixture();
    let writer = database_at(&config.database.path).unwrap();
    writer.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE computed(x INTEGER, y INTEGER AS (2*x) STORED);
        INSERT INTO computed(x) VALUES (3),(4); BEGIN IMMEDIATE; INSERT INTO computed(x) VALUES(5);").unwrap();
    let b = Backups::new(&config, 0);
    std::thread::scope(|scope| {
        let task = scope.spawn(|| b.attempt(guard(&b), Kind::Daily, 600));
        writer
            .execute("INSERT INTO computed(x) VALUES (6)", [])
            .unwrap();
        task.join().unwrap();
    });
    writer.execute_batch("COMMIT").unwrap();
    let view = b.view().unwrap();
    assert!(view.failure.is_none(), "{:?}", view.failure);
    let output = config.data_dir.join("standalone.db");
    zstd::stream::copy_decode(
        File::open(&view.files[0].path).unwrap(),
        File::create(&output).unwrap(),
    )
    .unwrap();
    let copy = Connection::open_with_flags(&output, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    quick_check(&copy).unwrap();
    assert_eq!(
        copy.query_row("SELECT count(*),sum(y) FROM computed", [], |r| Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?
        )))
        .unwrap(),
        (2, 14)
    );
    assert_eq!(
        copy.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "delete"
    );
    assert!(!output.with_extension("db-wal").exists() && !output.with_extension("db-shm").exists());
    assert_eq!(fs::read_dir(&b.dir).unwrap().count(), 2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for (path, mode) in [
            (&b.dir, 0o700),
            (&b.dir.join("status.json"), 0o600),
            (&view.files[0].path, 0o600),
        ] {
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, mode);
        }
    }
    assert!(!b.due(600 + 24 * HOUR - 1).unwrap());
    assert!(Backups::new(&config, 900).due(600 + 24 * HOUR).unwrap());
}

fn rewind_supplier_prices(db: &crate::db::Connection) {
    db.execute_batch(
        "DROP TRIGGER supplier_binding_added; DROP TRIGGER supplier_binding_removed;
         DROP TRIGGER supplier_binding_changed; DROP TRIGGER supplier_product_added;
         DROP TRIGGER supplier_product_removed; DROP TRIGGER supplier_product_changed;
         DROP TABLE supplier_price_state;
         DROP TABLE supplier_price_overlays; DROP TABLE supplier_model_usage;
         DROP TABLE supplier_models; DROP TABLE supplier_price_history;
         DROP TABLE supplier_model_prices; ALTER TABLE share_request_logs DROP COLUMN price_supplier;
         ALTER TABLE share_usage_hours DROP COLUMN price_supplier; DELETE FROM schema_migrations WHERE version=231",
    )
    .unwrap();
}

#[test]
fn migration_copy_is_the_previous_version_and_never_runs_on_an_ordinary_start() {
    let (_dir, config) = fixture();
    let db = crate::db::Connection::open(&config.database.path).unwrap();
    let b = Backups::new(&config, 0);
    for _ in 0..2 {
        crate::schema::apply_with_hook(&db, || b.before_migration(10)).unwrap();
        assert!(!b.dir.exists());
    }
    rewind_supplier_prices(&db);
    crate::schema::apply_with_hook(&db, || b.before_migration(20)).unwrap();
    let files = b.view().unwrap().files;
    assert_eq!(files.len(), 1);
    assert_eq!(
        parse_name(files[0].path.file_name().unwrap().to_str().unwrap()),
        Some((20, Kind::BeforeMigration, 230))
    );
    let output = config.data_dir.join("previous.db");
    zstd::stream::copy_decode(
        File::open(&files[0].path).unwrap(),
        File::create(&output).unwrap(),
    )
    .unwrap();
    let previous = Connection::open_with_flags(output, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        previous
            .query_row("SELECT max(version) FROM schema_migrations", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        230
    );
    assert_eq!(
        db.query_row("SELECT max(version) FROM schema_migrations", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        231
    );
}

#[test]
fn status_survives_restart_with_hourly_retry_and_warning_until_success() {
    let (_dir, config) = fixture();
    let _db = database_at(&config.database.path).unwrap();
    let b = Backups::new(&config, 0);
    assert!(!b.due(599).unwrap());
    assert!(b.due(600).unwrap());
    assert!(b.stale(600).is_err());
    b.remember(b.initial());
    assert!(b.stale(47 * HOUR).unwrap().is_none());
    let b = Backups::new(&config, 48 * HOUR);
    assert!(b.stale(49 * HOUR - 1).is_err()); // No recovery evidence during startup grace.
    assert!(b.stale(49 * HOUR).unwrap().is_some());
    let now = 49 * HOUR;
    b.attempt_with(
        guard(&b),
        Kind::BeforeMigration,
        now,
        |_| Ok(0),
        |_, _| panic!("insufficient space"),
    );
    let b = Backups::new(&config, now);
    assert!(b.stale(now).unwrap().unwrap().before_failed);
    let failure = b.view().unwrap().failure.unwrap();
    assert_eq!(
        (failure.at, failure.kind, failure.reason),
        (now, Kind::BeforeMigration, Reason::NoSpace)
    );
    assert!(!b.due(now + HOUR - 1).unwrap());
    assert!(b.due(now + HOUR).unwrap());
    b.attempt(guard(&b), Kind::Daily, now + HOUR);
    assert!(b.stale(now + HOUR).unwrap().is_none());
    assert!(b.view().unwrap().failure.is_none());
    fs::write(b.dir.join("status.json"), "{").unwrap();
    assert!(b.stale(now + HOUR).is_err());
}

#[test]
fn failures_never_prune_then_success_prunes_each_kind_separately() {
    let (_dir, config) = fixture();
    let _db = database_at(&config.database.path).unwrap();
    let b = Backups::new(&config, 0);
    b.directory(true).unwrap();
    for kind in [Kind::Daily, Kind::BeforeMigration] {
        for i in 0..9 {
            let version = if kind == Kind::Daily { 1 } else { i + 1 };
            fs::write(
                b.dir.join(format!(
                    "19700101T00000{i}Z-{}-{version:04}.db.zst",
                    kind.name()
                )),
                "old",
            )
            .unwrap();
        }
    }
    let unrelated = b.dir.join(".router-backup-not-ours.db");
    fs::write(&unrelated, "keep").unwrap();
    let old = b.dir.join("19700101T000000Z-daily-0001.db.zst");
    for (now, reason) in [
        (100, Reason::NoSpace),
        (101, Reason::Other),
        (102, Reason::CheckFailed),
    ] {
        b.attempt_with(
            guard(&b),
            Kind::Daily,
            now,
            |_| Ok(if now == 100 { 0 } else { u64::MAX }),
            |_, temp| {
                fs::write(temp, "interrupted")?;
                if now == 101 {
                    anyhow::bail!("copy interrupted");
                }
                quick_check(&Connection::open(temp)?)?;
                unreachable!()
            },
        );
        assert_eq!(b.view().unwrap().failure.unwrap().reason, reason);
        assert_eq!(b.scan(None).unwrap().len(), 18);
        assert_eq!(b.view().unwrap().files.len(), 10);
        assert!(old.exists());
    }
    b.attempt(guard(&b), Kind::Daily, 103);
    let entries = b.scan(None).unwrap();
    assert_eq!(entries.len(), 10);
    assert_eq!(entries.iter().filter(|e| e.kind == Kind::Daily).count(), 7);
    assert!(!old.exists() && unrelated.is_file());
    assert_eq!(entries[0].at, 103);
}

#[test]
fn a_repeated_failing_upgrade_keeps_the_copy_from_before_it_began() {
    let (_dir, config) = fixture();
    let _db = database_at(&config.database.path).unwrap();
    let b = Backups::new(&config, 0);
    b.directory(true).unwrap();
    for (i, version) in [226, 227, 229, 229, 229].into_iter().enumerate() {
        let name = format!("19700101T00000{i}Z-before-migration-{version:04}.db.zst");
        fs::write(b.dir.join(name), "old").unwrap();
    }
    for now in [10, 11] {
        b.before_migration(now);
        let left: Vec<_> = b.scan(None).unwrap();
        let newest = left[0].version;
        assert!(newest > 229);
        assert_eq!(
            left.iter().map(|e| (e.at, e.version)).collect::<Vec<_>>(),
            [(now, newest), (4, 229), (1, 227)]
        );
    }
}

#[test]
fn manual_copies_never_replace_or_delay_daily_ones() {
    let (_dir, config) = fixture();
    let _db = database_at(&config.database.path).unwrap();
    let b = Backups::new(&config, 0);
    b.directory(true).unwrap();
    for day in 1..=7 {
        let name = format!("1970010{day}T000000Z-daily-0001.db.zst");
        fs::write(b.dir.join(name), "old").unwrap();
    }
    let last = 6 * 24 * HOUR;
    for i in 1..=10 {
        b.attempt(guard(&b), Kind::Manual, last + i);
    }
    let days = || -> Vec<_> {
        let files = b.scan(None).unwrap();
        let daily = files.iter().filter(|e| e.kind == Kind::Daily);
        daily.map(|e| e.at / (24 * HOUR)).collect()
    };
    assert_eq!(days(), [6, 5, 4, 3, 2, 1, 0]);
    let files = b.view().unwrap().files;
    let manual = files.iter().filter(|e| e.kind == Kind::Manual);
    assert_eq!(manual.map(|e| e.at - last).collect::<Vec<_>>(), [10, 9, 8]);
    let due = last + 24 * HOUR;
    b.attempt(guard(&b), Kind::Manual, due - 1);
    assert!(!b.due(due - 1).unwrap());
    assert!(b.due(due).unwrap());

    // A manual failure neither puts off the daily copy nor brings it forward.
    let fail = |kind, now| {
        b.attempt_with(guard(&b), kind, now, |_| Ok(0), |_, _| unreachable!());
    };
    fail(Kind::Manual, due - 1);
    assert!(!b.due(due - 1).unwrap());
    assert!(b.due(due).unwrap());
    fail(Kind::Daily, due);
    assert!(!b.due(due + HOUR - 1).unwrap());
    b.attempt(guard(&b), Kind::Daily, due + HOUR);
    assert_eq!(days(), [7, 6, 5, 4, 3, 2, 1]);
    fail(Kind::Manual, due + 2 * HOUR);
    assert!(!b.due(due + 4 * HOUR).unwrap());
}

#[test]
fn a_date_in_the_future_neither_stops_backups_nor_hides_the_warning() {
    let (_dir, config) = fixture();
    let b = Backups::new(&config, 0);
    b.remember(b.initial());
    fs::write(b.dir.join("21000101T000000Z-daily-0001.db.zst"), "old").unwrap();
    assert!(b.due(600).unwrap());
    assert!(b.stale(49 * HOUR).unwrap().is_some());
    let failure = |at| Failure {
        at,
        kind: Kind::Daily,
        reason: Reason::Other,
    };
    assert!(retry(failure(9 * HOUR), HOUR) && !retry(failure(HOUR), HOUR));
}

#[cfg(unix)]
#[test]
fn an_unusable_status_file_does_not_start_a_copy_every_minute() {
    let (_dir, config) = fixture();
    let _db = database_at(&config.database.path).unwrap();
    let b = Backups::new(&config, 0);
    b.directory(true).unwrap();
    fs::create_dir(b.dir.join("status.json")).unwrap();
    assert!(b.due(600).is_err());
    b.attempt(guard(&b), Kind::Daily, 600);
    assert!(!b.due(660).unwrap());
    assert!(b.due(600 + 24 * HOUR).unwrap());
}

#[cfg(unix)]
#[test]
fn never_follows_backup_symlinks_and_migration_continues_after_failure() {
    use std::os::unix::fs::symlink;
    let (_dir, config) = fixture();
    let db = database_at(&config.database.path).unwrap();
    rewind_supplier_prices(&db);
    let b = Backups::new(&config, 0);
    let other = config.data_dir.join("outside");
    fs::create_dir(&other).unwrap();
    symlink(&other, &b.dir).unwrap();
    crate::schema::apply_with_hook(&db, || b.before_migration(100)).unwrap();
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    assert!(b.view().is_err());
    assert_eq!(
        db.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        231
    );
    fs::remove_file(&b.dir).unwrap();
    fs::create_dir(&b.dir).unwrap();
    let victim = other.join("keep");
    fs::write(&victim, "intact").unwrap();
    for name in [
        "status.json",
        "19700101T000000Z-daily-0230.db.zst",
        ".router-backup-00000000-0000-0000-0000-000000000000.db",
    ] {
        symlink(&victim, b.dir.join(name)).unwrap();
    }
    b.attempt(guard(&b), Kind::Daily, 0);
    assert_eq!(fs::read_to_string(victim).unwrap(), "intact");
    assert_eq!(fs::read_dir(&b.dir).unwrap().count(), 3);
    assert!(b.scan(None).unwrap().is_empty());
}

#[tokio::test]
async fn both_handlers_require_admin_and_manual_start_reserves_the_same_gate() {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let (_dir, mut config) = fixture();
    config.admin_emails.insert("owner@example.test".into());
    let state = crate::proxy::tests::proxy_test_state(&config, Arc::default());
    let addr = ConnectInfo("127.0.0.1:8080".parse().unwrap());
    let auth = |user: &str| {
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {user}").parse().unwrap());
        h
    };
    for user in ["member", "owner"] {
        let conn = state.store.conn.lock().await;
        let s = crate::market_finance_auth::test_session(&conn, user);
        conn.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            crate::db::params![
                base64::engine::general_purpose::STANDARD.encode(Sha256::digest(user)),
                s.session_id
            ],
        )
        .unwrap();
    }
    assert!(matches!(
        get(State(state.clone()), auth("member")).await,
        Err(AppError::Forbidden(_))
    ));
    assert!(matches!(
        post(State(state.clone()), auth("member"), addr).await,
        Err(AppError::Forbidden(_))
    ));
    let b = &state.store.backups;
    let held = guard(b);
    assert!(
        get(State(state.clone()), auth("owner"))
            .await
            .unwrap()
            .0
            .running
    );
    assert!(matches!(
        post(State(state.clone()), auth("owner"), addr).await,
        Err(AppError::Conflict(_))
    ));
    drop(held);
    assert_eq!(
        post(State(state.clone()), auth("owner"), addr)
            .await
            .unwrap()
            .0,
        StatusCode::ACCEPTED
    );
    let _done = b.gate.lock().await;
    let files = b.scan(None).unwrap();
    assert_eq!((files.len(), files[0].kind), (1, Kind::Manual));
    assert_eq!(
        state.store.list_admin_audit(1).await.unwrap()[0].action,
        "database_backup.start"
    );
    let invalid = || {
        Ok(Json(serde_json::from_value(serde_json::json!({"settings":{
        "host":"bad address","port":22,"username":"test","directory":"test","daily":14,"limitGb":20
    }})).unwrap()))
    };
    for result in [
        offsite::key(State(state.clone()), auth("member"), addr).await,
        offsite::put(State(state.clone()), auth("member"), addr, invalid()).await,
        offsite::delete(State(state.clone()), auth("member"), addr).await,
    ] {
        assert!(matches!(result, Err(AppError::Forbidden(_))));
    }
    assert!(matches!(
        offsite::key(State(state.clone()), auth("owner"), addr)
            .await
            .unwrap()
            .0,
        offsite::Reply::Key { .. }
    ));
    assert!(matches!(
        offsite::put(State(state.clone()), auth("owner"), addr, invalid())
            .await
            .unwrap()
            .0,
        offsite::Reply::Failed {
            reason: offsite::Reason::Invalid
        }
    ));
    assert!(matches!(
        offsite::delete(State(state.clone()), auth("owner"), addr)
            .await
            .unwrap()
            .0,
        offsite::Reply::Ok
    ));
    let audits = state.store.list_admin_audit(4).await.unwrap();
    for expected in [
        "database_backup.offsite.key",
        "database_backup.offsite.save",
        "database_backup.offsite.disable",
    ] {
        assert!(audits.iter().any(|entry| entry.action == expected));
    }
}

#[test]
fn turso_has_no_local_job_or_paths() {
    let (_dir, mut config) = fixture();
    config.database.mode = DatabaseMode::Turso;
    let b = Backups::new(&config, 0);
    b.before_migration(1);
    assert!(!b.due(72 * HOUR).unwrap());
    assert!(b.stale(72 * HOUR).unwrap().is_none());
    let view = b.view().unwrap();
    assert!(view.turso && view.files.is_empty() && view.key_files.is_empty());
    assert!(view.offsite.is_none());
    assert!(!b.dir.exists());
}

#[test]
fn a_regular_file_in_place_of_the_directory_is_preserved() {
    let (_dir, config) = fixture();
    let b = Backups::new(&config, 0);
    fs::write(&b.dir, "keep").unwrap();
    b.before_migration(42);
    assert_eq!(fs::read(&b.dir).unwrap(), b"keep");
    assert!(b.stale(43).is_err());
    assert!(!b.due(3600).unwrap());
    assert!(b.due(3642).unwrap());
}
