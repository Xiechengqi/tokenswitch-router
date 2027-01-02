//! Why each Token Market request went where it did. The market database keeps
//! orders and attempts; this keeps the Shares that were passed over, and the
//! requests that never became an order. It lives with the other observations so
//! that it never competes with orders for the one market database.
use super::pool::run;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::store::{MetricsStore, metrics_error, parse_duration_to_secs, window_end};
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

pub(super) const SUPPLY_WINDOW_SECS: i64 = 600;
/// This runs with every sample, so it must never hold the next one up.
const SUPPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// Share -> actual model -> (executing app, successful replies).
pub(crate) type ShareReplies = HashMap<String, HashMap<String, Vec<(String, u64)>>>;
/// Share IDs -> (usable until, counts; None after a failed read).
pub(super) type ShareRepliesCache =
    Arc<Mutex<HashMap<String, (std::time::Instant, Option<Arc<ShareReplies>>)>>>;
const REPLIES_TTL: Duration = Duration::from_secs(600);
const REPLIES_RETRY: Duration = Duration::from_secs(60);
pub(super) const PAGE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Serialize)]
pub struct ModelRefusals {
    range: String,
    items: Vec<ModelRefusal>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ModelRefusal {
    model: String,
    unavailable: i64,
    busy: i64,
    limited: i64,
    admitted: i64,
    reason: String,
    last_at_ms: i64,
    #[serde(skip)]
    minutes: i64,
    #[serde(skip)]
    last_order: Option<i64>,
    #[serde(skip)]
    last_supply: Option<i64>,
}

fn main_reason(candidates: &str) -> String {
    let candidates: Value = serde_json::from_str(candidates).unwrap_or_default();
    let mut counts = std::collections::BTreeMap::new();
    let candidates = candidates.as_array().map_or(&[][..], Vec::as_slice);
    for reason in candidates.iter().filter_map(|c| c["reason"].as_str()) {
        *counts.entry(reason).or_insert(0) += 1;
    }
    let unknown = if candidates.is_empty() {
        "not_listed"
    } else {
        "other"
    };
    counts
        .into_iter()
        .max_by_key(|&(_, n)| n)
        .map_or(unknown, |(reason, _)| reason)
        .into()
}

fn model_refusals(
    conn: &Connection,
    start_ms: i64,
    end_ms: i64,
    limit: Option<usize>,
) -> rusqlite::Result<Vec<ModelRefusal>> {
    conn.prepare_cached(include_str!("refusals.sql"))?
        .query_map(
            params![
                start_ms,
                end_ms,
                limit.is_some(),
                limit.map_or(-1, |n| n.min(10) as i64)
            ],
            |r| {
                let busy = r.get(2)?;
                let last_supply = r.get::<_, Option<i64>>(7)?;
                Ok(ModelRefusal {
                    model: r.get(0)?,
                    unavailable: r.get::<_, i64>(1)? - busy,
                    busy,
                    limited: r.get(3)?,
                    admitted: r.get(4)?,
                    minutes: r.get(5)?,
                    last_order: r.get(6)?,
                    last_supply,
                    last_at_ms: r.get(8)?,
                    reason: if last_supply.is_some() {
                        main_reason(&r.get::<_, String>(10)?)
                    } else {
                        r.get(9)?
                    },
                })
            },
        )?
        .collect()
}

/// The index of refusals answers the usual case, that there were none, however
/// many orders the window holds.
fn supply_refused(conn: &Connection, start_ms: i64, end_ms: i64) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM token_route_decisions INDEXED BY idx_token_route_refused
           WHERE order_id IS NULL AND minute BETWEEN ?1 AND ?2
             AND reason IN ('model_temporarily_unavailable','market_busy'))",
    )?
    .query_row(params![start_ms / 60_000, end_ms / 60_000], |r| r.get(0))
}

