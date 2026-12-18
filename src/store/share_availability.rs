//! Read-only Share card statistics. Routing and settlement use their own evidence.
use super::{AppError, Connection, HashMap, map_database_error};
use crate::db::types::Value;

const SLOT: i64 = 1800;
const DAY: i64 = 48 * SLOT;

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Availability {
    pub rate: Option<f64>,
    pub model_success_rate: Option<f64>,
    pub verified_rate: Option<f64>,
    pub coverage_rate: Option<f64>,
    pub expected_checks: u32,
    pub observed_checks: u32,
    pub successful_checks: u32,
    pub failed_checks: u32,
    pub route_unavailable_checks: u32,
    pub monitoring_gap_checks: u32,
    pub consecutive_failures: u32,
    pub sufficient_coverage: bool,
    pub probe_app: Option<String>,
    pub probe_model: Option<String>,
    pub latest_reason_code: Option<String>,
    pub latest_checked_at: Option<i64>,
    pub mixed_epoch: bool,
}

#[derive(Default)]
pub(crate) struct Summary {
    pub availability: Availability,
    pub tunnel: Option<(u32, u32, i64)>,
}

#[derive(Default)]
struct Window {
    summary: Summary,
    routes: HashMap<i64, (u32, u32)>,
    epochs: Vec<Epoch>,
}

