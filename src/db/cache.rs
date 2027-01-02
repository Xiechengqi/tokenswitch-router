//! Idle statements for one local SQLite handle. Only successful operations
//! return a statement. On error or unwind the last libsql owner finalizes it.
use super::*;
use hashlink::LruCache;

pub(super) struct Cache {
    idle: Mutex<LruCache<String, libsql::Statement>>,
    #[cfg(test)]
    prepares: AtomicU64,
}

impl Cache {
    pub(super) fn new(mode: ConnectionMode, capacity: usize) -> Option<Arc<Self>> {
        (mode == ConnectionMode::Local).then(|| {
            Arc::new(Self {
                idle: Mutex::new(LruCache::new(capacity)),
                #[cfg(test)]
                prepares: AtomicU64::new(0),
            })
        })
    }

    pub(super) async fn take(
        &self,
        conn: &libsql::Connection,
        sql: &str,
    ) -> Result<libsql::Statement> {
        if let Some(stmt) = self
            .idle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(sql)
        {
            return Ok(stmt);
        }
        #[cfg(test)]
        self.prepares.fetch_add(1, Ordering::Relaxed);
        Ok(conn.prepare(sql).await?)
    }

    pub(super) fn put(&self, sql: String, stmt: libsql::Statement) {
        stmt.reset();
        self.idle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sql, stmt);
    }
}

/// A reused statement keeps its previous bindings, whereas a parameter that
/// was never bound is NULL. Bind every parameter so the two are the same.
pub(super) fn complete(params: LibsqlParams, stmt: &libsql::Statement) -> LibsqlParams {
    let mut values = match params {
        LibsqlParams::None => Vec::new(),
        LibsqlParams::Positional(values) => values,
        named => return named,
    };
    values.resize(stmt.parameter_count().max(values.len()), types::Value::Null);
    LibsqlParams::Positional(values)
}

/// Idle statements also keep a copy of their last values.
fn small(params: &LibsqlParams) -> bool {
    let LibsqlParams::Positional(values) = params else {
        return matches!(params, LibsqlParams::None);
    };
    let bytes: usize = values
        .iter()
        .map(|v| match v {
            types::Value::Text(v) => v.len(),
            types::Value::Blob(v) => v.len(),
            _ => 8,
        })
        .sum();
    bytes <= 16 * 1024
}

impl Connection {
    pub(super) fn cache_for(&self, sql: &str, params: &LibsqlParams) -> Option<Arc<Cache>> {
        let cache = self.statements.as_ref()?;
        if sql.len() > 8192 || !small(params) {
            return None;
        }
        let word = sql.split_ascii_whitespace().next()?;
        [
            "SELECT",
            "INSERT",
            "UPDATE",
            "DELETE",
            "WITH",
            "REPLACE",
            "SAVEPOINT",
            "RELEASE",
        ]
        .iter()
        .any(|verb| word.eq_ignore_ascii_case(verb))
        .then(|| cache.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database_lock::DatabaseLock;
    use crate::test_support::TestDirectory;

    fn prepares(c: &Connection) -> u64 {
        c.statements
            .as_ref()
            .unwrap()
            .prepares
            .load(Ordering::Relaxed)
    }

    #[test]
    fn shared_across_transactions_and_missing_parameters_are_null() -> Result<()> {
        let c = Connection::open_in_memory()?;
        c.execute_batch("CREATE TABLE t (k TEXT, secret BLOB)")?;
        let insert = "INSERT INTO t VALUES (?1, ?2)";
        assert_eq!(c.execute(insert, params!["one", vec![1_u8, 2]])?, 1);
        let tx = c.transaction()?;
        assert_eq!(tx.execute(insert, params!["two"])?, 1);
        tx.commit()?;
        assert_eq!(prepares(&c), 1);
        let rows = c.query_owned("SELECT k,secret FROM t ORDER BY rowid", [])?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].get::<_, String>(0)?, "two");
        assert_eq!(rows[1].values[1], types::Value::Null);
        let sql = "SELECT ?1, ?2";
        c.clone().query_owned(sql, params!["key", "secret"])?;
        assert_eq!(
            c.query_owned(sql, [])?[0].values,
            vec![types::Value::Null; 2]
        );
        assert_eq!(prepares(&c), 3);
        for _ in 0..2 {
            c.execute_batch("SAVEPOINT nested")?;
            c.execute_batch("RELEASE nested")?;
        }
        assert_eq!(prepares(&c), 5);
        Ok(())
    }

    #[test]
    fn nested_queries_check_out_distinct_statements() -> Result<()> {
        let c = Connection::open_in_memory()?;
        let nested = c.clone();
        let sql = "SELECT ?1 UNION ALL SELECT ?1+1";
        c.read_rows(sql, params![1], move |mut rows| async move {
            assert_eq!(rows.next().await?.unwrap().get::<i64>(0)?, 1);
            assert_eq!(
                nested.query_row(sql, params![8], |r| r.get::<_, i64>(0))?,
                8
            );
            assert_eq!(rows.next().await?.unwrap().get::<i64>(0)?, 2);
            Ok(())
        })?;
        assert_eq!(prepares(&c), 2);
        assert_eq!(c.query_owned(sql, params![4])?.len(), 2);
        assert_eq!(prepares(&c), 2);
        Ok(())
    }

