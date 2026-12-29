//! One completion-time window for site-wide failure attribution and failing Shares.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};

use super::store::MetricsStore;
use crate::error::AppError;

const WINDOW: i64 = 600;
pub(super) const TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const HAS_FAILURE: &str = "SELECT EXISTS(
    SELECT 1 FROM llm_analytics WHERE service_time>=?1 AND service_time<?2 AND service_ok=0
)";
pub(super) const GROUPS: &str = concat!(
    include_str!("llm_share_names.sql"),
    "SELECT ",
    include_str!("llm_share_label.sql"),
    " AS share, COALESCE(NULLIF(actual_model,''),NULLIF(requested_model,''),'-') AS model,
           service_reason, COUNT(*), COUNT(*) FILTER (WHERE service_time>=?2-300),
           MIN(service_time), MAX(service_time)
    FROM llm_analytics LEFT JOIN share_names USING(share_id)
    WHERE service_time>=?1 AND service_time<?2 AND service_ok IS NOT NULL
    GROUP BY 1,2,3"
);

#[derive(Clone, Debug, Default)]
pub(crate) struct Targets {
    pub worst: Vec<Value>,
    pub failing: BTreeMap<String, Value>,
    last_success: BTreeMap<String, BTreeMap<String, i64>>,
}

impl Targets {
    pub(crate) fn succeeded_after(&self, trigger: &Value, started_at: i64) -> bool {
        trigger["targets"].as_array().is_some_and(|rows| {
            !rows.is_empty()
                && rows.iter().all(|row| {
                    row["share"]
                        .as_str()
                        .and_then(|share| self.last_success.get(share))
                        .and_then(|models| models.get(row["model"].as_str()?))
                        .is_some_and(|&last| last > started_at)
                })
        })
    }
}

#[derive(Default)]
struct Counts {
    failed: u64,
    eligible: u64,
    reason: String,
    most: u64,
}

impl Counts {
    fn add(&mut self, reason: &str, count: u64) {
        self.eligible += count;
        if reason != "success" {
            self.failed += count;
            if count > self.most {
                self.most = count;
                self.reason = reason.to_owned();
            }
        }
    }

    fn details(&self, share: Option<&str>, model: &str) -> Value {
        json!({"share":share, "model":model, "failed":self.failed,
            "eligible":self.eligible, "reason":self.reason})
    }
}

#[derive(Default)]
struct Group {
    recent: Counts,
    target: Counts,
    first_failure: Option<i64>,
    last_failure: Option<i64>,
    last_success: Option<i64>,
}

impl Group {
    fn failing(&self, end: i64) -> bool {
        let (Some(first), Some(last)) = (self.first_failure, self.last_failure) else {
            return false;
        };
        self.target.failed >= 5
            && self.target.failed * 5 >= self.target.eligible * 4
            && first >= end - WINDOW
            && last < end
            && first / 60 != last / 60
            && self.last_success.is_none_or(|t| t <= last)
    }
}

// Only public identifiers belong in incident details, even if a caller supplied
// free text or a credential in place of a model id.
pub(crate) fn label(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.len() <= 250
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._/:+[]".contains(&b))
        && !["sk-", "ccsk_", "ccrt_", "tm_live_", "AIzaSy"]
            .iter()
            .any(|p| value.starts_with(p)))
    .then_some(value)
}

pub(super) fn load(conn: &Connection, end: i64) -> rusqlite::Result<Targets> {
    let bounds = [end - WINDOW, end];
    let mut groups = BTreeMap::<(Option<String>, String), Group>::new();
    let mut stmt = conn.prepare(GROUPS)?;
    let mut rows = stmt.query(bounds)?;
    while let Some(row) = rows.next()? {
        let group = groups.entry((row.get(0)?, row.get(1)?)).or_default();
        let reason: String = row.get(2)?;
        group.recent.add(&reason, row.get(4)?);
        if reason == "upstream_limit" {
            continue;
        }
        group.target.add(&reason, row.get(3)?);
        let last: i64 = row.get(6)?;
        if reason == "success" {
            group.last_success = Some(last);
        } else {
            let first = row.get(5)?;
            group.first_failure = Some(group.first_failure.map_or(first, |t| t.min(first)));
            group.last_failure = group.last_failure.max(Some(last));
        }
    }

    let mut result = Targets::default();
    let mut failing = BTreeMap::<String, Vec<(String, Group)>>::new();
    for ((share, model), group) in groups {
        let share = share.as_deref().and_then(label);
        let model = label(&model).unwrap_or("-");
        if group.recent.failed > 0 {
            result.worst.push(group.recent.details(share, model));
        }
        let Some(share) = share.filter(|_| model != "-") else {
            continue;
        };
        if let Some(last) = group.last_success {
            result
                .last_success
                .entry(share.into())
                .or_default()
                .insert(model.into(), last);
        }
        if group.failing(end) {
            failing
                .entry(share.into())
                .or_default()
                .push((model.into(), group));
        }
    }
    result
        .worst
        .sort_by_key(|row| std::cmp::Reverse(row["failed"].as_u64()));
    result.worst.truncate(3);
    for (share, mut models) in failing {
        models.sort_by_key(|(_, g)| std::cmp::Reverse(g.target.failed));
        let failed: u64 = models.iter().map(|(_, g)| g.target.failed).sum();
        let first = models.iter().filter_map(|(_, g)| g.first_failure).min();
        let targets: Vec<_> = models
            .iter()
            .take(5)
            .map(|(model, g)| g.target.details(Some(&share), model))
            .collect();
        result.failing.insert(
            share,
            json!({
                "windowSeconds":WINDOW, "targetCount":models.len(), "targets":targets,
                "failed":failed, "firstFailureAt":first,
            }),
        );
    }
    Ok(result)
}

impl MetricsStore {
    pub(super) async fn llm_targets(&self, end: i64) -> Result<Targets, AppError> {
        let start = Instant::now();
        let targets = self
            .timed_read(TIMEOUT, move |conn| {
                conn.busy_timeout(Duration::from_millis(200))?;
                conn.pragma_update(None, "query_only", true)?;
                let read = conn.transaction()?;
                // A window with only successes can still settle an open Share alert.
                if !read.query_row(HAS_FAILURE, [end - WINDOW, end], |r| r.get::<_, bool>(0))?
                    && !read.query_row(
                        "SELECT EXISTS(SELECT 1 FROM alert_incidents WHERE resolved_at IS NULL
                         AND fingerprint GLOB 'llm_target_failing:share:*')",
                        [],
                        |r| r.get::<_, bool>(0),
                    )?
                {
                    return Ok(Targets::default());
                }
                load(&read, end)
            })
            .await?;
        // An interrupt can land between the precheck and the grouping query.
        if start.elapsed() >= TIMEOUT {
            return Err(AppError::Internal("LLM target window timed out".into()));
        }
        Ok(targets)
    }
}
