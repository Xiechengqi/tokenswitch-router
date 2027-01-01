//! One read transaction. Process each request once, even when both edges fall
//! inside the window. The second index range supplies only missing starts.
use super::*;
use crate::metrics::{
    llm_unserved::{LlmUnserved, Unserved},
    market_routes::PAGE_TIMEOUT,
    models::{
        LlmMetricsSnapshot, LlmReliabilityResponse, LlmSubstitutionItem, ServiceWindow,
        UsageCoverage,
    },
};
use std::collections::{HashSet, hash_map::Entry};
use std::time::Instant;

pub(super) mod cache;
mod group;
use group::{Group, ranking};

pub(in crate::metrics) const COMPLETIONS: &str = concat!(
    "
    SELECT timestamp, actual_model, requested_model, share_id, subdomain, gateway_id,
           service_time, service_reason, service_ok, coverage, limitation,
           CASE WHEN failure_code='server_restarted' OR stream_status='server_restarted'
                  OR (http_status=0 AND (usage_state='interrupted' OR stream_status='interrupted'
                      OR terminal_outcome='interrupted' OR error_kind='interrupted'))
                THEN NULL WHEN latency_ms>0 THEN latency_ms END,
           CASE WHEN stream_started AND stream_completed AND ttft_ms>0 THEN ttft_ms END,
           total_tokens, input_tokens, output_tokens,
           CASE WHEN cache_usage_observed=1 THEN cache_read_tokens END, substituted,
           CASE WHEN attempt_group IS NOT NULL AND attempt_number>1 THEN
              NOT EXISTS (SELECT 1 FROM llm_request_metrics b WHERE b.attempt_group=a.attempt_group
                         AND b.attempt_number>a.attempt_number) ELSE 0 END, ",
    include_str!("../llm_long_reply.sql"),
    "
    FROM llm_analytics a
    WHERE service_time>=?1 AND service_time<?2 ORDER BY service_time"
);

const STARTS_ONLY: &str = "
    SELECT timestamp, actual_model, requested_model, share_id, subdomain, gateway_id
    FROM llm_analytics WHERE timestamp>=?1 AND timestamp<?2
        AND (service_time<?1 OR service_time>=?2)";

struct Observation<'a> {
    at: i64,
    reason: &'a str,
    ok: Option<bool>,
    coverage: &'a str,
    limit: Option<&'a str>,
    latency: Option<u64>,
    ttft: Option<u64>,
    tokens: Option<u64>,
    input: Option<u64>,
    output: Option<u64>,
    tps: Option<f64>,
}

impl<'a> Observation<'a> {
    fn read(r: &'a rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let reason = r.get_ref(7)?.as_str()?;
        let ok: Option<bool> = r.get(8)?;
        let coverage = r.get_ref(9)?.as_str()?;
        let latency = if reason == "pending" {
            None
        } else {
            r.get(11)?
        };
        let ttft = if ok == Some(true) { r.get(12)? } else { None };
        let (tokens, input, output) = if coverage == "confirmed" {
            (r.get(13)?, r.get(14)?, r.get(15)?)
        } else {
            (None, None, None)
        };
        let tps = match (latency, ttft, output) {
            (Some(ms), Some(first), Some(n)) if ms > first && n > 0 => {
                Some(n as f64 * 1000.0 / ms as f64)
            }
            _ => None,
        };
        Ok(Self {
            at: r.get(6)?,
            reason,
            ok,
            coverage,
            limit: r.get_ref(10)?.as_str_or_null()?,
            latency,
            ttft,
            tokens,
            input,
            output,
            tps,
        })
    }
}

#[derive(Debug)]
pub(in crate::metrics) struct Window {
    pub snapshot: LlmMetricsSnapshot,
    pub series: Vec<LlmMetricsPoint>,
    pub unserved: LlmUnserved,
    pub reliability: LlmReliabilityResponse,
    models: Vec<LlmTopItem>,
    shares: Vec<LlmTopItem>,
    gateways: Vec<LlmTopItem>,
}

