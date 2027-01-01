//! Long text completions. Baselines affect firing only, never recovery or the chart.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::llm_targets::{TIMEOUT, WINDOW, label};
use super::store::{MetricsStore, llm::check_deadline};
use crate::error::AppError;

pub(crate) const KIND: &str = "llm_replies_held";
const DAY: i64 = 86400;

// Names and firing use [start,end). Only open incidents can extend the
// descending cursor past start, until each has at least ten completions
// spanning five minutes or the cursor reaches its opening time.
pub(super) const REPLIES: &str = concat!(
    include_str!("llm_share_names.sql"),
    "SELECT service_time, ",
    include_str!("llm_share_label.sql"),
    ", ",
    include_str!("llm_model_label.sql"),
    ", ",
    include_str!("llm_long_reply.sql"),
    " AS held, NULLIF(subdomain,'') FROM llm_analytics LEFT JOIN share_names USING(share_id)
     WHERE service_time>=?3 AND service_time<?2 AND share_id!=''
       AND held IS NOT NULL AND service_ok=1 ORDER BY service_time DESC"
);
pub(super) const BASELINE: &str = concat!(
    "SELECT COUNT(*)=3 FROM (SELECT 1 FROM llm_analytics
     WHERE service_time>=?1 AND service_time<?2 AND ",
    include_str!("llm_model_label.sql"),
    "=?3 AND ",
    include_str!("llm_long_reply.sql"),
    "=0 AND service_ok=1 ORDER BY service_time DESC LIMIT 3)"
);

#[derive(Clone, Debug, Default)]
pub(crate) struct Held {
    pub firing: BTreeMap<String, Value>,
    open: BTreeMap<String, Open>,
}

#[derive(Clone, Debug, Default)]
struct Open {
    started: i64,
    latest: Option<i64>,
    long: usize,
    held: usize,
    enough: bool,
}

impl Open {
    fn streaming(&self) -> bool {
        self.enough && self.held * 5 <= self.long
    }
}

pub(crate) enum Recovery {
    Waiting,
    Verifying,
    Inactive,
}

impl Held {
    pub(crate) fn recovery(&self, share: &str, started: i64, now: i64) -> Option<Recovery> {
        let open = self.open.get(share).filter(|o| o.started == started)?;
        let last = open.latest.unwrap_or(started);
        Some(if now - last >= DAY {
            Recovery::Inactive
        } else if open.streaming() {
            Recovery::Verifying
        } else {
            Recovery::Waiting
        })
    }
}

#[derive(Default)]
struct Counts {
    long: usize,
    held: Vec<(String, i64)>,
}

impl Counts {
    // Times are already newest first, including after baseline filtering.
    fn qualifies(&self) -> bool {
        self.long >= 5
            && self.held.len() * 5 >= self.long * 4
            && self.held[0].1 / 60 != self.held.last().unwrap().1 / 60
    }
}

pub(super) fn load(c: &Connection, end: i64, deadline: Instant) -> rusqlite::Result<Held> {
    let start = end - WINDOW;
    let open = c
        .prepare(
            "SELECT entity_id, started_at FROM alert_incidents WHERE resolved_at IS NULL
             AND fingerprint GLOB 'llm_replies_held:share:*'",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                Open {
                    started: r.get(1)?,
                    ..Default::default()
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut result = Held {
        open,
        firing: BTreeMap::new(),
    };

    check_deadline(deadline)?;
    let since = result
        .open
        .values()
        .fold(start, |t, o| t.min(o.started + 1));
    let mut groups = BTreeMap::<String, Counts>::new();
    let mut stmt = c.prepare(REPLIES)?;
    let mut rows = stmt.query([start, end, since])?;
    while let Some(row) = rows.next()? {
        let at = row.get(0)?;
        if at < start && result.open.values().all(|o| o.enough || at <= o.started) {
            break;
        }
        let share = row.get_ref(1)?.as_str()?;
        let held = row.get(3)?;
        // A rename must not move the old incident's last completion to the
        // new name. Unnamed rows still use the same lookup as firing.
        let recorded = row.get_ref(4)?.as_str_or_null()?.unwrap_or(share);
        if let Some(open) = result.open.get_mut(recorded)
            && at > open.started
            && !open.enough
        {
            let latest = *open.latest.get_or_insert(at);
            open.long += 1;
            open.held += usize::from(held);
            open.enough = open.long >= 10 && latest - at >= 300;
        }
        if at < start || label(share).is_none() {
            continue;
        }
        let counts = groups.entry(share.into()).or_default();
        counts.long += 1;
        if held && let Some(model) = label(row.get_ref(2)?.as_str()?).filter(|s| *s != "-") {
            counts.held.push((model.into(), at));
        }
    }
    drop(rows);
    let mut baseline = BTreeMap::new();
    for (share, mut counts) in groups {
        // An earlier burst can dominate the window even after streaming resumes.
        if !counts.qualifies() || result.open.get(&share).is_some_and(Open::streaming) {
            continue;
        }
        for (model, _) in &counts.held {
            if !baseline.contains_key(model) {
                check_deadline(deadline)?;
                let normal: bool = c
                    .prepare_cached(BASELINE)?
                    .query_row(params![start - 7 * DAY, start, model], |r| r.get(0))?;
                baseline.insert(model.clone(), normal);
            }
        }
        counts.held.retain(|(model, _)| baseline[model]);
        if !counts.qualifies() {
            continue;
        }
        let mut totals = BTreeMap::new();
        for (model, _) in &counts.held {
            *totals.entry(model).or_insert(0usize) += 1;
        }
        let mut models: Vec<_> = totals.into_iter().collect();
        models.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let models: Vec<_> = models.into_iter().take(3).map(|(m, _)| m).collect();
        result.firing.insert(
            share.clone(),
            json!({"share":share,"long":counts.long,
            "held":counts.held.len(),"models":models,"firstHeldAt":counts.held.last().unwrap().1,
            "windowSeconds":WINDOW}),
        );
    }
    let others = result.firing.len().saturating_sub(1);
    for facts in result.firing.values_mut() {
        facts["otherShares"] = others.into();
    }
    check_deadline(deadline)?;
    Ok(result)
}

impl MetricsStore {
    pub(super) async fn llm_held(&self, end: i64) -> Result<Held, AppError> {
        let deadline = Instant::now() + TIMEOUT;
        self.timed_read(TIMEOUT, move |c| {
            c.busy_timeout(Duration::from_millis(200))?;
            c.pragma_update(None, "query_only", true)?;
            let read = c.transaction()?;
            load(&read, end, deadline)
        })
        .await
    }
}
