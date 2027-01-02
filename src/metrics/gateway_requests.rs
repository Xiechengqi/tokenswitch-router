//! One row per ended gateway request. All name resolution, classification
//! and database work happens here, off the proxy path.
mod page;
mod prune;
#[cfg(test)]
mod tests;
pub(crate) use page::RequestQuery;

use super::MetricsRegistry;
use crate::agent_detect::AgentKey;
use crate::error::AppError;
use crate::model_route_traffic::{ModelRouteTrafficEvent, Pending};
use crate::store::AppStore;
use rusqlite::{Connection, params};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, timeout};

// The stored sequence includes the process UUID so replay after a lost commit
// acknowledgement is harmless. The API replaces it with the history cursor id.
pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS gateway_requests (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        user_id TEXT NOT NULL, started_ms INTEGER NOT NULL, ended_ms INTEGER NOT NULL,
        tool TEXT NOT NULL, trouble INTEGER NOT NULL, outcome INTEGER NOT NULL,
        switched INTEGER NOT NULL, event TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_gateway_user ON gateway_requests
        (user_id, started_ms, seq, tool, trouble, outcome, switched);
    CREATE INDEX IF NOT EXISTS idx_gateway_ended ON gateway_requests(ended_ms);
    CREATE UNIQUE INDEX IF NOT EXISTS idx_gateway_sequence ON gateway_requests(json_extract(event, '$.sequence'));
";

fn known_tool(key: &str) -> Option<&'static str> {
    AgentKey::ALL
        .into_iter()
        .map(AgentKey::as_str)
        .find(|&s| s == key)
}

#[derive(serde::Serialize)]
struct Facts {
    tool: &'static str,
    trouble: bool,
    outcome: u8,
    switched: bool,
}

// Shared examples with requestHadFailure, protocolTrafficSummary, requestTool
// and wasForwarded live in tests/fixtures/gateway-requests.json.
fn classify(event: &Value) -> Facts {
    let tool = event["agentKey"]
        .as_str()
        .filter(|_| event["conflict"] != true)
        .and_then(known_tool)
        .unwrap_or("unknown");
    let ended = matches!(event["phase"].as_str(), Some("complete" | "interrupted"));
    let left = event["answerEnd"] == "client_left";
    let success = event["phase"] == "complete"
        && event["answerEnd"].is_null()
        && matches!(event["statusCode"].as_u64(), Some(200..=299));
    let outcome = if !ended || left {
        0
    } else if success {
        1
    } else {
        2
    };
    let attempts = event["attempts"].as_array().map_or(&[][..], Vec::as_slice);
    let switched = attempts
        .iter()
        .filter(|a| matches!(a["outcome"].as_str(), Some("response" | "waiting")))
        .nth(1)
        .is_some();
    // An answer failure already makes the whole request troublesome. Earlier
    // failed forwards still count when the tool left or a later Share succeeded.
    let trouble = outcome == 2
        || (!event["answerEnd"].is_null() && !left)
        || attempts.iter().any(|a| {
            a["outcome"] == "response"
                && !matches!(
                    a["reason"].as_str(),
                    Some("quota" | "tools" | "rejected" | "no_model" | "history" | "own_limit")
                )
                && !matches!(
                    a["statusCode"].as_u64(),
                    None | Some(0 | 200..=299 | 400 | 413 | 422)
                )
        });
    Facts {
        tool,
        trouble,
        outcome,
        switched,
    }
}

fn visible_shares(event: &ModelRouteTrafficEvent) -> impl Iterator<Item = &str> {
    let allowed = |id: &&str| {
        !event
            .attempts
            .iter()
            .any(|a| a.target_share_id == *id && matches!(a.outcome, "unauthorized" | "missing"))
    };
    event
        .attempts
        .iter()
        .map(|a| a.target_share_id.as_str())
        .chain(event.target_share_id.as_deref())
        .filter(allowed)
}

type Names = HashMap<String, String>;

const NAME_TTL: Duration = Duration::from_secs(5 * 60);
const NAME_CAP: usize = 4_096;

#[derive(Debug, Default)]
pub(super) struct NameCache {
    entries: HashMap<String, (String, Instant)>,
}

impl NameCache {
    async fn names(
        &mut self,
        items: &[Pending],
        read: impl AsyncFnOnce(&HashSet<&str>) -> Result<Names, AppError>,
    ) -> Names {
        let now = Instant::now();
        let mut labels = Names::new();
        let mut ids: HashSet<_> = items
            .iter()
            .flat_map(|item| visible_shares(&item.event))
            .collect();
        // Keep expired labels for this batch if the read fails. Hits never
        // extend the deadline, even for a Share used in every batch.
        ids.retain(|&id| {
            let Some((name, expires)) = self.entries.get(id) else {
                return true;
            };
            labels.insert(id.to_owned(), name.clone());
            *expires <= now
        });
        if ids.is_empty() {
            return labels;
        }
        let Ok(Ok(mut found)) = timeout(Duration::from_millis(75), read(&ids)).await else {
            return labels;
        };
        if self.entries.len() + ids.len() > NAME_CAP {
            self.entries.retain(|_, (_, expires)| *expires > now);
            if self.entries.len() + ids.len() > NAME_CAP {
                self.entries.clear();
            }
        }
        for id in ids {
            // A successful lookup with no row is also a cacheable result.
            let name = found.remove(id).unwrap_or_default();
            if self.entries.len() < NAME_CAP {
                self.entries
                    .insert(id.to_owned(), (name.clone(), now + NAME_TTL));
            }
            labels.insert(id.to_owned(), name);
        }
        labels
    }
}

