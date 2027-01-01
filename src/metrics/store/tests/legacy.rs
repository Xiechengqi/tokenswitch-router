//! Frozen pre-scan queries for differential tests only.
use super::*;
use crate::metrics::models::{
    LlmMetricsSnapshot, LlmSubstitutionItem, ServiceWindow, UsageCoverage,
};

#[derive(Default)]
struct Group {
    key: String,
    service: ServiceWindow,
    usage: UsageCoverage,
    requests: u64,
    models: u64,
    shares: u64,
    last_start: Option<i64>,
    input: Option<u64>,
    output: Option<u64>,
    hit_rate: Option<f64>,
    rate: u64,
    concurrency: u64,
    p95_latency_ms: Option<u64>,
    p95_ttft_ms: Option<u64>,
    average_ttft_ms: Option<f64>,
    average_tps: Option<f64>,
    ttft_sample_count: u64,
    tps_sample_count: u64,
}

fn service_window(history: &str) -> Result<ServiceWindow, AppError> {
    let rows: Vec<(String, u64, i64)> = serde_json::from_str(history)
        .map_err(|e| AppError::Internal(format!("service observations: {e}")))?;
    let mut window = ServiceWindow::default();
    for (reason, count, last) in rows {
        match reason.as_str() {
            "success" => {
                window.succeeded += count;
                window.last_success_at = Some(last);
            }
            "cancelled" => window.cancelled += count,
            "policy_rejected" | "client_error" | "feature_disabled" | "client_moved"
            | "price_missing" | "quota_used" => window.rejected += count,
            "pending" => window.pending += count,
            "unknown" => window.unknown += count,
            _ => {
                window.failed += count;
                window.last_failure_at = Some(window.last_failure_at.map_or(last, |t| t.max(last)));
                window.reasons.insert(reason, count);
            }
        }
    }
    let eligible = window.succeeded + window.failed;
    window.error_rate = (eligible > 0).then(|| window.failed as f64 / eligible as f64);
    Ok(window)
}

enum GroupBy<'a> {
    All,
    Time(i64),
    Top(&'a str),
}

fn group_sql(by: GroupBy<'_>) -> String {
    let mut with = "WITH";
    let mut join = "";
    let mut filter = "";
    let mut order = "k";
    let mut eligible = "";
    let (start_group, end_group) = match by {
        GroupBy::All => ("'all'".into(), "'all'".into()),
        GroupBy::Time(step) => (
            format!("(timestamp/{step})*{step}"),
            format!("(service_time/{step})*{step}"),
        ),
        GroupBy::Top(by) => {
            order = match by {
                "errors" => "errors DESC",
                "latency" => {
                    eligible = "WHERE p95_latency_ms IS NOT NULL";
                    "p95_latency_ms DESC"
                }
                "requests" => "requests DESC",
                "share-performance" => {
                    "ttft_sample_count>0 DESC, average_ttft_ms DESC, requests DESC"
                }
                _ => "total_tokens DESC, requests DESC",
            };
            let key = match by {
                "share" | "shares" | "share-performance" => {
                    // Starts and completions must use the same name.
                    with = concat!(include_str!("../../llm_share_names.sql"), ",");
                    join = "LEFT JOIN share_names USING(share_id)";
                    filter = "AND share_id!=''";
                    include_str!("../../llm_share_label.sql")
                }
                "gateway" | "gateways" => {
                    filter = "AND gateway_id IS NOT NULL";
                    "gateway_id"
                }
                _ => "COALESCE(NULLIF(actual_model,''), NULLIF(requested_model,''), '-')",
            };
            (key.to_owned(), key.to_owned())
        }
    };
    format!(
        include_str!("llm_groups.sql"),
        with = with,
        join = join,
        start_group = start_group,
        end_group = end_group,
        filter = filter,
        eligible = eligible,
        order = order
    )
}

