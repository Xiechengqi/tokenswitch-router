//! Why each Token Market request went where it did. The market database keeps
//! orders and attempts; this keeps the Shares that were passed over, and the
//! requests that never became an order. It lives with the other observations so
//! that it never competes with orders for the one market database.
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use tokio::task::spawn_blocking;

use super::store::{MetricsStore, metrics_error};
use crate::error::AppError;

pub const RETENTION_MS: i64 = 7 * 86_400_000;
/// Entries waiting for the disk. The oldest go first when it cannot keep up.
const QUEUE_LIMIT: usize = 4096;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS token_route_decisions (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        at_ms INTEGER NOT NULL, minute INTEGER NOT NULL,
        order_id TEXT, attempt_id TEXT, position INTEGER NOT NULL,
        buyer TEXT NOT NULL, key_id TEXT NOT NULL,
        model TEXT NOT NULL, api TEXT NOT NULL, class TEXT NOT NULL,
        reason TEXT, requests INTEGER NOT NULL DEFAULT 1,
        candidates TEXT NOT NULL,
        session TEXT, share TEXT, pool TEXT, supplier TEXT
    );
    CREATE INDEX IF NOT EXISTS idx_token_route_order ON token_route_decisions(order_id) WHERE order_id IS NOT NULL;
    CREATE INDEX IF NOT EXISTS idx_token_route_at ON token_route_decisions(at_ms);
    CREATE UNIQUE INDEX IF NOT EXISTS idx_token_route_refused
        ON token_route_decisions(minute,buyer,key_id,model,api,reason) WHERE order_id IS NULL;
";

/// Columns that came later, for a database that already has the table.
pub(super) fn upgrade(conn: &Connection) -> rusqlite::Result<()> {
    for name in ["session", "share", "pool", "supplier"] {
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('token_route_decisions') WHERE name=?1)",
            [name],
            |r| r.get::<_, bool>(0),
        )? {
            conn.execute_batch(&format!(
                "ALTER TABLE token_route_decisions ADD COLUMN {name} TEXT"
            ))?;
        }
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_token_route_session
            ON token_route_decisions(session,at_ms) WHERE session IS NOT NULL",
    )
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteDecision {
    pub at_ms: i64,
    /// `None` when the request was refused before it became an order.
    pub order_id: Option<String>,
    /// `None` when no Share was chosen.
    pub attempt_id: Option<String>,
    pub position: i64,
    pub buyer: String,
    pub key_id: String,
    pub model: String,
    pub api: String,
    pub class: String,
    /// Why no Share was chosen.
    pub reason: Option<String>,
    /// The same refusal within one minute is one row.
    pub requests: i64,
    pub candidates: Value,
    /// Which conversation, as a keyed digest. Never what the caller sent.
    pub session: Option<String>,
}

/// A refused request in a listing, without its candidates.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteRefusal {
    pub seq: i64,
    #[serde(flatten)]
    pub decision: RouteDecision,
}

#[derive(Debug, Clone, Default)]
pub struct RouteFilter {
    pub before: Option<(i64, i64)>,
    pub model: Option<String>,
    pub supplier: Option<String>,
    pub share: Option<String>,
    pub pool: Option<String>,
    pub buyer: Option<String>,
    pub session: Option<String>,
    pub limit: i64,
}

#[derive(Debug, Default)]
pub struct RouteLog(Mutex<VecDeque<RouteDecision>>);

impl RouteLog {
    pub(super) fn push(&self, item: RouteDecision) {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= QUEUE_LIMIT {
            queue.pop_front();
        }
        queue.push_back(item);
    }
    pub(super) fn take(&self) -> Vec<RouteDecision> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }
}

const COLUMNS: &str = "at_ms,order_id,attempt_id,position,buyer,key_id,model,api,class,reason,requests,candidates,seq,session";

fn read(r: &Row<'_>) -> rusqlite::Result<(i64, RouteDecision)> {
    Ok((
        r.get(12)?,
        RouteDecision {
            at_ms: r.get(0)?,
            order_id: r.get(1)?,
            attempt_id: r.get(2)?,
            position: r.get(3)?,
            buyer: r.get(4)?,
            key_id: r.get(5)?,
            model: r.get(6)?,
            api: r.get(7)?,
            class: r.get(8)?,
            reason: r.get(9)?,
            requests: r.get(10)?,
            candidates: serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or_default(),
            session: r.get(13)?,
        },
    ))
}

