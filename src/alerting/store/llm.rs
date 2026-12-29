use super::*;
use crate::alerting::models::MetricsSample;

pub(super) const FINGERPRINT: &str = "llm_error_rate:router:router:v2";
const WARNING: &str = "llm_service_warning_30s";
const CRITICAL: &str = "llm_service_critical_30s";
const RECOVERY: &str = "llm_service_recovery_60s";

pub(super) fn retire_old_rules(
    tx: &Transaction<'_>,
    active: &mut HashMap<String, StoredIncident>,
    now: i64,
) -> Result<(), AppError> {
    for key in [
        "llm_error_rate:router:router",
        "llm_target_failing:router:router",
    ] {
        let Some(old) = active.remove(key) else {
            continue;
        };
        // No channel gets a recovery, but the in-app entry closes in place. Skipping
        // it would leave that entry marked as firing forever.
        resolve_incident_tx(
            tx,
            &old,
            None,
            "Alert rule replaced",
            serde_json::json!({"reason":"rule_replaced"}),
            now,
            &AlertDeliveryPolicy::default(),
        )?;
    }
    Ok(())
}

/// When the open site-wide incident last fired, and what it named then. A
/// re-fire reopens the same incident, so its first firing can be long past.
pub(super) fn last_opening(
    tx: &Transaction<'_>,
    incident_id: &str,
) -> Result<Option<(i64, Option<serde_json::Value>)>, AppError> {
    tx.query_row(
        "SELECT occurred_at, details_json FROM alert_transitions
         WHERE incident_id = ?1 AND transition IN ('firing','reopened','escalated')
           AND rowid > COALESCE((SELECT MAX(rowid) FROM alert_transitions
                                 WHERE incident_id = ?1 AND transition = 'resolved'), 0)
         ORDER BY rowid LIMIT 1",
        [incident_id],
        |r| {
            Ok((
                r.get(0)?,
                serde_json::from_str(&r.get::<_, String>(1)?).ok(),
            ))
        },
    )
    .optional()
    .map_err(|e| AppError::Internal(format!("read LLM alert opening: {e}")))
}

/// A rolling window eventually forgets the first failure. Keep its time while
/// this Share continues to qualify, separately from the 30-second firing timer.
pub(super) fn exclude_covered(
    tx: &Transaction<'_>,
    pending: &mut Vec<AlertCondition>,
    start: i64,
    trigger: Option<&serde_json::Value>,
    now: i64,
    gap: i64,
) -> Result<(), AppError> {
    let worst = trigger.and_then(|t| t["worst"].as_array());
    let key = |c: &AlertCondition| format!("onset:{}", c.fingerprint);
    let observed = pending
        .iter()
        .filter(|c| c.kind == "llm_target_failing")
        .map(|c| (key(c), c.details["firstFailureAt"].as_i64().unwrap_or(now)))
        .collect();
    let starts = candidate_starts(tx, "metrics", &observed, now, gap)?;
    pending.retain(|c| {
        c.kind != "llm_target_failing"
            || (!worst.is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["share"].as_str() == c.entity_id.as_deref())
            }) && !(start..start.saturating_add(600)).contains(&starts[&key(c)]))
    });
    Ok(())
}

pub(super) fn reconcile(
    tx: &Transaction<'_>,
    active: Option<StoredIncident>,
    sample: &MetricsSample,
    now: i64,
    repeat: i64,
    policy: &AlertDeliveryPolicy,
) -> Result<Option<AlertTransition>, AppError> {
    let window = sample.snapshot.as_ref().map(|s| &s.service);
    let last_failure = active
        .as_ref()
        .and_then(|i| i.details["lastFailureAt"].as_i64())
        .max(window.and_then(|w| w.last_failure_at));
    let rate = window.and_then(|w| w.error_rate);
    let max_gap = sample.max_gap_secs();
    let failed = window.map_or(0, |w| w.failed);
    let warning = failed >= 3 && rate.is_some_and(|r| r >= 0.10);
    let critical = failed >= 5 && rate.is_some_and(|r| r >= 0.25);
    let warn_ready = warning && sustained(tx, "metrics", WARNING, now, 30, max_gap)?;
    let critical_ready = critical && sustained(tx, "metrics", CRITICAL, now, 30, max_gap)?;
    let mut facts = serde_json::json!({"ruleVersion":2, "windowSeconds":300, "sampleAt":now,
        "rpm":sample.snapshot.as_ref().map(|s| s.rpm), "service":window, "lastFailureAt":last_failure});
    if let Some(targets) = sample.snapshot.as_ref().and_then(|s| s.targets.as_ref()) {
        facts["worst"] = serde_json::json!(targets.worst);
    }
    if warn_ready || (warning && active.is_some()) {
        let severity =
            if critical_ready || active.as_ref().is_some_and(|i| i.severity == "critical") {
                "critical"
            } else {
                "warning"
            };
        return observe_condition_tx(
            tx,
            active,
            AlertCondition {
                fingerprint: FINGERPRINT.into(),
                scope: "metrics".into(),
                kind: "llm_error_rate".into(),
                entity_kind: "router".into(),
                entity_id: Some("router".into()),
                severity: severity.into(),
                title: "LLM service failure rate elevated".into(),
                message: "LLM service failure rate elevated".into(),
                details: facts,
            },
            now,
            max_gap,
            repeat,
            policy,
        );
    }
    let Some(incident) = active else {
        return Ok(None);
    };
    let recovery = rate.is_some_and(|r| r < 0.05)
        && window
            .and_then(|w| w.last_success_at)
            .is_some_and(|s| s > last_failure.unwrap_or(incident.started_at));
    if recovery && sustained(tx, "metrics", RECOVERY, now, 60, max_gap)? {
        facts["reason"] = "condition_cleared".into();
        facts["startedAt"] = incident.started_at.into();
        return resolve_incident_tx(
            tx,
            &incident,
            None,
            "LLM service failure rate recovered",
            facts,
            now,
            policy,
        );
    }
    let evaluation = match (sample.snapshot.is_some(), rate, recovery) {
        (false, _, _) => "sampling_unavailable",
        (_, None, _) => "awaiting_traffic",
        (_, _, true) => "verifying_recovery",
        _ => "observing",
    };
    let mut details = incident.details;
    if details["evaluation"].as_str() != Some(evaluation)
        || details["lastFailureAt"].as_i64() != last_failure
    {
        details["evaluation"] = evaluation.into();
        details["lastFailureAt"] = last_failure.into();
        tx.execute(
            "UPDATE alert_incidents SET details_json=?2 WHERE id=?1",
            params![incident.id, details.to_string()],
        )
        .map_err(|e| AppError::Internal(format!("update LLM evidence state: {e}")))?;
    }
    Ok(None)
}