/// Keep window inclusion, percentiles, usage eligibility and failure attribution
/// identical across snapshots, buckets and rankings.
fn groups(
    conn: &Connection,
    start: i64,
    end: i64,
    by: GroupBy<'_>,
    limit: i64,
) -> Result<Vec<Group>, AppError> {
    let sql = group_sql(by);
    let mut statement = conn.prepare(&sql).map_err(metrics_error)?;
    let mut rows = statement
        .query(params![start, end, limit])
        .map_err(metrics_error)?;
    let mut result = Vec::new();
    while let Some(r) = rows.next().map_err(metrics_error)? {
        let count = |k: &str| {
            r.get::<_, Option<u64>>(k)
                .map(|n| n.unwrap_or_default())
                .map_err(metrics_error)
        };
        let history = r
            .get::<_, Option<String>>("history")
            .map_err(metrics_error)?;
        result.push(Group {
            key: r.get("k").map_err(metrics_error)?,
            service: service_window(history.as_deref().unwrap_or("[]"))?,
            usage: UsageCoverage {
                confirmed: count("confirmed")?,
                pending: count("pending")?,
                estimated: count("estimated")?,
                missing: count("missing")?,
                unknown: count("unknown")?,
                breakdown: count("breakdown")?,
                total_tokens: r.get("total_tokens").map_err(metrics_error)?,
            },
            requests: count("requests")?,
            models: count("models")?,
            shares: count("shares")?,
            last_start: r.get("last_start").map_err(metrics_error)?,
            input: r.get("input_tokens").map_err(metrics_error)?,
            output: r.get("output_tokens").map_err(metrics_error)?,
            hit_rate: r.get("hit_rate").map_err(metrics_error)?,
            rate: count("rate_limited")?,
            concurrency: count("concurrent")?,
            p95_latency_ms: r.get("p95_latency_ms").map_err(metrics_error)?,
            p95_ttft_ms: r.get("p95_ttft_ms").map_err(metrics_error)?,
            average_ttft_ms: r.get("average_ttft_ms").map_err(metrics_error)?,
            average_tps: r.get("average_tps").map_err(metrics_error)?,
            ttft_sample_count: count("ttft_sample_count")?,
            tps_sample_count: count("tps_sample_count")?,
        });
    }
    Ok(result)
}

impl Group {
    fn point(self, timestamp: i64, bucket_secs: i64) -> LlmMetricsPoint {
        let per_minute = |n: u64| n as f64 * 60.0 / bucket_secs as f64;
        LlmMetricsPoint {
            timestamp,
            bucket_secs,
            rpm: per_minute(self.requests),
            tpm: self.usage.total_tokens.map(per_minute),
            input_tpm: self.input.map(per_minute),
            output_tpm: self.output.map(per_minute),
            error_rate: self.service.error_rate,
            rate_limited: self.rate,
            concurrency_limited: self.concurrency,
            rate_limit_per_minute: per_minute(self.rate),
            concurrency_per_minute: per_minute(self.concurrency),
            p95_latency_ms: self.p95_latency_ms,
            p95_ttft_ms: self.p95_ttft_ms,
            average_ttft_ms: self.average_ttft_ms,
            average_tps: self.average_tps,
            ttft_sample_count: self.ttft_sample_count,
            tps_sample_count: self.tps_sample_count,
            usage: self.usage,
            service: self.service,
        }
    }
}

pub(super) fn load_llm_series(
    conn: &Connection,
    start: i64,
    end: i64,
    step: i64,
) -> Result<Vec<LlmMetricsPoint>, AppError> {
    let mut data: HashMap<_, _> = groups(conn, start, end, GroupBy::Time(step), -1)?
        .into_iter()
        .map(|g| (g.key.clone(), g))
        .collect();
    let mut ts = start.div_euclid(step) * step;
    let mut points = Vec::new();
    while ts < end {
        let seconds = (ts + step).min(end) - ts.max(start);
        points.push(
            data.remove(&ts.to_string())
                .unwrap_or_default()
                .point(ts, seconds),
        );
        ts += step;
    }
    Ok(points)
}

