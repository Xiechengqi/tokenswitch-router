use super::{AppError, Connection, params};
use crate::metrics::{market_routes::RETENTION_MS, store::MetricsStore};

const USER_CAP: i64 = 10_000;
const TOTAL_CAP: i64 = 200_000;
const BATCH: i64 = 1_000;
const MAX_BATCHES: usize = 20;

// Count on the covering indexes, outside any write transaction. The high
// water marks protect new rows if the administrator clears between batches.
const USERS: &str = "SELECT user_id, count(*) - ?1, max(seq)
    FROM gateway_requests INDEXED BY idx_gateway_user
    GROUP BY user_id HAVING count(*) > ?1";
const ALL: &str = "SELECT count(*) - ?1, max(seq)
    FROM gateway_requests INDEXED BY idx_gateway_ended";
const EXPIRED: &str = "DELETE FROM gateway_requests WHERE seq IN (
    SELECT seq FROM gateway_requests WHERE ended_ms < ?1 ORDER BY ended_ms,seq LIMIT ?2)";
const PER_USER: &str = "DELETE FROM gateway_requests WHERE seq IN (
    SELECT seq FROM gateway_requests INDEXED BY idx_gateway_user
    WHERE user_id=?1 AND seq<=?2 ORDER BY started_ms,seq LIMIT ?3)";
const GLOBAL: &str = "DELETE FROM gateway_requests WHERE seq IN (
    SELECT seq FROM gateway_requests INDEXED BY idx_gateway_ended
    WHERE seq<=?1 ORDER BY ended_ms,seq LIMIT ?2)";

fn prune(c: &Connection, now: i64, user_cap: i64, total_cap: i64) -> rusqlite::Result<()> {
    let mut batches = 0;
    // Each DELETE is its own transaction. Never keep a SELECT cursor open
    // across a delete or hold the SQLite writer while yielding.
    let mut remove = |mut count: i64, delete: &mut dyn FnMut(i64) -> rusqlite::Result<usize>| {
        while count > 0 {
            let limit = count.min(BATCH);
            let deleted = delete(limit)? as i64;
            if deleted == 0 {
                break;
            }
            batches += 1;
            if batches == MAX_BATCHES {
                return Ok::<_, rusqlite::Error>(false);
            }
            std::thread::yield_now();
            if deleted < limit {
                break;
            }
            count -= deleted;
        }
        Ok(true)
    };
    if !remove(i64::MAX, &mut |n| {
        c.execute(EXPIRED, params![now - RETENTION_MS, n])
    })? {
        return Ok(());
    }
    let users = c
        .prepare(USERS)?
        .query_map([user_cap], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (user, count, last) in users {
        if !remove(count, &mut |n| c.execute(PER_USER, params![user, last, n]))? {
            return Ok(());
        }
    }
    let (count, last): (i64, Option<i64>) =
        c.query_row(ALL, [total_cap], |r| Ok((r.get(0)?, r.get(1)?)))?;
    remove(count, &mut |n| c.execute(GLOBAL, params![last, n]))?;
    Ok(())
}

impl MetricsStore {
    pub(super) async fn prune_gateway_requests(&self, now: i64) -> Result<(), AppError> {
        self.routes(move |c| {
            c.busy_timeout(std::time::Duration::from_millis(250))?;
            match prune(c, now, USER_CAP, TOTAL_CAP) {
                Err(error) if super::missing_gateway_table(&error) => Ok(()),
                result => result,
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::gateway_requests::SCHEMA;

    fn db() -> Connection {
        crate::db::initialize_sqlite_runtime().unwrap();
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        c
    }

    #[test]
    fn caps_count_and_select_victims_on_covering_indexes() {
        let c = db();
        for (sql, index) in [
            (USERS, "idx_gateway_user"),
            (PER_USER, "idx_gateway_user"),
            (ALL, "idx_gateway_ended"),
            (GLOBAL, "idx_gateway_ended"),
            (EXPIRED, "idx_gateway_ended"),
        ] {
            let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let args = vec![1i64; stmt.parameter_count()];
            let plan = stmt
                .query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join(" ");
            assert!(plan.contains(&format!("COVERING INDEX {index}")), "{plan}");
            assert!(!plan.contains("TEMP B-TREE"), "{plan}");
        }
    }

    #[test]
    fn expires_then_limits_each_user_then_limits_the_whole_site() {
        let c = db();
        c.execute_batch(
            "INSERT INTO gateway_requests
            (user_id,started_ms,ended_ms,tool,trouble,outcome,switched,event) VALUES
            ('a',6,6,'unknown',0,1,0,'{}'),('a',1,20,'unknown',0,1,0,'{}'),
            ('a',4,4,'unknown',0,1,0,'{}'),('b',5,5,'unknown',0,1,0,'{}'),
            ('b',2,2,'unknown',0,1,0,'{}'),('c',3,3,'unknown',0,1,0,'{}')",
        )
        .unwrap();
        prune(&c, RETENTION_MS + 3, 2, 3).unwrap();
        let remaining = c
            .prepare("SELECT seq FROM gateway_requests ORDER BY seq")
            .unwrap()
            .query_map([], |r| r.get::<_, i64>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(remaining, [1, 3, 4]);
    }

    #[test]
    fn one_round_stops_after_twenty_small_transactions() {
        let c = db();
        c.execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<21001)
            INSERT INTO gateway_requests(user_id,started_ms,ended_ms,tool,trouble,outcome,switched,event)
            SELECT 'u',i,i,'unknown',0,1,0,'{}' FROM n").unwrap();
        let left = || {
            c.query_row("SELECT count(*) FROM gateway_requests", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
        };
        prune(&c, RETENTION_MS + 30000, USER_CAP, TOTAL_CAP).unwrap();
        assert_eq!(left(), 1001);
        assert_eq!(c.changes(), 1000);
        prune(&c, RETENTION_MS + 30000, USER_CAP, TOTAL_CAP).unwrap();
        assert_eq!(left(), 0);
        assert_eq!(c.changes(), 1);
    }
}