/// refusals.sql returns one row per model, ordered by refusal count. Its latest
/// supply refusal assigns that model to exactly one alert.
pub(super) fn unavailable_details(rows: &[ModelRefusal]) -> Vec<(Option<&str>, Value)> {
    let mut alerts = Vec::new();
    let mut models = Vec::new();
    let mut count = 0;
    let mut total = 0;
    for row in rows {
        let refused = row.unavailable + row.busy;
        if refused < 3
            || row.minutes < 2
            || refused < row.admitted
            || row.last_supply <= row.last_order
        {
            continue;
        }
        let Some(model) = super::llm_targets::label(&row.model) else {
            continue;
        };
        let reason = super::llm_targets::label(&row.reason).unwrap_or("other");
        let entry = serde_json::json!({
            "model": model, "refused": refused, "admitted": row.admitted,
            "busy": row.busy, "reason": reason,
        });
        if reason == "not_listed" {
            count += 1;
            total += refused;
            if models.len() < 5 {
                models.push(entry);
            }
        } else {
            alerts.push((Some(model), serde_json::json!({
                "windowSeconds": SUPPLY_WINDOW_SECS, "refused": refused, "modelCount": 1, "models": [entry],
            })));
        }
    }
    if count > 0 {
        alerts.push((None, serde_json::json!({
            "windowSeconds": SUPPLY_WINDOW_SECS, "refused": total, "modelCount": count, "models": models,
        })));
    }
    alerts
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
    let mut stmt = tx.prepare_cached(
            "INSERT INTO token_route_decisions(at_ms,minute,order_id,attempt_id,position,buyer,key_id,model,api,class,reason,requests,candidates,session,share,pool,supplier)
             VALUES(?1,?1/60000,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
             ON CONFLICT(minute,buyer,key_id,model,api,reason) WHERE order_id IS NULL DO UPDATE SET
                requests=requests+excluded.requests,at_ms=max(at_ms,excluded.at_ms),candidates=excluded.candidates,session=excluded.session",
        )?;
    for d in items {
        let chosen = d
            .candidates
            .as_array()
            .and_then(|list| list.iter().find(|x| x["state"] == "chosen"));
        let part = |key: &str| chosen.and_then(|x| x[key].as_str());
        stmt.execute(params![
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
    drop(stmt);
    tx.commit()
}

impl MetricsStore {
    pub(super) async fn routes<T: Send + 'static>(
        &self,
        task: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, AppError> {
        run(&self.pool, move |conn| task(conn).map_err(metrics_error))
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

    /// Seven-day counts only rank models, and the selling page asks every 15 seconds,
    /// so one read per set of Shares lasts ten minutes.
    pub(crate) async fn share_replies(
        &self,
        ids: Vec<String>,
        now_ms: i64,
    ) -> Result<Arc<ShareReplies>, AppError> {
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let key = Value::from(ids).to_string();
        let now = std::time::Instant::now();
        if let Some((_, counts)) = self
            .share_replies
            .lock()
            .unwrap()
            .get(&key)
            .filter(|(until, _)| now < *until)
        {
            return counts
                .clone()
                .ok_or_else(|| AppError::ServiceUnavailable("metrics read timed out".into()));
        }
        let result = self
            .read_share_replies(key.clone(), now_ms)
            .await
            .map(Arc::new);
        let ttl = if result.is_ok() {
            REPLIES_TTL
        } else {
            REPLIES_RETRY
        };
        let mut cache = self.share_replies.lock().unwrap();
        cache.retain(|_, (until, _)| now < *until);
        cache.insert(key, (now + ttl, result.as_ref().ok().cloned()));
        result
    }

    /// llm_analytics filters non-inference traffic and applies the normal completion
    /// rules to llm_request_metrics. service_time uses idx_llm_service_time.
    async fn read_share_replies(&self, ids: String, now_ms: i64) -> Result<ShareReplies, AppError> {
        self.timed_read(SUPPLY_TIMEOUT, move |c| {
            let mut counts = ShareReplies::new();
            let mut stmt = c.prepare_cached(
                "SELECT share_id,trim(actual_model),coalesce(app_type,''),count(*)
                 FROM llm_analytics WHERE service_time BETWEEN ?1 AND ?2 AND service_ok=1
                   AND share_id IN (SELECT value FROM json_each(?3)) AND actual_model <> ''
                 GROUP BY share_id,trim(actual_model),app_type",
            )?;
            let end = now_ms / 1000;
            let mut rows = stmt.query(params![end - 7 * 86400, end, ids])?;
            while let Some(r) = rows.next()? {
                counts
                    .entry(r.get(0)?)
                    .or_default()
                    .entry(r.get(1)?)
                    .or_default()
                    .push((r.get(2)?, r.get(3)?));
            }
            Ok(counts)
        })
        .await
    }

    /// Like `routes`, but the query is stopped when it takes too long.
    pub(super) async fn timed_read<T: Send + 'static>(
        &self,
        limit: Duration,
        task: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, AppError> {
        let timed_out = || AppError::ServiceUnavailable("metrics read timed out".into());
        let (send, mut handle) = tokio::sync::oneshot::channel();
        let query = run(&self.pool, move |c| {
            let active = Arc::new(Mutex::new(Some(c.get_interrupt_handle())));
            send.send(active.clone()).map_err(|_| timed_out())?;
            let result = task(c);
            // Revoke the interrupt before the next borrower can run SQL.
            active.lock().unwrap().take();
            let value = result.map_err(metrics_error)?;
            // Only timed reads enable query_only. Setting even an unchanged
            // flag emits OP_Expire and recompiles every cached writer statement.
            if c.pragma_query_value(None, "query_only", |r| r.get::<_, bool>(0))
                .map_err(metrics_error)?
            {
                c.pragma_update(None, "query_only", false)
                    .map_err(metrics_error)?;
            }
            Ok(value)
        });
        if let Ok(result) = tokio::time::timeout(limit, query).await {
            return result
                .map_err(|e| AppError::Internal(format!("metrics read task failed: {e}")))?;
        }
        handle.close(); // A worker still waiting for open() must skip the query.
        if let Ok(active) = handle.try_recv()
            && let Some(handle) = active.lock().unwrap().as_ref()
        {
            handle.interrupt();
        }
        Err(timed_out())
    }

    pub(super) async fn supply_window(&self, end: i64) -> Result<Vec<ModelRefusal>, AppError> {
        let (start, end) = ((end - SUPPLY_WINDOW_SECS) * 1000, end * 1000);
        self.timed_read(SUPPLY_TIMEOUT, move |c| {
            if supply_refused(c, start, end)? {
                model_refusals(c, start, end, None)
            } else {
                Ok(Vec::new())
            }
        })
        .await
    }

    pub async fn llm_refusals(
        &self,
        range: String,
        limit: usize,
        end: Option<i64>,
    ) -> Result<ModelRefusals, AppError> {
        let seconds = parse_duration_to_secs(&range)
            .ok_or_else(|| AppError::BadRequest("invalid metrics range".into()))?;
        let end = window_end(end)?;
        let items = self
            .timed_read(PAGE_TIMEOUT, move |c| {
                model_refusals(c, (end - seconds) * 1000, end * 1000, Some(limit))
            })
            .await?;
        Ok(ModelRefusals { range, items })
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
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn decision(at_ms: i64, order: Option<&str>) -> RouteDecision {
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

    fn routes(items: &[RouteDecision]) -> Connection {
        crate::db::initialize_sqlite_runtime().unwrap();
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        insert(&mut conn, items).unwrap();
        conn
    }

    fn at(conn: &Connection, end_ms: i64) -> Option<Value> {
        let rows = model_refusals(conn, end_ms - SUPPLY_WINDOW_SECS * 1000, end_ms, None).unwrap();
        unavailable_details(&rows)
            .into_iter()
            .next()
            .map(|(_, details)| details)
    }

    #[test]
    fn december_supply_windows_match_the_reported_fifteen_second_samples() {
        // The incident report gives totals and transition times, not individual
        // request timestamps. Reproduce those windows with minute buckets.
        let ms = |time: &str| {
            chrono::DateTime::parse_from_rfc3339(&format!("2026-12-{time}Z"))
                .unwrap()
                .timestamp_millis()
        };
        let refusal = |time: &str, requests, reason: &str| {
            let mut d = decision(ms(time), None);
            d.model = "gpt-6.3-astra".into();
            d.requests = requests;
            d.candidates = json!([{"reason":reason}]);
            d
        };
        let mut admitted = decision(ms("26T18:44:20"), Some("accepted"));
        admitted.model = "gpt-6.3-astra".into();
        let mut busy = refusal("27T17:22:30", 10, "share_busy");
        busy.reason = Some("market_busy".into());
        let conn = routes(&[
            refusal("26T18:41:50", 20, "suspended"),
            refusal("26T18:42:50", 15, "suspended"),
            refusal("26T18:43:30", 20, "suspended"),
            admitted,
            refusal("27T00:44:10", 1, "account_unavailable"),
            refusal("27T00:46:10", 1, "account_unavailable"),
            refusal("27T00:48:20", 1, "account_unavailable"),
            refusal("27T00:50:10", 1, "provider_unavailable"),
            refusal("27T00:52:10", 1, "provider_unavailable"),
            refusal("27T00:54:09", 1, "provider_unavailable"),
            refusal("27T00:57:10", 2, "provider_unavailable"),
            refusal("27T14:53:30", 6, "offline"),
            busy,
            refusal("28T07:27:10", 1, "offline"),
        ]);
        for (start, stop) in [
            ("26T18:42:55", "26T18:44:25"),
            ("27T00:48:25", "27T01:04:10"),
        ] {
            let (start, stop) = (ms(start), ms(stop));
            for t in (start - 15_000..=stop).step_by(15_000) {
                assert_eq!(at(&conn, t).is_some(), (start..stop).contains(&t), "{t}");
            }
        }
        assert_eq!(at(&conn, ms("26T18:43:55")).unwrap()["refused"], 55);
        assert_eq!(
            at(&conn, ms("27T00:57:25")).unwrap()["models"][0]["reason"],
            "provider_unavailable"
        );
        for t in ["27T14:54:00", "27T17:23:00", "28T07:28:00"] {
            assert!(at(&conn, ms(t)).is_none());
        }
    }

    #[test]
    fn supply_counts_minutes_requests_and_distinct_orders_in_a_half_open_window() {
        let mut items = vec![decision(0, None), decision(60_000, None)];
        assert!(at(&routes(&items), 600_000).is_none()); // two minutes, two requests
        let burst = routes(&[decision(1, None), decision(2, None), decision(3, None)]);
        assert!(at(&burst, 600_000).is_none());
        for id in ["a", "b", "c", "c"] {
            items.push(decision(30_000, Some(id)));
        }
        let mut busy = decision(90_000, None);
        busy.reason = Some("market_busy".into());
        busy.candidates = json!([{"share":"private","reason":"offline"},
            {"share":"private2","reason":"account_busy"},{"reason":"account_busy"}]);
        items.push(busy);
        let conn = routes(&items);
        assert_eq!(
            at(&conn, 600_000).unwrap(),
            json!({
                "windowSeconds":600, "refused":3, "modelCount":1,
                "models":[{"model":"m","refused":3,"admitted":3,"busy":1,"reason":"account_busy"}]
            })
        );
        assert!(at(&conn, 600_001).is_none());
        items.push(decision(50_000, Some("d")));
        assert!(at(&routes(&items), 600_000).is_none()); // more orders than refusals
        items.pop();
        for t in [90_000, 90_001] {
            let mut same_order = items.clone();
            same_order.push(decision(t, Some("a")));
            assert!(at(&routes(&same_order), 600_000).is_none());
        }
    }

    #[test]
    fn search_refusals_alone_show_as_buyer_limits_without_a_supply_alert() {
        let mut first = decision(1_000, None);
        first.model = "gpt-6.1-sol".into();
        first.reason = Some("token_market_search_unavailable".into());
        first.requests = 2;
        let mut second = first.clone();
        second.at_ms = 61_000;
        second.requests = 1;
        let conn = routes(&[first, second]);
        let page = model_refusals(&conn, 0, 120_000, Some(10)).unwrap();
        assert_eq!(page.len(), 1);
        let row = &page[0];
        assert_eq!(row.model, "gpt-6.1-sol");
        assert_eq!(row.reason, "token_market_search_unavailable");
        assert_eq!(
            (row.unavailable, row.busy, row.limited, row.admitted),
            (0, 0, 3, 0)
        );
        assert_eq!(row.last_at_ms, 61_000);
        assert!(!supply_refused(&conn, 0, 120_000).unwrap());
        assert!(at(&conn, 120_000).is_none());
    }

    #[test]
    fn supplier_scope_is_visible_but_only_real_shortages_can_trigger_an_alert() {
        let mut items = [61_000, 121_000]
            .map(|at_ms| {
                let mut d = decision(at_ms, None);
                d.requests = 2;
                d.reason = Some("token_market_supplier_scope".into());
                d.candidates = json!([]);
                d
            })
            .to_vec();
        let conn = routes(&items);
        let row = &model_refusals(&conn, 0, 600_000, Some(10)).unwrap()[0];
        assert_eq!(row.reason, "token_market_supplier_scope");
        assert_eq!(
            (row.limited, row.unavailable, row.busy, row.minutes),
            (4, 0, 0, 0)
        );
        assert!(!supply_refused(&conn, 0, 600_000).unwrap());
        assert!(at(&conn, 600_000).is_none());

        for at_ms in [1_000, 1_001, 61_001] {
            let mut real = decision(at_ms, None);
            real.candidates = json!([]);
            items.push(real);
        }
        let conn = routes(&items);
        let row = &model_refusals(&conn, 0, 600_000, Some(10)).unwrap()[0];
        assert_eq!(
            (row.limited, row.unavailable, row.busy, row.minutes),
            (4, 3, 0, 2)
        );
        assert!(supply_refused(&conn, 0, 600_000).unwrap());
        let alert = at(&conn, 600_000).unwrap();
        assert_eq!(alert["refused"], 3);
        assert_eq!(alert["models"][0]["reason"], "not_listed");
    }

    #[test]
    fn sellers_a_buyer_stopped_using_are_a_buyer_limit_and_never_an_alert() {
        let items = [61_000, 121_000].map(|at_ms| {
            let mut d = decision(at_ms, None);
            d.requests = 2;
            d.reason = Some("token_market_excluded_sellers".into());
            d.candidates = json!([]);
            d
        });
        let conn = routes(&items);
        let row = &model_refusals(&conn, 0, 600_000, Some(10)).unwrap()[0];
        assert_eq!(row.reason, "token_market_excluded_sellers");
        assert_eq!((row.limited, row.unavailable, row.busy), (4, 0, 0));
        assert!(!supply_refused(&conn, 0, 600_000).unwrap());
        assert!(at(&conn, 600_000).is_none());
    }

    #[test]
    fn buyer_limits_never_count_as_supply_or_extend_its_window() {
        let mut items = Vec::new();
        for (i, code) in [
            "token_market_balance_low",
            "token_market_key_busy",
            "token_market_key_limit",
            "token_market_price_limit",
            "rate_limited",
            "token_market_rate_limit",
            "token_market_parallel_limit",
            "token_market_drop_limit",
        ]
        .into_iter()
        .enumerate()
        {
            let mut d = decision((i as i64 + 2) * 60_000, None);
            d.requests = 100;
            d.reason = Some(code.into());
            items.push(d);
        }
        let conn = routes(&items);
        assert!(at(&conn, 600_000).is_none());
        let row = &model_refusals(&conn, 0, 600_000, Some(10)).unwrap()[0];
        assert_eq!(row.reason, "rate_limited");
        assert_eq!((row.limited, row.unavailable, row.busy), (800, 0, 0));
        items.extend([decision(0, None), decision(1, None), decision(60_000, None)]);
        let details = at(&routes(&items), 600_000).unwrap();
        assert_eq!(details["refused"], 3);
        assert_eq!(details["models"][0]["reason"], "offline");
        items.push(decision(90_000, Some("ok")));
        assert!(at(&routes(&items), 600_000).is_none());
    }

    #[test]
    fn alert_totals_include_models_beyond_both_display_limits() {
        let mut items = Vec::new();
        for n in 1..=12 {
            for time in [0, 60_000] {
                let mut d = decision(time, None);
                d.model = format!("m{n}");
                d.requests = n + 1;
                d.candidates = json!([]);
                items.push(d);
            }
        }
        let conn = routes(&items);
        let details = at(&conn, 120_000).unwrap();
        assert_eq!(details["modelCount"], 12);
        assert_eq!(details["refused"], 180);
        let models = details["models"].as_array().unwrap();
        assert_eq!(models.len(), 5);
        assert_eq!(models[0]["model"], "m12");
        assert_eq!(models[4]["model"], "m8");
        assert_eq!(models[0]["reason"], "not_listed");
        let page = model_refusals(&conn, 0, 120_000, Some(50)).unwrap();
        assert_eq!(page.len(), 10);
        assert_eq!(page[9].model, "m3");
    }

    #[test]
    fn a_model_switching_supply_reasons_is_counted_only_on_the_latest_side() {
        let mut items = vec![decision(0, None)];
        for (t, listed) in [(60_000, false), (120_000, true), (180_000, false)] {
            let mut d = decision(t, None);
            d.requests = 2;
            if !listed {
                d.candidates = json!([]);
            }
            items.push(d);
            let rows = model_refusals(&routes(&items), 0, t + 1, None).unwrap();
            let alerts = unavailable_details(&rows);
            assert_eq!(alerts.len(), 1);
            assert_eq!(alerts[0].0, listed.then_some("m"));
            assert_eq!(alerts[0].1["refused"], 1 + 2 * (t / 60_000));
            assert_eq!(alerts[0].1["models"][0]["reason"] == "not_listed", !listed);
        }
    }

    #[test]
    fn a_missing_reason_never_hides_a_known_one() {
        assert_eq!(main_reason("[]"), "not_listed");
        assert_eq!(main_reason(r#"[{"reason":null},{"reason":null}]"#), "other");
        assert_eq!(
            main_reason(r#"[{"reason":null},{"reason":null},{"reason":"offline"}]"#),
            "offline"
        );
    }

    #[tokio::test]
    async fn a_slow_route_query_is_stopped_and_reported_as_an_error() {
        let dir = crate::test_support::TestDirectory::new().unwrap();
        let store = MetricsStore::new(dir.path().join("m.db"), 30);
        let started = std::time::Instant::now();
        let endless = store
            .timed_read(Duration::from_millis(100), |c| {
                c.query_row(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n) SELECT max(i) FROM n",
                    [],
                    |r| r.get::<_, i64>(0),
                )
            })
            .await;
        assert!(endless.is_err());
        assert!(started.elapsed() < Duration::from_secs(30));
        store
            .insert_routes(vec![decision(60_000, Some("o")), decision(61_000, None)])
            .await
            .unwrap();
        assert_eq!(store.supply_window(120).await.unwrap().len(), 1);
        // The buyer's own limits need no closer look.
        let mut limit = decision(1_800_000, None);
        limit.reason = Some("rate_limited".into());
        store.insert_routes(vec![limit]).await.unwrap();
        assert!(store.supply_window(1900).await.unwrap().is_empty());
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