impl Window {
    pub fn top(&self, by: &str, limit: usize) -> Vec<LlmTopItem> {
        let items = match by {
            "share" | "shares" | "share-performance" => &self.shares,
            "gateway" | "gateways" => &self.gateways,
            _ => &self.models,
        };
        group::top(items, by, limit)
    }
}

fn ratio(n: u64, total: u64) -> Option<f64> {
    (total > 0).then(|| n as f64 / total as f64)
}

#[derive(Default)]
struct Outcomes {
    total: u64,
    substituted: u64,
    succeeded: u64,
    pairs: HashMap<(String, String), (u64, u64)>,
    retried: u64,
    resolved: u64,
    recovered: u64,
}

impl Outcomes {
    fn finish(self) -> LlmReliabilityResponse {
        let mut items: Vec<_> = self
            .pairs
            .into_iter()
            .map(
                |((requested_model, actual_model), (requests, errors))| LlmSubstitutionItem {
                    requested_model,
                    actual_model,
                    requests,
                    errors,
                    error_rate: errors as f64 / requests as f64,
                },
            )
            .collect();
        items.sort_unstable_by(|a, b| {
            b.requests
                .cmp(&a.requests)
                .then_with(|| a.requested_model.cmp(&b.requested_model))
                .then_with(|| a.actual_model.cmp(&b.actual_model))
        });
        LlmReliabilityResponse {
            range: String::new(),
            total_requests: self.total,
            substituted_requests: self.substituted,
            substitution_rate: ratio(self.substituted, self.total).unwrap_or_default(),
            substitution_success_rate: ratio(self.succeeded, self.substituted),
            items,
        }
    }
}

fn group<'a>(groups: &'a mut HashMap<String, Group>, key: &str) -> &'a mut Group {
    if !groups.contains_key(key) {
        groups.insert(key.to_owned(), Group::default());
    }
    groups.get_mut(key).unwrap()
}