fn insert(conn: &mut Connection, items: &[RouteDecision]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for d in items {
        let chosen = d
            .candidates
            .as_array()
            .and_then(|list| list.iter().find(|x| x["state"] == "chosen"));
        let part = |key: &str| chosen.and_then(|x| x[key].as_str());
        tx.prepare_cached(
            "INSERT INTO token_route_decisions(at_ms,minute,order_id,attempt_id,position,buyer,key_id,model,api,class,reason,requests,candidates,session,share,pool,supplier)
             VALUES(?1,?1/60000,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
             ON CONFLICT(minute,buyer,key_id,model,api,reason) WHERE order_id IS NULL DO UPDATE SET
                requests=requests+excluded.requests,at_ms=max(at_ms,excluded.at_ms),candidates=excluded.candidates,session=excluded.session",
        )?
        .execute(params![
            d.at_ms,
            d.order_id,
            d.attempt_id,
            d.position,
            d.buyer,
            d.key_id,
            d.model,
            d.api,
            d.class,
            d.reason,
            d.requests,
            d.candidates.to_string(),
            d.session,
            part("share"),
            part("pool"),
            part("supplier"),
        ])?;
        if let Some(pool) = part("pool") {
            super::market_suspects::count(&tx, d.at_ms, &d.buyer, pool, part("supplier"))?;
        }
    }
    tx.commit()
}

impl MetricsStore {
    pub(super) async fn routes<T: Send + 'static>(
        &self,
        task: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, AppError> {
        let store = self.clone();
        spawn_blocking(move || task(&mut store.open()?).map_err(metrics_error))
            .await
            .map_err(|err| AppError::Internal(format!("market route task failed: {err}")))?
    }

    pub(super) async fn insert_routes(&self, items: Vec<RouteDecision>) -> Result<(), AppError> {
        self.routes(move |c| insert(c, &items)).await
    }

    pub async fn prune_routes(&self, now_ms: i64) -> Result<(), AppError> {
        self.routes(move |c| {
            c.execute(
                "DELETE FROM token_route_decisions WHERE at_ms<?1",
                params![now_ms - RETENTION_MS],
            )
            .map(|_| ())
        })
        .await
    }

    /// Requests that never became an order, newest first.
    pub async fn refused_routes(&self, f: RouteFilter) -> Result<Vec<RouteRefusal>, AppError> {
        self.routes(move |c| {
            let (ms, seq) = f.before.unzip();
            c.prepare(&format!(
                "SELECT {COLUMNS} FROM token_route_decisions WHERE order_id IS NULL
                   AND (?1 IS NULL OR (at_ms,seq)<(?1,?2)) AND (?3 IS NULL OR model=?3)
                   AND (?7 IS NULL OR buyer=?7) AND (?8 IS NULL OR session=?8)
                   AND ((?4 IS NULL AND ?5 IS NULL AND ?9 IS NULL) OR EXISTS(SELECT 1 FROM json_each(candidates)
                     WHERE (?4 IS NULL OR json_extract(value,'$.supplier')=?4) AND (?5 IS NULL OR json_extract(value,'$.share')=?5)
                       AND (?9 IS NULL OR json_extract(value,'$.pool')=?9)))
                 ORDER BY at_ms DESC,seq DESC LIMIT ?6"
            ))?
            .query_map(
                params![ms, seq, f.model, f.supplier, f.share, f.limit, f.buyer, f.session, f.pool],
                read,
            )?
            .map(|row| row.map(|(seq, decision)| RouteRefusal { seq, decision }))
            .collect()
        })
        .await
    }

    /// The orders of one conversation, newest first.
    pub async fn session_orders(&self, session: String) -> Result<Vec<String>, AppError> {
        self.routes(move |c| {
            c.prepare(
                "SELECT DISTINCT order_id FROM token_route_decisions
                 WHERE session=?1 AND order_id IS NOT NULL ORDER BY at_ms DESC LIMIT 2000",
            )?
            .query_map(params![session], |r| r.get(0))?
            .collect()
        })
        .await
    }

    /// Refused requests per model since a time.
    pub async fn refused_route_counts(&self, from: i64) -> Result<HashMap<String, i64>, AppError> {
        self.routes(move |c| {
            c.prepare(
                "SELECT model,sum(requests) FROM token_route_decisions
                 WHERE order_id IS NULL AND at_ms>=?1 GROUP BY model",
            )?
            .query_map(params![from], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
        })
        .await
    }

    /// Every decision made for one order, in turn.
    pub async fn order_routes(&self, order: String) -> Result<Vec<RouteDecision>, AppError> {
        self.routes(move |c| {
            c.prepare(&format!(
                "SELECT {COLUMNS} FROM token_route_decisions WHERE order_id=?1 ORDER BY seq"
            ))?
            .query_map(params![order], read)?
            .map(|row| row.map(|(_, decision)| decision))
            .collect()
        })
        .await
    }

    pub async fn refused_route(&self, seq: i64) -> Result<Option<RouteDecision>, AppError> {
        self.routes(move |c| {
            c.query_row(
                &format!(
                    "SELECT {COLUMNS} FROM token_route_decisions WHERE seq=?1 AND order_id IS NULL"
                ),
                params![seq],
                read,
            )
            .optional()
            .map(|row| row.map(|(_, decision)| decision))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decision(at_ms: i64, order: Option<&str>) -> RouteDecision {
        RouteDecision {
            at_ms,
            order_id: order.map(Into::into),
            attempt_id: order.map(|o| format!("{o}-1")),
            position: 1,
            buyer: "b".into(),
            key_id: "k".into(),
            model: "m".into(),
            api: "responses".into(),
            class: "stream".into(),
            reason: order
                .is_none()
                .then(|| "model_temporarily_unavailable".into()),
            requests: 1,
            candidates: json!([{"share":"a","supplier":"codex","state":"excluded","reason":"offline"}]),
            session: Some("s".into()),
        }
    }

    #[tokio::test]
    async fn a_repeated_refusal_is_one_row_and_orders_keep_every_decision() {
        let dir = std::env::temp_dir().join(format!("routes-{}", uuid::Uuid::new_v4()));
        let store = MetricsStore::new(dir.join("m.db"), 30);
        let t = 1_800_000_000_000;
        store
            .insert_routes(vec![
                decision(t, None),
                decision(t + 5, None),
                decision(t + 60_000, None),
                decision(t, Some("o")),
                decision(t + 1, Some("o")),
            ])
            .await
            .unwrap();
        let page = |before, limit, share: Option<&str>| {
            store.refused_routes(RouteFilter {
                before,
                limit,
                share: share.map(Into::into),
                ..Default::default()
            })
        };
        let all = page(None, 10, None).await.unwrap();
        assert_eq!(
            all.iter()
                .map(|r| (r.decision.at_ms - t, r.decision.requests))
                .collect::<Vec<_>>(),
            [(60_000, 1), (5, 2)]
        );
        let next = page(Some((all[0].decision.at_ms, all[0].seq)), 1, Some("a"));
        assert_eq!(next.await.unwrap()[0].seq, all[1].seq);
        assert!(page(None, 10, Some("z")).await.unwrap().is_empty());
        assert_eq!(store.order_routes("o".into()).await.unwrap().len(), 2);
        assert_eq!(store.refused_route_counts(t).await.unwrap()["m"], 3);
        let one = store.refused_route(all[0].seq).await.unwrap().unwrap();
        assert_eq!(one.candidates[0]["reason"], "offline");

        store.prune_routes(t + 6 + RETENTION_MS).await.unwrap();
        assert_eq!(store.refused_route_counts(0).await.unwrap()["m"], 1);
        assert!(store.order_routes("o".into()).await.unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_stalled_disk_drops_the_oldest() {
        let log = RouteLog::default();
        for i in 0..QUEUE_LIMIT as i64 + 2 {
            log.push(decision(i, None));
        }
        let items = log.take();
        assert_eq!((items.len(), items[0].at_ms), (QUEUE_LIMIT, 2));
        assert!(log.take().is_empty());
    }
}
