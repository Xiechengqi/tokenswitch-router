//! Unsuccessful LLM requests, including those outside the failure-rate denominator.
use serde::Serialize;
use std::collections::HashMap;

use super::llm_targets::label;
use super::store::{MetricsStore, parse_duration_to_secs};
use crate::error::AppError;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmUnserved {
    pub(super) range: String,
    pub(super) total_groups: u64,
    pub(super) total_requests: u64,
    pub(super) items: Vec<UnservedGroup>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UnservedGroup {
    pub(super) share: Option<String>,
    pub(super) model: String,
    pub(super) reason: String,
    pub(super) requests: u64,
    pub(super) counts_as_failure: bool,
    pub(super) last_at: i64,
}

#[derive(Default)]
pub(super) struct Unserved(HashMap<(String, String, String), UnservedGroup>);

impl Unserved {
    pub fn record(&mut self, id: &str, model: &str, reason: &str, failure: bool, at: i64) {
        let row = self
            .0
            .entry((id.into(), model.into(), reason.into()))
            .or_default();
        row.requests += 1;
        row.counts_as_failure = failure;
        row.last_at = at; // completion index order
    }

    pub fn finish(self, names: &HashMap<String, (i64, String)>) -> LlmUnserved {
        let mut groups = HashMap::new();
        let mut total_requests = 0;
        for ((id, model, reason), row) in self.0 {
            total_requests += row.requests;
            let share = (!id.is_empty()).then(|| names.get(&id).map_or(id, |(_, n)| n.clone()));
            let key = (share, model, reason);
            let g = groups.entry(key).or_insert_with(UnservedGroup::default);
            g.last_at = g.last_at.max(row.last_at);
            g.requests += row.requests;
            g.counts_as_failure = row.counts_as_failure;
        }
        let total_groups = groups.len() as u64;
        let mut rows: Vec<_> = groups.into_iter().collect();
        type Row = ((Option<String>, String, String), UnservedGroup);
        let compare = |(ka, a): &Row, (kb, b): &Row| {
            b.requests
                .cmp(&a.requests)
                .then_with(|| b.last_at.cmp(&a.last_at))
                .then_with(|| ka.cmp(kb))
        };
        if rows.len() > 20 {
            rows.select_nth_unstable_by(20, compare);
            rows.truncate(20);
        }
        rows.sort_unstable_by(compare);
        // Redact only after grouping and ordering, as in the original endpoint.
        let items = rows
            .into_iter()
            .map(|((share, model, reason), row)| UnservedGroup {
                share: share.as_deref().and_then(label).map(str::to_owned),
                model: label(&model).unwrap_or("-").to_owned(),
                reason,
                ..row
            })
            .collect();
        LlmUnserved {
            range: String::new(),
            total_groups,
            total_requests,
            items,
        }
    }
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
        let mut page = self.llm_window(seconds, end, None).await?.unserved.clone();
        page.range = range;
        page.items.truncate(limit);
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{market_routes::PAGE_TIMEOUT, store::llm::COMPLETIONS};
    use std::time::Duration;

    #[tokio::test]
    async fn unserved_uses_completion_index_and_interrupts_a_slow_read() {
        let dir = crate::test_support::TestDirectory::new().unwrap();
        let store = MetricsStore::new(dir.path().join("metrics.db"), 30);
        let c = store.open().unwrap();
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {COMPLETIONS}"))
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
        c.execute_batch("INSERT INTO llm_request_metrics(timestamp,route_type,status) VALUES(500,'direct','error');
            DROP VIEW llm_analytics;
            CREATE VIEW llm_analytics AS WITH RECURSIVE n(i) AS
            (SELECT 1 UNION ALL SELECT i+1 FROM n)
            SELECT m.*, (SELECT max(i) FROM n) AS service_time, 'timeout' AS service_reason,
                   0 AS service_ok, 'unknown' AS coverage, NULL AS limitation, 0 AS substituted
            FROM llm_request_metrics m;").unwrap();
        let result = store
            .read_llm(600, 1000, 15, Duration::from_millis(100))
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("interrupted"));
    }
}
