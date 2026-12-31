//! One completion-time window for site-wide failure attribution and failing Shares.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::llm_held::Recovery;
use super::store::{MetricsStore, llm::check_deadline};
use crate::error::AppError;

pub(super) const WINDOW: i64 = 600;
pub(super) const DAY: i64 = 86400;
pub(super) const TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const HAS_FAILURE: &str = "SELECT EXISTS(
    SELECT 1 FROM llm_analytics WHERE service_time>=?1 AND service_time<?2 AND service_ok=0
)";
pub(super) const GROUPS: &str = concat!(
    include_str!("llm_share_names.sql"),
    "SELECT ",
    include_str!("llm_share_label.sql"),
    " AS share, ",
    include_str!("llm_requested_model_label.sql"),
    " AS model,
           service_reason, COUNT(*), COUNT(*) FILTER (WHERE service_time>=?2-300),
           MIN(service_time), MAX(service_time)
    FROM llm_analytics LEFT JOIN share_names USING(share_id)
    WHERE service_time>=?1 AND service_time<?2 AND service_ok IS NOT NULL
    GROUP BY 1,2,3"
);
// Keep a recorded name across a rename. Only unnamed rows need the window lookup.
pub(super) const RECENT: &str = concat!(
    include_str!("llm_share_names.sql"),
    "SELECT service_time, COALESCE(NULLIF(subdomain,''),share_name,share_id) AS recorded, ",
    include_str!("llm_requested_model_label.sql"),
    ", service_ok FROM llm_analytics LEFT JOIN share_names USING(share_id)
     WHERE service_time>=?3 AND service_time<?2 AND share_id!=''
       AND recorded IN (SELECT value FROM json_each(?4))
       AND service_ok IS NOT NULL AND service_reason!='upstream_limit'
     ORDER BY service_time DESC"
);

#[derive(Clone, Debug, Default)]
pub(crate) struct Targets {
    pub worst: Vec<Value>,
    pub failing: BTreeMap<String, Value>,
    open: BTreeMap<String, Open>,
}

#[derive(Clone, Debug)]
struct Open {
    started: i64,
    models: BTreeMap<String, Recent>,
}

#[derive(Clone, Debug, Default)]
struct Recent {
    latest: Option<i64>,
    count: u8,
    successes: u8,
    healthy: bool,
}

impl Recent {
    fn done(&self) -> bool {
        self.healthy || self.count == 5 || self.count - self.successes >= 3
    }

    fn observe(&mut self, at: i64, ok: bool) {
        self.latest.get_or_insert(at);
        self.count += 1;
        self.successes += u8::from(ok);
        self.healthy = (self.count == 1 && ok) || (self.count == 5 && self.successes >= 3);
    }
}

impl Targets {
    pub(crate) fn recovery(&self, share: &str, started: i64, now: i64) -> Option<Recovery> {
        let open = self
            .open
            .get(share)
            .filter(|o| o.started == started && !o.models.is_empty())?;
        let mut state = Recovery::Verifying;
        for model in open.models.values() {
            if now - model.latest.unwrap_or(started) >= DAY {
                state = Recovery::Inactive;
            } else if !model.healthy {
                return Some(Recovery::Waiting);
            }
        }
        Some(state)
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

pub(super) fn open_shares<T>(
    c: &Connection,
    pattern: &str,
    mut build: impl FnMut(&str, i64) -> rusqlite::Result<T>,
) -> rusqlite::Result<BTreeMap<String, T>> {
    c.prepare(
        "SELECT entity_id, id, started_at FROM alert_incidents
               WHERE resolved_at IS NULL AND fingerprint GLOB ?1",
    )?
    .query_map([pattern], |r| {
        Ok((r.get(0)?, build(r.get_ref(1)?.as_str()?, r.get(2)?)?))
    })?
    .collect()
}

pub(super) fn sample(c: &Connection, end: i64, deadline: Instant) -> rusqlite::Result<Targets> {
    let start = end - WINDOW;
    check_deadline(deadline)?;
    let mut result = if c.query_row(HAS_FAILURE, [start, end], |r| r.get(0))? {
        load(c, end)?
    } else {
        Targets::default()
    };
    check_deadline(deadline)?;
    // The current incident details may list different models from the opening notice.
    let mut open = open_shares(c, "llm_target_failing:share:*", |id, started| {
        let facts: Option<String> = c.prepare_cached(
            "SELECT details_json FROM alert_transitions WHERE incident_id=?1 AND transition='firing'
             ORDER BY occurred_at, rowid LIMIT 1")?.query_row([id], |r| r.get(0)).optional()?;
        let trigger: Value = facts
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let models = trigger["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .take(5)
            .filter_map(|row| Some((label(row["model"].as_str()?)?.into(), Recent::default())))
            .collect();
        Ok(Open { started, models })
    })?;
    open.retain(|share, o| !o.models.is_empty() && !result.failing.contains_key(share));
    let Some(first) = open.values().map(|o| o.started).min() else {
        return Ok(result);
    };
    check_deadline(deadline)?;
    let mut stmt = c.prepare(RECENT)?;
    let shares = json!(open.keys().collect::<Vec<_>>()).to_string();
    let mut rows = stmt.query(params![start, end, (first + 1).max(end - DAY), shares])?;
    while let Some(row) = rows.next()? {
        let at = row.get(0)?;
        if let Some(o) = open.get_mut(row.get_ref(1)?.as_str()?)
            && at > o.started
            && let Some(model) = o.models.get_mut(row.get_ref(2)?.as_str()?)
            && !model.done()
        {
            model.observe(at, row.get(3)?);
        }
        if open
            .values()
            .all(|o| at <= o.started || o.models.values().all(Recent::done))
        {
            break;
        }
    }
    result.open = open;
    Ok(result)
}

impl MetricsStore {
    pub(super) async fn read_llm_alert<T: Send + 'static>(
        &self,
        end: i64,
        load: fn(&Connection, i64, Instant) -> rusqlite::Result<T>,
    ) -> Result<T, AppError> {
        let deadline = Instant::now() + TIMEOUT;
        self.timed_read(TIMEOUT, move |c| {
            c.busy_timeout(Duration::from_millis(200))?;
            c.pragma_update(None, "query_only", true)?;
            let read = c.transaction()?;
            let result = load(&read, end, deadline)?;
            // An interrupt can land between statements.
            check_deadline(deadline)?;
            Ok(result)
        })
        .await
    }

    pub(super) async fn llm_targets(&self, end: i64) -> Result<Targets, AppError> {
        self.read_llm_alert(end, sample).await
    }
}