struct Epoch {
    id: String,
    start: i64,
    end: i64,
    app: String,
    model: String,
    checks: HashMap<i64, Check>,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Timeline {
    slot_minutes: u32,
    summary: Availability,
    slots: Vec<Slot>,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Slot {
    start_at: i64,
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checked_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason_code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_code: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    latency_ms: Option<i64>,
}

struct Check {
    status_code: Option<u16>,
    latency_ms: i64,
    degraded: bool,
    outcome: String,
    reason: Option<String>,
    at: i64,
}

impl Check {
    // A Server may supply an unfamiliar reason code. Publish only known
    // categories and never infer a success from a reason string.
    fn public_reason(&self) -> &'static str {
        match (self.outcome.as_str(), self.reason.as_deref()) {
            ("success", _) if self.degraded || self.reason.as_deref() == Some("probe_degraded") => {
                "probe_degraded"
            }
            ("success", Some("request_verified")) => "request_verified",
            ("success", _) => "probe_succeeded",
            ("failure", Some("provider_auth" | "provider_missing_credential")) => "provider_auth",
            (
                "failure",
                Some(
                    "provider_invalid_config"
                    | "provider_model_not_found"
                    | "provider_protocol_rejected",
                ),
            ) => "provider_invalid_config",
            ("failure", Some("quota_blocked" | "zen_free_usage_limit")) => "quota_blocked",
            ("failure", Some("upstream_rate_limited")) => "upstream_rate_limited",
            ("failure", Some("upstream_timeout")) => "upstream_timeout",
            (
                "failure",
                Some("upstream_failure" | "upstream_network" | "upstream_stream_incomplete"),
            ) => "upstream_failure",
            ("failure", _) => "probe_failed",
            _ => "unobserved",
        }
    }
}

fn percent(n: u32, d: u32) -> Option<f64> {
    (d > 0).then(|| 100.0 * f64::from(n) / f64::from(d))
}

impl Window {
    fn finish(mut self, current: i64, mut slots: Option<&mut Vec<Slot>>) -> Summary {
        let a = &mut self.summary.availability;
        // Slide only when the current slot is final. A new pending claim must
        // neither drop a sample nor introduce a gap on the half hour.
        let end = if self.epochs.iter().any(|e| {
            e.checks
                .get(&current)
                .is_some_and(|c| matches!(c.outcome.as_str(), "success" | "failure"))
        }) {
            current + SLOT
        } else {
            current
        };
        if let Some(list) = slots.as_deref_mut() {
            list.extend(
                (end - DAY..end)
                    .step_by(SLOT as usize)
                    .map(|start_at| Slot {
                        start_at,
                        state: "inactive",
                        model: None,
                        checked_at: None,
                        reason_code: None,
                        status_code: None,
                        latency_ms: None,
                    }),
            );
        }
        for epoch in self.epochs {
            a.mixed_epoch |= a.expected_checks > 0;
            a.probe_app = Some(epoch.app);
            a.probe_model = Some(epoch.model);
            a.latest_checked_at = None;
            a.latest_reason_code = None;
            a.consecutive_failures = 0;
            for slot in (epoch.start.max(end - DAY)..epoch.end.min(end)).step_by(SLOT as usize) {
                a.expected_checks += 1;
                let check = epoch.checks.get(&slot);
                if let Some(c) = check {
                    a.latest_checked_at = Some(c.at);
                    a.latest_reason_code = Some(c.public_reason().into());
                }
                let state = match check.map(|c| c.outcome.as_str()) {
                    Some("success") => {
                        a.successful_checks += 1;
                        if check.is_some_and(|c| c.public_reason() == "probe_degraded") {
                            "degraded"
                        } else {
                            "success"
                        }
                    }
                    Some("failure") => {
                        a.failed_checks += 1;
                        a.consecutive_failures += 1;
                        "failure"
                    }
                    _ if slot < current
                        && self.routes.get(&slot).is_some_and(|&(valid, offline)| {
                            valid >= 24 && offline * 10 >= valid * 9
                        }) =>
                    {
                        a.route_unavailable_checks += 1;
                        "offline"
                    }
                    _ => {
                        a.monitoring_gap_checks += 1;
                        "gap"
                    }
                };
                if state != "failure" {
                    a.consecutive_failures = 0;
                }
                if let Some(list) = slots.as_deref_mut() {
                    let entry = &mut list[((slot - (end - DAY)) / SLOT) as usize];
                    entry.state = state;
                    entry.model = a.probe_model.clone();
                    if let Some(c) =
                        check.filter(|c| matches!(c.outcome.as_str(), "success" | "failure"))
                    {
                        entry.checked_at = Some(c.at);
                        entry.reason_code = Some(c.public_reason());
                        entry.status_code = c.status_code;
                        entry.latency_ms = (c.latency_ms > 0).then_some(c.latency_ms);
                    }
                }
            }
        }
        let model = a.successful_checks + a.failed_checks;
        a.observed_checks = model + a.route_unavailable_checks;
        a.rate = percent(a.successful_checks, a.observed_checks);
        a.model_success_rate = percent(a.successful_checks, model);
        a.verified_rate = percent(a.successful_checks, a.expected_checks);
        a.coverage_rate = percent(a.observed_checks, a.expected_checks);
        a.sufficient_coverage =
            a.observed_checks >= 24 && a.observed_checks * 10 >= a.expected_checks * 9;
        self.summary
    }
}

pub(crate) fn load(
    conn: &Connection,
    ids: &[String],
    now: i64,
) -> Result<HashMap<String, Summary>, AppError> {
    let mut result = HashMap::new();
    for batch in ids.chunks(200) {
        load_batch(conn, batch, now, &mut result, None)
            .map_err(|err| map_database_error("aggregate Share availability", err))?;
    }
    Ok(result)
}

// Only the single-Share endpoint materializes the slots. List queries still
// use the same window, epoch boundaries and outcome counters.
pub(crate) fn timeline(conn: &Connection, id: &str, now: i64) -> Result<Timeline, AppError> {
    let mut result = HashMap::new();
    let mut slots = Vec::with_capacity(48);
    load_batch(conn, &[id.to_owned()], now, &mut result, Some(&mut slots))
        .map_err(|err| map_database_error("load Share availability timeline", err))?;
    Ok(Timeline {
        slot_minutes: (SLOT / 60) as u32,
        summary: result.remove(id).unwrap_or_default().availability,
        slots,
    })
}

fn load_batch(
    conn: &Connection,
    ids: &[String],
    now: i64,
    result: &mut HashMap<String, Summary>,
    mut slots: Option<&mut Vec<Slot>>,
) -> Result<(), crate::db::Error> {
    let current = now.div_euclid(SLOT) * SLOT;
    let mut windows = HashMap::<String, Window>::new();
    if slots.is_some() {
        windows.insert(ids[0].clone(), Window::default());
    }
    let placeholders = std::iter::repeat_n("?", ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let values = || ids.iter().cloned().map(Value::Text).collect::<Vec<_>>();
    let mut routes = conn.prepare(&format!(
        "WITH ranked AS (
            SELECT share_id,status,reason,checked_at,
                   ROW_NUMBER() OVER (PARTITION BY share_id,checked_at/60 ORDER BY checked_at DESC,id DESC) AS rn
            FROM share_health_checks WHERE share_id IN ({placeholders})
            AND checked_at >= ? AND checked_at <= ? AND status IN ('healthy','unhealthy')
         )
         SELECT share_id,checked_at/1800,COUNT(*),
                SUM(CASE WHEN status='healthy' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='unhealthy' AND reason='route_offline' THEN 1 ELSE 0 END),
                MAX(checked_at)
         FROM ranked WHERE rn=1 GROUP BY share_id,checked_at/1800"))?;
    let mut args = values();
    args.extend([
        Value::Integer(now.div_euclid(60) * 60 + 60 - DAY),
        Value::Integer(now),
    ]);
    for row in routes.query_map(args, |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)? * SLOT,
            r.get::<_, i64>(2)? as u32,
            r.get::<_, i64>(3)? as u32,
            r.get::<_, i64>(4)? as u32,
            r.get::<_, i64>(5)?,
        ))
    })? {
        let (id, slot, valid, healthy, offline, last) = row?;
        let w = windows.entry(id).or_default();
        w.routes.insert(slot, (valid, offline));
        let t = w.summary.tunnel.get_or_insert_with(Default::default);
        t.0 += healthy;
        t.1 += valid;
        t.2 = t.2.max(last);
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT e.share_id,e.epoch_id,e.starts_at_slot,e.ends_at_slot,e.app_type,e.requested_model,
                s.slot_start,s.outcome,s.reason_code,s.checked_at,s.status_code,s.latency_ms,s.status
         FROM share_model_probe_epochs e LEFT JOIN share_model_health_slots s
           ON s.share_id=e.share_id AND s.probe_epoch_id=e.epoch_id
           AND s.slot_start BETWEEN ? AND ? AND s.slot_start>=e.starts_at_slot
           AND (e.ends_at_slot IS NULL OR s.slot_start<e.ends_at_slot)
           AND s.status!='pending' AND s.outcome!='pending' AND s.checked_at<=?
         WHERE e.share_id IN ({placeholders}) AND e.starts_at_slot<=?
           AND (e.ends_at_slot IS NULL OR e.ends_at_slot>?)
         ORDER BY e.share_id,e.starts_at_slot"
    ))?;
    let mut args = vec![
        Value::Integer(current - DAY),
        Value::Integer(current),
        Value::Integer(now),
    ];
    args.extend(values());
    args.extend([Value::Integer(current), Value::Integer(current - DAY)]);
    for row in stmt.query_map(args, |r| {
        let slot = r.get::<_, Option<i64>>(6)?;
        Ok((
            r.get::<_, String>(0)?,
            Epoch {
                id: r.get(1)?,
                start: r.get(2)?,
                end: r.get::<_, Option<i64>>(3)?.unwrap_or(current + SLOT),
                app: r.get(4)?,
                model: r.get(5)?,
                checks: HashMap::new(),
            },
            if let Some(slot) = slot {
                Some((
                    slot,
                    Check {
                        outcome: r.get(7)?,
                        reason: r.get(8)?,
                        at: r.get(9)?,
                        status_code: r.get(10)?,
                        latency_ms: r.get(11)?,
                        degraded: r.get::<_, String>(12)? == "degraded",
                    },
                ))
            } else {
                None
            },
        ))
    })? {
        let (id, epoch, check) = row?;
        let epochs = &mut windows.entry(id).or_default().epochs;
        if epochs.last().is_none_or(|e| e.id != epoch.id) {
            epochs.push(epoch);
        }
        if let Some((slot, c)) = check {
            epochs.last_mut().unwrap().checks.insert(slot, c);
        }
    }
    let mut long = Vec::new();
    for (id, w) in windows {
        let summary = w.finish(current, slots.as_deref_mut());
        if summary.availability.consecutive_failures == 48 {
            long.push(Value::Text(id.clone()));
        }
        result.insert(id, summary);
    }
    // Only unusually long outages need older evidence. Count contiguous
    // failures back to the first missing slot, other outcome or epoch change.
    if !long.is_empty() {
        let marks = std::iter::repeat_n("?", long.len())
            .collect::<Vec<_>>()
            .join(",");
        let mut stmt = conn.prepare(&format!(
            "WITH failures AS (
                SELECT e.share_id,s.slot_start,
                    MAX(s.slot_start) OVER (PARTITION BY e.share_id) AS latest,
                    ROW_NUMBER() OVER (PARTITION BY e.share_id ORDER BY s.slot_start DESC) AS n
                FROM share_model_probe_epochs e JOIN share_model_health_slots s
                  ON s.probe_epoch_id=e.epoch_id AND s.share_id=e.share_id
                WHERE e.share_id IN ({marks}) AND e.starts_at_slot<=? AND (e.ends_at_slot IS NULL OR e.ends_at_slot>=?)
                AND (e.ends_at_slot IS NULL OR s.slot_start<e.ends_at_slot)
                AND s.slot_start BETWEEN e.starts_at_slot AND ? AND s.checked_at<=? AND s.outcome='failure'
             ) SELECT share_id,COUNT(*) FROM failures WHERE slot_start=latest-(n-1)*1800 GROUP BY share_id"))?;
        long.extend([current, current, current, now].map(Value::Integer));
        for row in stmt.query_map(long, |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (id, n) = row?;
            if let Some(s) = result.get_mut(&id) {
                s.availability.consecutive_failures = n as u32;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn epoch(start: i64, end: i64, successes: i64) -> Epoch {
        Epoch {
            id: start.to_string(),
            start: start * SLOT,
            end: end * SLOT,
            app: "codex".into(),
            model: format!("model-{start}"),
            checks: (start..start + successes)
                .map(|i| {
                    (
                        i * SLOT,
                        Check {
                            at: i * SLOT,
                            status_code: None,
                            latency_ms: 0,
                            degraded: false,
                            outcome: "success".into(),
                            reason: None,
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn offline_needs_sustained_evidence_and_never_overwrites_success() {
        let sample = |valid, offline| {
            Window {
                epochs: vec![epoch(0, 48, 24)],
                routes: (0..48).map(|i| (i * SLOT, (valid, offline))).collect(),
                ..Default::default()
            }
            .finish(DAY, None)
            .availability
        };
        let offline = sample(30, 27);
        assert_eq!(offline.rate, Some(50.0));
        assert_eq!(offline.route_unavailable_checks, 24);
        assert_eq!(offline.model_success_rate, Some(100.0));
        assert!(offline.sufficient_coverage);
        for gap in [sample(0, 0), sample(23, 23), sample(30, 26)] {
            assert_eq!(gap.rate, Some(100.0));
            assert_eq!(gap.monitoring_gap_checks, 24);
            assert_eq!(gap.verified_rate, Some(50.0));
            assert_eq!(gap.coverage_rate, Some(50.0));
            assert!(!gap.sufficient_coverage);
        }
    }

    #[test]
    fn eligibility_excludes_pre_creation_and_paused_slots() {
        let a = Window {
            epochs: vec![epoch(39, 41, 2), epoch(46, 49, 3)],
            ..Default::default()
        }
        .finish(DAY, None)
        .availability;
        assert_eq!((a.expected_checks, a.successful_checks), (5, 5));
        assert!(a.mixed_epoch);
        assert_eq!(a.probe_model.as_deref(), Some("model-46"));
        assert!(!a.sufficient_coverage);
    }

    #[test]
    fn timeline_keeps_pending_boundary_and_distinguishes_inactive_and_missing() {
        let mut e = epoch(44, 49, 3);
        e.checks.get_mut(&(44 * SLOT)).unwrap().degraded = true;
        let failed = e.checks.get_mut(&(45 * SLOT)).unwrap();
        failed.outcome = "failure".into();
        failed.reason = Some("private error".into());
        failed.status_code = Some(502);
        failed.latency_ms = 910;
        let mut slots = vec![];
        let a = Window {
            epochs: vec![epoch(41, 42, 0), e],
            routes: HashMap::from([(41 * SLOT, (30, 30))]),
            ..Default::default()
        }
        .finish(DAY, Some(&mut slots))
        .availability;
        assert_eq!(slots.len(), 48);
        assert_eq!(slots[0].start_at, 0);
        assert_eq!(
            slots[41..].iter().map(|s| s.state).collect::<Vec<_>>(),
            [
                "offline", "inactive", "inactive", "degraded", "failure", "success", "gap"
            ]
        );
        assert_eq!(slots[45].reason_code, Some("probe_failed"));
        assert_eq!(slots[45].status_code, Some(502));
        assert_eq!(slots[45].latency_ms, Some(910));
        assert_eq!(
            (a.rate, a.expected_checks, a.observed_checks),
            (Some(50.0), 5, 4)
        );
        assert!(a.mixed_epoch);
    }
}