    #[test]
    fn first_row_empty_result_and_unwind_release_the_vm() -> Result<()> {
        let c = Connection::open_in_memory()?;
        c.execute_batch("CREATE TABLE t (n); INSERT INTO t VALUES(1),(2)")?;
        let sql = "UPDATE t SET n=n+1 WHERE n>?1 RETURNING n";
        let tx = c.transaction()?;
        tx.query_one_owned(sql, params![0])?.unwrap();
        tx.commit()?;
        assert!(c.query_one_owned(sql, params![10])?.is_none());
        let tx = c.transaction()?;
        let failed: Result<()> = tx.read_rows(sql, params![0], |mut rows| async move {
            rows.next().await?.unwrap();
            panic!("interrupt row consumption")
        });
        assert!(matches!(failed, Err(Error::Runtime(_))));
        tx.commit()?;
        assert_eq!(prepares(&c), 1);
        assert_eq!(c.query_owned(sql, params![0])?.len(), 2);
        assert_eq!(prepares(&c), 2);
        Ok(())
    }

    #[test]
    fn failed_statements_are_discarded_and_schema_changes_refresh_columns() -> Result<()> {
        let c = Connection::open_in_memory()?;
        c.execute_batch("CREATE TABLE t (n INTEGER PRIMARY KEY)")?;
        let sql = "INSERT INTO t(n) VALUES (?1)";
        c.execute(sql, params![1])?;
        assert!(matches!(c.execute(sql, params![1]),
            Err(Error::Database(libsql::Error::SqliteFailure(libsql::ffi::SQLITE_CONSTRAINT_PRIMARYKEY, message)))
            if message.contains("UNIQUE constraint failed: t.n")));
        c.execute(sql, params![2])?;
        assert_eq!(prepares(&c), 2);
        let select = "SELECT * FROM t";
        assert_eq!(c.query_owned(select, [])?[0].column_count(), 1);
        c.execute_batch("ALTER TABLE t ADD COLUMN extra TEXT DEFAULT 'ok'")?;
        assert_eq!(
            c.query_one_owned(select, [])?
                .unwrap()
                .get::<_, String>(1)?,
            "ok"
        );
        assert_eq!(c.query_owned(select, [])?[0].column_count(), 2);
        assert_eq!(prepares(&c), 3);
        assert!(matches!(
            c.execute(select, []),
            Err(Error::Database(libsql::Error::ExecuteReturnedRows))
        ));
        assert_eq!(c.query_owned(select, [])?.len(), 2);
        assert_eq!(prepares(&c), 4);
        Ok(())
    }

    #[test]
    fn bounded_lru_skips_special_and_long_sql_and_replicas() -> Result<()> {
        let c = Connection::open_in_memory()?;
        for sql in [
            "PRAGMA user_version",
            "EXPLAIN SELECT 1",
            "CREATE TABLE t (n)",
            "BEGIN",
            "ATTACH",
            "VACUUM",
        ] {
            assert!(c.cache_for(sql, &LibsqlParams::None).is_none());
        }
        c.query_owned(&format!("SELECT 0{}", " ".repeat(8192)), [])?;
        for n in 0..256 {
            c.query_owned(&format!("SELECT {n}"), [])?;
        }
        for n in [0, 256, 0, 1] {
            c.query_owned(&format!("SELECT {n}"), [])?;
        }
        assert_eq!(prepares(&c), 258);
        let db = block_on_local(libsql::Builder::new_local(":memory:").build())?;
        let replica =
            Connection::from_database(db, ConnectionMode::TursoReplica, 0, None, LOCAL_STATEMENTS)?;
        assert!(replica.cache_for("SELECT 1", &LibsqlParams::None).is_none());
        Ok(())
    }

    #[test]
    fn idle_statements_allow_reader_return_and_last_close() -> Result<()> {
        let dir = TestDirectory::new().unwrap();
        let path = dir.path().join("cache.db");
        let c = Connection::open(&path)?;
        c.pragma_update(None, "journal_mode", "WAL")?;
        c.execute_batch("CREATE TABLE t (n)")?;
        c.execute("INSERT INTO t VALUES (?1)", params![1])?;
        let db = DatabaseLock::new(c);
        let reader = db.open_reader().unwrap();
        let sql = "SELECT * FROM t";
        reader.query_owned(sql, [])?;
        let cache = Arc::downgrade(reader.statements.as_ref().unwrap());
        drop(reader);
        let reader = db.open_reader().unwrap();
        assert!(cache.ptr_eq(&Arc::downgrade(reader.statements.as_ref().unwrap())));
        assert_eq!(
            reader
                .statements
                .as_ref()
                .unwrap()
                .idle
                .lock()
                .unwrap()
                .capacity(),
            64
        );
        reader.query_owned(sql, [])?;
        assert_eq!(prepares(&reader), 1);
        drop(reader);
        drop(db);
        assert!(cache.upgrade().is_none());
        assert!(!dir.path().join("cache.db-wal").exists());
        std::fs::remove_file(path).unwrap();
        Ok(())
    }
}
