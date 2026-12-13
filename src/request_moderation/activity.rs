//! Bounded dimensions only. These aggregates contain no request IDs or text.
use super::{AppError, AppStore, ModerationRequest, now_ms, rules::RuleDef, store::DAY_MS};
use crate::db::{Connection, TransactionBehavior, params};
use crate::market_wallet_policy::db_error;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

const HOUR: i64 = 3_600_000;
#[derive(Default)]
struct Counters {
    activity: HashMap<(i64, &'static str, &'static str, &'static str), i64>,
    trials: HashMap<(i64, i64, String), [i64; 3]>,
}

#[derive(Default)]
pub struct Activity {
    counters: Mutex<Counters>,
    flush_lock: tokio::sync::Mutex<()>,
}
impl Activity {
    pub fn add(&self, request: &ModerationRequest<'_>, metric: &'static str) {
        let key = (
            now_ms() / HOUR * HOUR,
            request.ingress.as_str(),
            match request.app {
                "claude" => "claude",
                "codex" => "codex",
                "gemini" => "gemini",
                _ => "other",
            },
            metric,
        );
        let mut counts = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        *counts.activity.entry(key).or_default() += 1;
    }
    pub fn latency(&self, request: &ModerationRequest<'_>, elapsed: Duration) {
        let bucket = match elapsed.as_micros() {
            0..=100 => "us100",
            101..=250 => "us250",
            251..=500 => "us500",
            501..=1000 => "us1000",
            1001..=2000 => "us2000",
            2001..=5000 => "us5000",
            5001..=10000 => "us10000",
            _ => "over10000",
        };
        self.add(request, bucket);
    }
    pub fn compare(&self, day: &str, rule: &RuleDef, live: bool, draft: bool) {
        let index = match (live, draft) {
            (false, true) => 0,
            (true, false) => 1,
            (true, true) => 2,
            (false, false) => return,
        };
        let mut counts = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        counts
            .trials
            .entry((rule.id, rule.revision, day.into()))
            .or_default()[index] += 1;
    }
    pub async fn flush(&self, store: &AppStore) {
        let _guard = self.flush_lock.lock().await;
        let conn = store.conn.lock().await;
        let pending = std::mem::take(&mut *self.counters.lock().unwrap_or_else(|e| e.into_inner()));
        if pending.activity.is_empty() && pending.trials.is_empty() {
            return;
        }
        if let Err(error) = pending.save(&conn) {
            tracing::warn!(%error,"flush moderation activity failed");
            let mut counts = self.counters.lock().unwrap_or_else(|e| e.into_inner());
            for (key, value) in pending.activity {
                *counts.activity.entry(key).or_default() += value;
            }
            for (key, values) in pending.trials {
                for (slot, delta) in counts.trials.entry(key).or_default().iter_mut().zip(values) {
                    *slot += delta;
                }
            }
        }
    }
}
impl Counters {
    fn save(&self, conn: &Connection) -> Result<(), AppError> {
        let error = |e| db_error("persist moderation metrics")(e);
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(error)?;
        for ((hour, ingress, app, metric), n) in &self.activity {
            tx.execute("INSERT INTO request_moderation_metrics(hour_ms,ingress,app_type,metric,amount) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(hour_ms,ingress,app_type,metric) DO UPDATE SET amount=amount+excluded.amount",
             params![*hour,*ingress,*app,*metric,*n]).map_err(error)?;
        }
        for ((id, revision, day), n) in &self.trials {
            tx.execute("INSERT INTO request_moderation_trial_stats(rule_id,revision,day,added,lost,same) VALUES(?1,?2,?3,?4,?5,?6)
            ON CONFLICT(rule_id,revision,day) DO UPDATE SET added=added+excluded.added,lost=lost+excluded.lost,same=same+excluded.same",
            params![*id,*revision,day,n[0],n[1],n[2]]).map_err(error)?;
        }
        tx.commit().map_err(error)
    }
}

pub fn trial_stats(conn: &Connection) -> Result<HashMap<i64, Value>, AppError> {
    let error = |e| db_error("get trial stats")(e);
    let mut stmt=conn.prepare("SELECT t.rule_id,SUM(t.added),SUM(t.lost),SUM(t.same)
        FROM request_moderation_trial_stats t JOIN request_moderation_rules r ON t.rule_id=r.id AND t.revision=r.revision
        WHERE t.day>=?1 GROUP BY t.rule_id").map_err(error)?;
    stmt.query_map(params![super::store::day_of(now_ms() - 29 * DAY_MS)], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            json!({
                "added":r.get::<_,i64>(1)?,"lost":r.get::<_,i64>(2)?,"same":r.get::<_,i64>(3)?
            }),
        ))
    })
    .map_err(error)?
    .collect::<Result<HashMap<_, _>, _>>()
    .map_err(error)
}

pub fn overview(conn: &Connection, days: i64) -> Result<Value, AppError> {
    let error = |e| db_error("read moderation activity")(e);
    let now = now_ms();
    let since = (now.div_euclid(DAY_MS) + 1 - days) * DAY_MS;
    let mut metrics = HashMap::<String, i64>::new();
    let mut trend = vec![[0i64; 3]; days as usize];
    let mut dimensions = HashMap::<String, HashMap<String, i64>>::new();
    let mut stmt=conn.prepare("SELECT hour_ms,ingress,app_type,metric,amount FROM request_moderation_metrics WHERE hour_ms>=?1").map_err(error)?;
    for row in stmt
        .query_map(params![since], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })
        .map_err(error)?
    {
        let (hour, ingress, app, key, n) = row.map_err(error)?;
        if matches!(key.as_str(), "full" | "partial")
            && let Some(day) = trend.get_mut(((hour - since) / DAY_MS) as usize)
        {
            day[0] += n;
        }
        *dimensions
            .entry(format!("{ingress}/{app}"))
            .or_default()
            .entry(key.clone())
            .or_default() += n;
        *metrics.entry(key).or_default() += n;
    }
    let mut categories = HashMap::<String, i64>::new();
    let mut sources = HashMap::<String, i64>::new();
    let mut revoked = 0;
    let mut stmt=conn.prepare("SELECT (created_ms-?1)/86400000,category,source,COUNT(*),SUM(counted=1 AND revoked_ms IS NULL),SUM(revoked_ms IS NOT NULL)
       FROM request_moderation_events WHERE created_ms>=?1 AND action='blocked' GROUP BY 1,2,3").map_err(error)?;
    for row in stmt
        .query_map(params![since], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })
        .map_err(error)?
    {
        let (i, category, source, n, counted, removed) = row.map_err(error)?;
        if let Some(day) = trend.get_mut(i as usize) {
            day[1] += n;
            day[2] += counted;
        }
        *categories.entry(category).or_default() += n;
        *sources.entry(source).or_default() += n;
        revoked += removed;
    }
    let pending:i64=conn.query_row("SELECT COUNT(*) FROM request_moderation_events WHERE count_status='pending' AND revoked_ms IS NULL AND created_ms>?1",
        params![now-30*DAY_MS],|r|r.get(0)).map_err(error)?;
    Ok(
        json!({"days":days,"since":since,"totals":metrics,"trend":trend,"dimensions":dimensions,"categories":categories,"sources":sources,
        "revoked":revoked,"pendingCounts":pending,"pendingAppeals":super::events::pending_appeals(conn)?}),
    )
}