async fn read_names(store: &AppStore, ids: &HashSet<&str>) -> Result<Names, AppError> {
    let ids = serde_json::json!(ids).to_string();
    store
        .read(move |c| {
            let mut stmt = c.prepare(
                "SELECT share_id, COALESCE(NULLIF(subdomain,''),share_name,'')
                 FROM shares WHERE share_id IN (SELECT value FROM json_each(?1))",
            )?;
            let rows = stmt.query_map(crate::db::params![ids], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<crate::db::Result<Names>>()?)
        })
        .await
}

fn missing_gateway_table(error: &rusqlite::Error) -> bool {
    let (code, message) = match error {
        rusqlite::Error::SqliteFailure(code, Some(message))
        | rusqlite::Error::SqlInputError {
            error: code,
            msg: message,
            ..
        } => (code, message),
        _ => return false,
    };
    code.extended_code == rusqlite::ffi::SQLITE_ERROR
        && message == "no such table: gateway_requests"
}

fn insert(
    c: &mut Connection,
    items: &[Pending],
    instance: &str,
    names: &Names,
) -> rusqlite::Result<()> {
    // Finish all JSON work before acquiring the database write lock.
    let rows = items
        .iter()
        .map(|item| {
            let e = &item.event;
            let mut value = serde_json::to_value(e)
                .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
            value["sequence"] = format!("{instance}:{}", e.sequence).into();
            let labels: HashMap<_, _> = visible_shares(e)
                .filter_map(|id| {
                    names
                        .get(id)
                        .filter(|name| !name.is_empty())
                        .map(|name| (id, name))
                })
                .collect();
            if !labels.is_empty() {
                value["shareNames"] = serde_json::json!(labels);
            }
            let start = e.started_at.timestamp_millis();
            Ok((
                &item.user,
                start,
                start + e.duration_ms.unwrap_or_default() as i64,
                classify(&value),
                value.to_string(),
            ))
        })
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut write = |rebuild: bool| {
        let tx = c.transaction()?;
        if rebuild {
            tx.execute_batch(SCHEMA)?;
        }
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO gateway_requests(user_id,started_ms,ended_ms,tool,trouble,outcome,switched,event)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT DO NOTHING"
            )?;
            for (user, start, end, f, event) in &rows {
                stmt.execute(params![
                    user, start, end, f.tool, f.trouble, f.outcome, f.switched, event
                ])?;
            }
        }
        tx.commit()
    };
    // open() bootstraps only once. For a replaced file, retry the same rows
    // in a new transaction after the failed transaction has rolled back.
    match write(false) {
        Err(error) if missing_gateway_table(&error) => write(true),
        result => result,
    }
}

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);

fn retry_delay(previous: Duration, failed: bool) -> Duration {
    if failed {
        (previous * 2).clamp(SECOND, MINUTE)
    } else {
        Duration::ZERO
    }
}

impl MetricsRegistry {
    async fn write_gateway_batch(&self, store: &AppStore) -> Result<bool, AppError> {
        let mut writer = self.gateway_writer.clone().lock_owned().await;
        let Some(batch) = store.model_route_traffic.take_history() else {
            return Ok(false);
        };
        let labels = writer
            .names(&batch.items, async |ids| read_names(store, ids).await)
            .await;
        // Drop the batch before releasing the writer, including when open()
        // fails. A clear must see any rows that were returned for retry.
        let pending = (batch, writer);
        self.store
            .routes(move |c| {
                let job = pending;
                c.busy_timeout(Duration::from_millis(250))?;
                insert(c, &job.0.items, job.0.instance(), &labels)?;
                job.0.committed();
                Ok(true)
            })
            .await
    }

    pub(crate) async fn run_gateway_writer(
        self: Arc<Self>,
        store: AppStore,
        stop: tokio::sync::watch::Receiver<bool>,
    ) {
        let mut minute = tokio::time::interval(MINUTE);
        minute.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut dropped = 0;
        let mut retry = Duration::ZERO;
        let mut next = Instant::now() + SECOND;
        let stop = crate::wait_for_shutdown(stop);
        tokio::pin!(stop);
        loop {
            tokio::select! {
                biased;
                _ = &mut stop => break,
                _ = tokio::time::sleep_until(next), if self.enabled => {
                    let result = self.write_gateway_batch(&store).await;
                    retry = retry_delay(retry, result.is_err());
                    if let Err(error) = result {
                        tracing::warn!(%error, "gateway requests will be retried");
                    }
                    next = Instant::now() + retry.max(SECOND);
                }
                _ = minute.tick(), if self.enabled => {
                    let total = store.model_route_traffic.history_drops();
                    if total > dropped {
                        tracing::warn!(dropped = total - dropped, "gateway request queue full");
                        dropped = total;
                    }
                    if let Err(error) = self.store.prune_gateway_requests(chrono::Utc::now().timestamp_millis()).await {
                        tracing::warn!(%error, "gateway request cleanup deferred");
                    }
                }
            }
        }
    }

    pub(crate) async fn flush_gateway_requests(&self, store: &AppStore) -> Result<(), AppError> {
        while self.enabled && self.write_gateway_batch(store).await? {
            tokio::task::yield_now().await;
        }
        Ok(())
    }
}
