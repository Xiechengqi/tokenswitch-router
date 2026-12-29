//! Unsuccessful LLM requests, including those outside the failure-rate denominator.
use rusqlite::Connection;
use serde::Serialize;

use super::llm_targets::label;
use super::market_routes::PAGE_TIMEOUT;
use super::store::{MetricsStore, parse_duration_to_secs, window_end};
use crate::error::AppError;

// service_reason is the view's allowlisted classification, never the original code.
const GROUPS: &str = concat!(
    include_str!("llm_share_names.sql"),
    "SELECT ",
    include_str!("llm_share_label.sql"),
    " AS share, COALESCE(NULLIF(actual_model,''),NULLIF(requested_model,''),'-') AS model,
       service_reason, COUNT(*) AS requests, service_ok IS 0, MAX(service_time) AS last_at,
       COUNT(*) OVER (), SUM(COUNT(*)) OVER ()
    FROM llm_analytics LEFT JOIN share_names USING(share_id)
    WHERE service_time>=?1 AND service_time<?2 AND service_reason NOT IN ('success','pending')
    GROUP BY 1,2,3
    ORDER BY requests DESC, last_at DESC, share, model, service_reason LIMIT 20"
);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmUnserved {
    range: String,
    total_groups: u64,
    total_requests: u64,
    items: Vec<UnservedGroup>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UnservedGroup {
    share: Option<String>,
    model: String,
    reason: String,
    requests: u64,
    counts_as_failure: bool,
    last_at: i64,
}

fn load(
    conn: &Connection,
    range: String,
    start: i64,
    end: i64,
    limit: usize,
) -> rusqlite::Result<LlmUnserved> {
    let mut page = LlmUnserved {
        range,
        total_groups: 0,
        total_requests: 0,
        items: vec![],
    };
    let mut stmt = conn.prepare(GROUPS)?;
    let mut rows = stmt.query([start, end])?;
    while let Some(row) = rows.next()? {
        page.total_groups = row.get(6)?;
        page.total_requests = row.get(7)?;
        if page.items.len() == limit {
            break;
        }
        let share: Option<String> = row.get(0)?;
        let model: String = row.get(1)?;
        page.items.push(UnservedGroup {
            share: share.as_deref().and_then(label).map(str::to_owned),
            model: label(&model).unwrap_or("-").to_owned(),
            reason: row.get(2)?,
            requests: row.get(3)?,
            counts_as_failure: row.get(4)?,
            last_at: row.get(5)?,
        });
    }
    Ok(page)
}

impl MetricsStore {
    pub async fn llm_unserved(
        &self,
        range: String,
        limit: usize,
        end: Option<i64>,
    ) -> Result<LlmUnserved, AppError> {
        let seconds = parse_duration_to_secs(&range)
            .ok_or_else(|| AppError::BadRequest("invalid metrics range".into()))?;
        let end = window_end(end)?;
        self.timed_read(PAGE_TIMEOUT, move |c| {
            c.pragma_update(None, "query_only", true)?;
            load(c, range, end - seconds, end, limit)
        })
        .await
        .map_err(|_| AppError::Internal("Could not read unsuccessful LLM requests".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn unserved_uses_completion_index_and_interrupts_a_slow_read() {
        let dir = crate::test_support::TestDirectory::new().unwrap();
        let store = MetricsStore::new(dir.path().join("metrics.db"), 30);
        let c = store.open().unwrap();
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {GROUPS}"))
            .unwrap()
            .query_map([400, 1000], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join(" ");
        assert!(
            plan.contains("SEARCH") && plan.contains("idx_llm_service_time"),
            "{plan}"
        );
        assert_eq!(PAGE_TIMEOUT, Duration::from_secs(10));
        // Block the read in a scalar aggregate without storing any rows.
        c.execute_batch("DROP VIEW llm_analytics;
            CREATE VIEW llm_analytics AS WITH RECURSIVE n(i) AS
            (SELECT 1 UNION ALL SELECT i+1 FROM n)
            SELECT max(i) AS service_time, 's' AS share_id, NULL AS subdomain,
                   NULL AS actual_model,NULL AS requested_model,'timeout' AS service_reason,0 AS service_ok FROM n;").unwrap();
        let result = store
            .timed_read(Duration::from_millis(100), |c| {
                load(c, "10m".into(), 400, 1000, 20)
            })
            .await;
        assert!(result.is_err());
    }
}