pub(in crate::metrics) fn check_deadline(deadline: Instant) -> rusqlite::Result<()> {
    if Instant::now() >= deadline {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
            None,
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub(super) struct Filter {
    pub share: Option<String>,
    pub model: Option<String>,
}

#[cfg(test)]
pub(in crate::metrics) fn scan(
    conn: &Connection,
    start: i64,
    end: i64,
    step: i64,
    deadline: Instant,
) -> rusqlite::Result<Window> {
    scan_filtered(conn, start, end, step, deadline, &Filter::default())
}

fn scan_filtered(
    conn: &Connection,
    start: i64,
    end: i64,
    step: i64,
    deadline: Instant,
    filter: &Filter,
) -> rusqlite::Result<Window> {
    let read = conn.unchecked_transaction()?;
    let first = start.div_euclid(step) * step;
    let mut buckets: Vec<_> = (first..end)
        .step_by(step as usize)
        .map(|_| Group::default())
        .collect();
    let bucket = |at| ((at - first) / step) as usize;
    let mut all = Group::default();
    let mut models = HashMap::new();
    let mut shares = HashMap::new();
    let mut gateways = HashMap::new();
    let mut active_models = HashSet::new();
    let mut active_shares = HashSet::new();
    let mut names = HashMap::<String, (i64, String)>::new();
    let mut unserved = Unserved::default();
    let mut outcomes = Outcomes::default();
    let (mut cached, mut cache_input) = (0, 0);
    let (mut long_replies, mut held_replies) = (0, 0);

    for (sql, completed) in [(COMPLETIONS, true), (STARTS_ONLY, false)] {
        check_deadline(deadline)?;
        let mut stmt = read.prepare(sql)?;
        let mut rows = stmt.query([start, end])?;
        while let Some(r) = rows.next()? {
            let started: i64 = r.get(0)?;
            let actual = r.get_ref(1)?.as_str_or_null()?.filter(|s| !s.is_empty());
            let requested = r.get_ref(2)?.as_str_or_null()?.filter(|s| !s.is_empty());
            let model = actual.or(requested).unwrap_or("-");
            let id = r.get_ref(3)?.as_str_or_null()?.unwrap_or_default();
            let name = r.get_ref(4)?.as_str_or_null()?.filter(|s| !s.is_empty());
            if filter.model.as_deref().is_some_and(|m| m != model)
                || filter
                    .share
                    .as_deref()
                    .is_some_and(|s| s != id && Some(s) != name)
            {
                continue;
            }
            let gateway = r.get_ref(5)?.as_str_or_null()?;
            let share = if completed {
                id
            } else {
                names
                    .get(id)
                    .map_or_else(|| name.unwrap_or(id), |(_, name)| name.as_str())
            };
            let m = group(&mut models, model);
            let mut s = (!id.is_empty()).then(|| group(&mut shares, share));
            let mut g = gateway.map(|key| group(&mut gateways, key));
            if (start..end).contains(&started) {
                all.start(started);
                buckets[bucket(started)].start(started);
                m.start(started);
                if let Some(s) = &mut s {
                    s.start(started);
                }
                if let Some(g) = &mut g {
                    g.start(started);
                }
                if let Some(a) = actual.filter(|a| !active_models.contains(*a)) {
                    active_models.insert(a.to_owned());
                }
                if !id.is_empty() && !active_shares.contains(id) {
                    active_shares.insert(id.to_owned());
                }
            }
            if !completed {
                continue;
            }
            let row = Observation::read(r)?;
            // Raw TTFT and output count, independent of streaming/usage coverage.
            if row.ok == Some(true)
                && let Some(held) = r.get::<_, Option<bool>>(19)?
            {
                long_replies += 1;
                held_replies += u64::from(held);
            }
            all.observe(&row);
            buckets[bucket(row.at)].observe(&row);
            m.observe(&row);
            if let Some(g) = g {
                g.observe(&row);
            }
            if let Some(s) = s {
                s.observe(&row);
                // As for SQLite MAX(service_time), the first name wins a tie.
                if let Some(name) = name {
                    if let Some((at, previous)) = names.get_mut(id) {
                        if row.at > *at {
                            *at = row.at;
                            if previous != name {
                                name.clone_into(previous);
                            }
                        }
                    } else {
                        names.insert(id.into(), (row.at, name.into()));
                    }
                }
            }
            if !matches!(row.reason, "success" | "pending") {
                unserved.record(id, model, row.reason, row.ok == Some(false), row.at);
            }
            if row.coverage == "confirmed"
                && let Some(n) = r.get::<_, Option<u64>>(16)?
            {
                cached += n;
                if let Some(input) = row.input {
                    cache_input += input + n;
                }
            }
            if let Some(ok) = row.ok {
                outcomes.total += 1;
                if r.get::<_, Option<bool>>(17)? == Some(true) {
                    outcomes.substituted += 1;
                    outcomes.succeeded += u64::from(ok);
                    let pair = outcomes
                        .pairs
                        .entry((requested.unwrap().into(), actual.unwrap().into()))
                        .or_default();
                    pair.0 += 1;
                    pair.1 += u64::from(!ok);
                }
            }
            if r.get::<_, bool>(18)? {
                outcomes.retried += 1;
                outcomes.resolved += u64::from(row.ok.is_some());
                outcomes.recovered += u64::from(row.ok == Some(true));
            }
        }
        if completed {
            // Resolve IDs after the last completion. Starts outside the completion
            // window may still fall back to their own recorded subdomain.
            for (id, group) in std::mem::take(&mut shares) {
                let key = names.get(&id).map_or(id, |(_, name)| name.clone());
                match shares.entry(key) {
                    Entry::Vacant(e) => {
                        e.insert(group);
                    }
                    Entry::Occupied(mut e) => e.get_mut().merge_share(group),
                }
            }
        }
    }
    drop(read);
    check_deadline(deadline)?;
    let seconds = end - start;
    let p = all.point(start, seconds);
    let snapshot = LlmMetricsSnapshot {
        service: p.service,
        targets: None,
        held: None,
        long_replies,
        held_replies,
        usage: p.usage,
        rpm: p.rpm,
        tpm: p.tpm,
        input_tpm: p.input_tpm,
        output_tpm: p.output_tpm,
        window_secs: seconds,
        window_end: end,
        inflight: 0,
        error_rate: p.error_rate,
        rate_limit_per_minute: p.rate_limit_per_minute,
        p95_latency_ms: p.p95_latency_ms,
        p95_ttft_ms: p.p95_ttft_ms,
        average_ttft_ms: p.average_ttft_ms,
        average_tps: p.average_tps,
        ttft_sample_count: p.ttft_sample_count,
        tps_sample_count: p.tps_sample_count,
        active_models: active_models.len() as u64,
        active_shares: active_shares.len() as u64,
        cache_hit_rate: ratio(cached, cache_input),
        substitution_success_rate: ratio(outcomes.succeeded, outcomes.substituted),
        failover_success_rate: ratio(outcomes.recovered, outcomes.resolved),
        retried_requests: outcomes.retried,
    };
    let series = buckets
        .into_iter()
        .enumerate()
        .map(|(i, g)| {
            let ts = first + i as i64 * step;
            g.point(ts, (ts + step).min(end) - ts.max(start))
        })
        .collect();
    let window = Window {
        snapshot,
        series,
        unserved: unserved.finish(&names),
        reliability: outcomes.finish(),
        models: ranking(models),
        shares: ranking(shares),
        gateways: ranking(gateways),
    };
    check_deadline(deadline)?;
    Ok(window)
}

#[cfg(test)]
pub(super) fn load_llm_snapshot(
    conn: &Connection,
    seconds: i64,
    end: i64,
) -> rusqlite::Result<LlmMetricsSnapshot> {
    Ok(scan(
        conn,
        end - seconds,
        end,
        seconds,
        Instant::now() + PAGE_TIMEOUT,
    )?
    .snapshot)
}
#[cfg(test)]
pub(super) fn load_llm_series(
    conn: &Connection,
    start: i64,
    end: i64,
    step: i64,
) -> rusqlite::Result<Vec<LlmMetricsPoint>> {
    Ok(scan(conn, start, end, step, Instant::now() + PAGE_TIMEOUT)?.series)
}
#[cfg(test)]
pub(super) fn load_llm_top(
    conn: &Connection,
    start: i64,
    end: i64,
    by: &str,
    limit: usize,
) -> rusqlite::Result<Vec<LlmTopItem>> {
    Ok(scan(conn, start, end, end - start, Instant::now() + PAGE_TIMEOUT)?.top(by, limit))
}
#[cfg(test)]
pub(super) fn load_substitution_success_rate(
    conn: &Connection,
    start: i64,
    end: i64,
) -> rusqlite::Result<Option<f64>> {
    Ok(load_llm_snapshot(conn, end - start, end)?.substitution_success_rate)
}

#[test]
fn share_rankings_search_both_time_indexes() {
    crate::db::initialize_sqlite_runtime().unwrap();
    let c = Connection::open_in_memory().unwrap();
    init_metrics_db(&c).unwrap();
    for (sql, index) in [
        (COMPLETIONS, "idx_llm_service_time"),
        (STARTS_ONLY, "idx_llm_request_metrics_ts"),
    ] {
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([400, 1000], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        assert!(
            plan.lines()
                .any(|l| l.contains("SEARCH") && l.contains(index)),
            "{plan}"
        );
        assert!(!plan.contains("SCAN llm_request_metrics"), "{plan}");
        assert!(
            !plan.contains("SCAN a") && !plan.contains("SCAN b"),
            "{plan}"
        );
    }
}