pub(super) fn load_llm_snapshot(
    conn: &Connection,
    seconds: i64,
    end: i64,
) -> Result<LlmMetricsSnapshot, AppError> {
    let start = end - seconds;
    let group = groups(conn, start, end, GroupBy::All, 1)?
        .pop()
        .unwrap_or_default();
    let (active_models, active_shares, cache_hit_rate) =
        (group.models, group.shares, group.hit_rate);
    let p = group.point(start, seconds);
    let substitution_success_rate = load_substitution_success_rate(conn, start, end)?;
    // Only actual forwarded retries count. The final attempt can serve the
    // same model on another Share, and may finish with an HTTP 200 stream error.
    let (retried_requests,failover_success_rate)=conn.query_row(
        "SELECT COUNT(*), AVG(service_ok) FROM llm_analytics a
         WHERE service_time>=?1 AND service_time<?2 AND attempt_group IS NOT NULL AND attempt_number>1
           AND NOT EXISTS (SELECT 1 FROM llm_request_metrics b WHERE b.attempt_group=a.attempt_group
               AND b.attempt_number>a.attempt_number)",[start,end],|r|Ok((r.get(0)?,r.get(1)?))).map_err(metrics_error)?;
    // Independent reference for the new fields in the snapshot comparison.
    let (long_replies, held_replies) = conn
        .query_row(
            "SELECT COUNT(*), COUNT(*) FILTER (WHERE 100*ttft_ms >= 95*latency_ms)
         FROM llm_analytics WHERE service_time>=?1 AND service_time<?2 AND service_ok=1
         AND ttft_ms>0 AND latency_ms>=5000 AND output_tokens>=150",
            [start, end],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(metrics_error)?;
    Ok(LlmMetricsSnapshot {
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
        active_models,
        active_shares,
        cache_hit_rate,
        substitution_success_rate,
        failover_success_rate,
        retried_requests,
    })
}

pub(super) fn load_llm_top(
    conn: &Connection,
    start: i64,
    end: i64,
    by: &str,
    limit: usize,
) -> Result<Vec<LlmTopItem>, AppError> {
    Ok(groups(conn, start, end, GroupBy::Top(by), limit as i64)?
        .into_iter()
        .map(|g| LlmTopItem {
            key: g.key,
            requests: g.requests,
            total_tokens: g.usage.total_tokens,
            errors: g.service.failed,
            error_rate: g.service.error_rate,
            p95_latency_ms: g.p95_latency_ms,
            average_ttft_ms: g.average_ttft_ms,
            average_tps: g.average_tps,
            ttft_sample_count: g.ttft_sample_count,
            tps_sample_count: g.tps_sample_count,
            last_request_at: g.last_start,
            usage: g.usage,
            service: g.service,
        })
        .collect())
}

pub(super) fn load_substitution_success_rate(
    conn: &Connection,
    start: i64,
    end: i64,
) -> Result<Option<f64>, AppError> {
    conn.query_row("SELECT AVG(service_ok) FROM llm_analytics WHERE service_time>=?1 AND service_time<?2 AND substituted",
        [start,end],|r|r.get(0)).map_err(metrics_error)
}

pub(super) fn load_llm_reliability(
    conn: &Connection,
    start: i64,
    end: i64,
    limit: usize,
) -> Result<(u64, u64, Option<f64>, Vec<LlmSubstitutionItem>), AppError> {
    let (total, substituted, success) = conn
        .query_row(
            "SELECT COUNT(*),COUNT(*) FILTER (WHERE substituted),
        AVG(service_ok) FILTER (WHERE substituted) FROM llm_analytics
        WHERE service_time>=?1 AND service_time<?2 AND service_ok IS NOT NULL",
            [start, end],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(metrics_error)?;
    let mut st=conn.prepare("SELECT requested_model,actual_model,COUNT(*),SUM(1-service_ok) FROM llm_analytics
        WHERE service_time>=?1 AND service_time<?2 AND substituted AND service_ok IS NOT NULL
        GROUP BY requested_model,actual_model ORDER BY COUNT(*) DESC, requested_model,actual_model LIMIT ?3").map_err(metrics_error)?;
    let rows = st
        .query_map(params![start, end, limit as i64], |r| {
            let requests = r.get(2)?;
            let errors = r.get(3)?;
            Ok(LlmSubstitutionItem {
                requested_model: r.get(0)?,
                actual_model: r.get(1)?,
                requests,
                errors,
                error_rate: errors as f64 / requests as f64,
            })
        })
        .map_err(metrics_error)?;
    Ok((
        total,
        substituted,
        success,
        collect_rows(rows, "substitution pairs")?,
    ))
}

use crate::metrics::{
    llm_targets::label,
    llm_unserved::{LlmUnserved, UnservedGroup},
};
const GROUPS: &str = concat!(
    include_str!("../../llm_share_names.sql"),
    "SELECT ",
    include_str!("../../llm_share_label.sql"),
    " AS share, COALESCE(NULLIF(actual_model,''),NULLIF(requested_model,''),'-') AS model,
       service_reason, COUNT(*) AS requests, service_ok IS 0, MAX(service_time) AS last_at,
       COUNT(*) OVER (), SUM(COUNT(*)) OVER ()
    FROM llm_analytics LEFT JOIN share_names USING(share_id)
    WHERE service_time>=?1 AND service_time<?2 AND service_reason NOT IN ('success','pending')
    GROUP BY 1,2,3
    ORDER BY requests DESC, last_at DESC, share, model, service_reason LIMIT 20"
);

pub(super) fn unserved(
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
