mod llm;
pub(crate) mod owner_alerts;
#[cfg(test)]
mod settled_tests;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use tokio::task::spawn_blocking;
use uuid::Uuid;

use crate::client_clock::KIND as CLIENT_ENTRY;
use crate::entry_health::PEER_KIND;
use crate::error::AppError;
use crate::metrics::llm_held::{KIND as HELD, Recovery};

use super::models::{
    ActiveIncidents, AlertCondition, AlertConditions, AlertDelivery, AlertDeliveryClaim,
    AlertDeliveryPolicy, AlertIncident, AlertOverviewCounts, AlertTransition, OperatorAlertSignal,
    severity_rank,
};
use super::settled::{self, Rule};

/// Fallback for kinds without a longer recovery window.
const CONDITION_RECOVERY_GRACE_SECS: i64 = 60;
const CONDITION_FIRING_GRACE_SECS: i64 = 30;
const CONDITION_CANDIDATE_MAX_GAP_SECS: i64 = 120;
const MAX_REMINDER_INTERVAL_SECS: i64 = 24 * 60 * 60;

#[derive(Debug, Clone, Default)]
pub struct AlertChannelActivity {
    pub last_attempt_at: Option<i64>,
    pub last_success_at: Option<i64>,
    pub last_error: Option<String>,
    pub failure_code: Option<String>,
    pub failure_hint: Option<String>,
    pub failure_details: Option<serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct AlertStore {
    path: PathBuf,
    initialized: Arc<std::sync::Mutex<bool>>,
}

#[derive(Debug, Clone)]
struct StoredIncident {
    id: String,
    fingerprint: String,
    scope: String,
    kind: String,
    entity_kind: String,
    entity_id: Option<String>,
    severity: String,
    status: String,
    title: String,
    message: String,
    details: serde_json::Value,
    // Loaded in one batch for a metrics sample. Never overwrite the firing facts.
    trigger: Option<serde_json::Value>,
    occurrence_count: u64,
    started_at: i64,
    last_seen_at: i64,
    last_transition_at: i64,
    resolved_at: Option<i64>,
    acknowledged_at: Option<i64>,
    acknowledged_by: Option<String>,
    acknowledgement_note: Option<String>,
    silenced_at: Option<i64>,
    silenced_until: Option<i64>,
    silenced_by: Option<String>,
    silence_note: Option<String>,
}

impl StoredIncident {
    fn close_rule(&self) -> Rule<'_> {
        settled::rule(&self.scope, &self.kind, &self.entity_kind, &self.details)
    }

    fn named_targets(&self) -> bool {
        self.kind == "llm_target_failing"
            && self
                .trigger
                .as_ref()
                .and_then(|facts| facts["targets"].as_array())
                .is_some_and(|rows| !rows.is_empty())
    }
}

impl From<StoredIncident> for AlertIncident {
    fn from(value: StoredIncident) -> Self {
        Self {
            close_mode: match value.close_rule() {
                Rule::Manual => "manual",
                Rule::Record => "record",
                _ => "auto",
            },
            trigger_copy: value
                .details
                .get("trigger")
                .filter(|t| value.kind == "llm_error_rate" && t["ruleVersion"] == 2)
                .map(|t| {
                    crate::notification_compose::alert_copy(&value.kind, &value.title, "firing", t)
                }),
            link: crate::notification_kinds::describe(&value.kind)
                .filter(|_| value.resolved_at.is_none())
                .and_then(|entry| {
                    entry.alert_link(
                        &value.entity_kind,
                        value.entity_id.as_deref(),
                        &value.details,
                    )
                }),
            copy: crate::notification_compose::incident_copy(
                &value.kind,
                &value.title,
                &value.status,
                &value.details,
            ),
            id: value.id,
            fingerprint: value.fingerprint,
            scope: value.scope,
            kind: value.kind,
            entity_kind: value.entity_kind,
            entity_id: value.entity_id,
            severity: value.severity,
            status: value.status,
            title: value.title,
            message: value.message,
            details: value.details,
            occurrence_count: value.occurrence_count,
            started_at: value.started_at,
            last_seen_at: value.last_seen_at,
            last_transition_at: value.last_transition_at,
            resolved_at: value.resolved_at,
            acknowledged_at: value.acknowledged_at,
            acknowledged_by: value.acknowledged_by,
            acknowledgement_note: value.acknowledgement_note,
            silenced_at: value.silenced_at,
            silenced_until: value.silenced_until,
            silenced_by: value.silenced_by,
            silence_note: value.silence_note,
        }
    }
}

impl AlertStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            initialized: Arc::new(std::sync::Mutex::new(false)),
        }
    }

    fn open(&self) -> Result<Connection, AppError> {
        crate::db::initialize_sqlite_runtime().map_err(|error| {
            AppError::Internal(format!("initialize alert database runtime failed: {error}"))
        })?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                AppError::Internal(format!("create alert database directory failed: {error}"))
            })?;
        }
        let conn = Connection::open(&self.path)
            .map_err(|error| AppError::Internal(format!("open alert database failed: {error}")))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|error| {
                AppError::Internal(format!("configure alert database failed: {error}"))
            })?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|error| {
                AppError::Internal(format!(
                    "enable alert database foreign keys failed: {error}"
                ))
            })?;
        let mut initialized = self
            .initialized
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*initialized {
            init_alert_db(&conn)?;
            *initialized = true;
        }
        Ok(conn)
    }

    pub async fn init(&self) -> Result<(), AppError> {
        let store = self.clone();
        spawn_blocking(move || store.open().map(|_| ()))
            .await
            .map_err(|error| AppError::Internal(format!("alert init task failed: {error}")))?
    }

    /// Export committed incident transitions, not per-channel deliveries or
    /// reminders. A failed main-database write leaves the batch retryable.
    pub async fn pending_in_app_events(
        &self,
    ) -> Result<Vec<super::models::InAppAlertEvent>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            let mut statement = conn.prepare(
                "SELECT t.id, t.incident_id, t.transition, t.severity, i.title, t.occurred_at,
                    i.kind, t.details_json,
                    CASE
                        WHEN t.source_event_id LIKE 'client_presence:offline:%'
                            THEN 'client:client_offline:' || SUBSTR(t.source_event_id, LENGTH('client_presence:offline:') + 1)
                        WHEN t.source_event_id LIKE 'client_presence:recovered:%'
                            THEN 'client:client_recovered:' || SUBSTR(t.source_event_id, LENGTH('client_presence:recovered:') + 1)
                        WHEN t.source_event_id LIKE 'client_presence:removed:%'
                            THEN 'client:client_removed:' || SUBSTR(t.source_event_id, LENGTH('client_presence:removed:') + 1)
                    END, t.rowid, i.entity_kind, i.entity_id
                 FROM alert_transitions t INNER JOIN alert_incidents i ON i.id = t.incident_id
                 WHERE t.in_app_synced_at IS NULL AND t.transition IN ('firing', 'escalated', 'resolved', 'reopened')
                 ORDER BY t.rowid LIMIT 100"
            ).map_err(|error| AppError::Internal(format!("prepare in-app alerts failed: {error}")))?;
            let rows = statement.query_map([], |row| {
                let raw_details: String = row.get(7)?;
                Ok(super::models::InAppAlertEvent {
                    id: row.get(0)?,
                    incident_id: row.get(1)?,
                    transition: row.get(2)?,
                    severity: row.get(3)?,
                    title: row.get(4)?,
                    occurred_at: row.get(5)?,
                    kind: row.get(6)?,
                    details: serde_json::from_str(&raw_details).unwrap_or_else(|_| serde_json::json!({})),
                    related_user_event_id: row.get(8)?,
                    sequence: row.get(9)?,
                    entity_kind: row.get(10)?,
                    entity_id: row.get(11)?,
                })
            }).map_err(|error| AppError::Internal(format!("query in-app alerts failed: {error}")))?;
            collect_rows(rows, "in-app alerts")
        })
        .await
        .map_err(|error| AppError::Internal(format!("in-app alerts task failed: {error}")))?
    }

    pub async fn complete_in_app_events(&self, ids: Vec<String>, now: i64) -> Result<(), AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| {
                    AppError::Internal(format!("begin in-app alert export failed: {error}"))
                })?;
            for id in ids {
                tx.execute(
                    "UPDATE alert_transitions SET in_app_synced_at = ?2 WHERE id = ?1",
                    params![id, now],
                )
                .map_err(|error| {
                    AppError::Internal(format!("complete in-app alert failed: {error}"))
                })?;
            }
            tx.commit().map_err(|error| {
                AppError::Internal(format!("commit in-app alert export failed: {error}"))
            })
        })
        .await
        .map_err(|error| {
            AppError::Internal(format!("complete in-app alerts task failed: {error}"))
        })?
    }

    pub async fn reconcile_conditions(
        &self,
        scope: String,
        conditions: impl Into<AlertConditions>,
        now: i64,
        repeat_interval_secs: i64,
        delivery_policy: AlertDeliveryPolicy,
    ) -> Result<Vec<AlertTransition>, AppError> {
        self.reconcile_samples(
            scope,
            conditions.into(),
            now,
            repeat_interval_secs,
            delivery_policy,
            None,
        )
        .await
    }

    pub(crate) async fn reconcile_samples(
        &self,
        scope: String,
        mut conditions: AlertConditions,
        now: i64,
        repeat_interval_secs: i64,
        delivery_policy: AlertDeliveryPolicy,
        service: Option<super::models::MetricsSample>,
    ) -> Result<Vec<AlertTransition>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| {
                    AppError::Internal(format!("begin alert reconcile failed: {error}"))
                })?;
            let mut transitions = Vec::new();
            let max_gap = service.as_ref().map_or_else(
                || {
                    i64::try_from(conditions.interval_secs.saturating_mul(2).saturating_add(1))
                        .unwrap_or(i64::MAX)
                        .max(CONDITION_CANDIDATE_MAX_GAP_SECS)
                },
                |s| s.max_gap_secs(),
            );
            let mut active: HashMap<_, _> = load_active_incidents_for_scope_tx(&tx, &scope)?
                .into_iter()
                .map(|i| (i.fingerprint.clone(), i))
                .collect();
            if matches!(scope.as_str(), "metrics" | crate::database_watch::SCOPE) {
                let cutoffs = active.values().map(|i| (i.id.clone(), now)).collect();
                let mut evidence = trigger_evidence(&tx, &cutoffs)?;
                for incident in active.values_mut() {
                    incident.trigger = evidence.remove(&incident.id);
                }
                if scope == "metrics" {
                    llm::retire_old_rules(&tx, &mut active, now)?;
                    if let Some(watched) = &conditions.continuing_peers {
                        for (_, old) in active.extract_if(|_, incident| {
                            incident.kind == PEER_KIND && incident.entity_id.as_ref()
                                .is_some_and(|address| !watched.contains(address))
                        }) {
                            // Mirror the closure in place without sending a recovery.
                            resolve_incident_tx(
                                &tx, &old, None, "Router watch removed",
                                serde_json::json!({"reason":"watch_removed", "address":old.entity_id}),
                                now, &AlertDeliveryPolicy::default(),
                            )?;
                        }
                    } else {
                        conditions.unavailable_kinds.insert(PEER_KIND.into());
                    }
                }
            }

            // The site-wide rule may open or close on this very sample.
            let mut site = match active.get(llm::FINGERPRINT) {
                Some(i) => llm::last_opening(&tx, &i.id)?,
                None => None,
            };
            if let Some(sample) = &service {
                if sample.snapshot.is_none() {
                    conditions
                        .unavailable
                        .insert("llm_rate_limit:router:router".into());
                }
                if let Some(transition) = llm::reconcile(
                    &tx,
                    active.remove(llm::FINGERPRINT),
                    sample,
                    now,
                    repeat_interval_secs,
                    &delivery_policy,
                )? {
                    if transition.transition == "resolved" {
                        site = None;
                    } else if site.is_none() {
                        site = Some((now, Some(transition.details.clone())));
                    }
                    transitions.push(transition);
                }
            }

            let mut occupied = HashMap::<String, usize>::new();
            for incident in active.values() {
                *occupied.entry(incident.kind.clone()).or_default() += 1;
            }
            let mut pending = Vec::new();
            for condition in conditions.firing {
                if condition.scope != scope {
                    return Err(AppError::Internal(format!(
                        "alert scope mismatch: expected {scope}, got {}",
                        condition.scope
                    )));
                }
                let current = active.remove(&condition.fingerprint);
                // Entry incidents open immediately. Count this sample too,
                // before admitting any new per-Client incidents.
                if current.is_none() && condition.kind == crate::entry_health::KIND {
                    *occupied.entry(condition.kind.clone()).or_default() += 1;
                }
                if current.is_none()
                    && matches!(
                        condition.kind.as_str(),
                        "llm_target_failing" | HELD | "token_model_unavailable" | CLIENT_ENTRY
                    )
                {
                    pending.push(condition);
                    continue;
                }
                if let Some(transition) = observe_condition_tx(
                    &tx,
                    current,
                    condition,
                    now,
                    max_gap,
                    repeat_interval_secs,
                    &delivery_policy,
                )? {
                    transitions.push(transition);
                }
            }

            // Only incidents absent from the complete observation set can recover.
            let mut recovering = Vec::new();
            for incident in active.into_values() {
                if conditions.unavailable.contains(&incident.fingerprint)
                    || conditions.unavailable_kinds.contains(&incident.kind)
                    || (matches!(incident.kind.as_str(), "fd_pressure" | "ssh_emfile")
                        && service
                            .as_ref()
                            .is_some_and(|s| s.fd_usage_percent.is_none()))
                {
                    update_evaluation_tx(&tx, &incident, Some("unavailable"), None)?;
                    continue;
                }
                if incident.kind == HELD || incident.named_targets() {
                    let evidence = service.as_ref()
                        .and_then(|s| s.snapshot.as_ref())
                        .and_then(|s| {
                            let share = incident.entity_id.as_deref()?;
                            if incident.kind == HELD {
                                s.held.as_ref()?.recovery(share, incident.started_at, now)
                            } else {
                                s.targets.as_ref()?.recovery(share, incident.started_at, now)
                            }
                        });
                    match evidence {
                        Some(Recovery::Verifying) => {}
                        Some(Recovery::Inactive) => {
                            let (message, details) = if incident.kind == HELD {
                                ("No long replies for 24 hours",
                                 serde_json::json!({"reason":"no_long_replies","share":incident.entity_id}))
                            } else {
                                ("No eligible requests for 24 hours",
                                 serde_json::json!({"reason":"no_requests","allSucceeded":false}))
                            };
                            if let Some(t) = resolve_incident_tx(
                                &tx, &incident, None, message, details, now, &delivery_policy,
                            )? {
                                *occupied.get_mut(&incident.kind).unwrap() -= 1;
                                transitions.push(t);
                            }
                            continue;
                        }
                        state => {
                            let note = if state.is_some() { "awaiting_traffic" } else { "unavailable" };
                            update_evaluation_tx(&tx, &incident, Some(note), None)?;
                            continue;
                        }
                    }
                }
                if incident.kind == "ssh_emfile"
                    && let Some(sample) = &service
                    && !(sample.fd_headroom_restored(&incident.details)
                        && sustained(
                            &tx,
                            &scope,
                            "ssh_fd_recovery",
                            now,
                            CONDITION_RECOVERY_GRACE_SECS,
                            max_gap,
                        )?)
                {
                    update_evaluation_tx(&tx, &incident, None, None)?;
                    continue;
                }
                recovering.push((format!("recovery:{}", incident.fingerprint), incident));
            }
            let timers = recovering
                .iter()
                .map(|(key, _)| (key.as_str(), now))
                .collect();
            let starts = candidate_starts(&tx, &scope, &timers, now, max_gap)?;
            for (key, incident) in recovering {
                let duration = recovery_secs(&incident.kind);
                if now.saturating_sub(starts[&key]) < duration {
                    // Normal samples also count toward time below the critical
                    // threshold, even if the reading later returns to warning.
                    if critical_pressure(&incident)
                        && downgrade_ready(&tx, &incident, now, max_gap)?
                    {
                        tx.execute(
                            "UPDATE alert_incidents SET severity = 'warning' WHERE id = ?1",
                            [&incident.id],
                        )
                        .map_err(|e| {
                            AppError::Internal(format!("downgrade pressure incident: {e}"))
                        })?;
                    }
                    let state = if incident.kind == HELD { "verifying_recovery" } else { "recovering" };
                    update_evaluation_tx(&tx, &incident, Some(state), Some(duration / 60))?;
                    continue;
                }
                let mut details = serde_json::json!({ "reason": "condition_cleared" });
                if incident.kind == HELD {
                    details["share"] = serde_json::json!(incident.entity_id);
                }
                if let Some(recovered) = conditions.recovered_at.get(&incident.fingerprint)
                    && let Some(since) =
                        incident.trigger.as_ref().unwrap_or(&incident.details)["since"].as_i64()
                {
                    details["outageSecs"] = recovered.saturating_sub(since).max(0).into();
                }
                // The recovery notice names the task that is running again.
                if incident.kind == "router_task_stopped" {
                    details["name"] = incident.details["name"].clone();
                }
                if incident.kind == "llm_target_failing" {
                    // Named incidents only reach the timer after verifying every model.
                    details["allSucceeded"] = incident.named_targets().into();
                }
                let mut message = "Condition returned to normal";
                if incident.kind == CLIENT_ENTRY {
                    details["name"] = incident.details["name"].clone();
                    if !conditions.recovered_at.contains_key(&incident.fingerprint) {
                        details["reason"] = "watch_removed".into();
                        message = "Client offline or removed, tracking stopped";
                    }
                }
                if let Some(transition) = resolve_incident_tx(
                    &tx,
                    &incident,
                    None,
                    message,
                    details,
                    now,
                    &delivery_policy,
                )? {
                    *occupied.get_mut(&incident.kind).unwrap() -= 1;
                    transitions.push(transition);
                }
            }
            if occupied.get(crate::entry_health::KIND).is_some_and(|n| *n > 0) {
                pending.retain(|c| c.kind != CLIENT_ENTRY);
            }
            if !pending.is_empty() {
                let firing_gap = max_gap.max(CONDITION_CANDIDATE_MAX_GAP_SECS);
                if let Some((start, trigger)) = site {
                    llm::exclude_covered(
                        &tx,
                        &mut pending,
                        start,
                        trigger.as_ref(),
                        now,
                        firing_gap,
                    )?;
                }
                transitions.extend(open_ranked_tx(
                    &tx,
                    pending,
                    occupied,
                    now,
                    firing_gap,
                    &delivery_policy,
                )?);
            }
            // `<>` also drops timers dated in the future after a clock step back.
            tx.execute(
                "DELETE FROM alert_condition_candidates
                 WHERE scope = ?1 AND (last_seen_at <> ?2 OR fingerprint IN (
                    SELECT fingerprint FROM alert_incidents WHERE scope = ?1 AND resolved_at IS NULL
                 ))",
                params![scope, now],
            )
            .map_err(|error| {
                AppError::Internal(format!("prune stale alert candidates failed: {error}"))
            })?;

            tx.commit().map_err(|error| {
                AppError::Internal(format!("commit alert reconcile failed: {error}"))
            })?;
            Ok(transitions)
        })
        .await
        .map_err(|error| AppError::Internal(format!("alert reconcile task failed: {error}")))?
    }

    pub async fn ingest_signal(
        &self,
        signal: OperatorAlertSignal,
        delivery_policy: AlertDeliveryPolicy,
    ) -> Result<Option<AlertTransition>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| {
                    AppError::Internal(format!("begin alert signal ingest failed: {error}"))
                })?;
            let inserted = tx
                .execute(
                    "INSERT OR IGNORE INTO alert_source_events (
                        source_event_id, source_kind, received_at
                     ) VALUES (?1, ?2, ?3)",
                    params![signal.source_event_id, signal.kind, signal.occurred_at],
                )
                .map_err(|error| {
                    AppError::Internal(format!("dedupe alert source event failed: {error}"))
                })?;
            if inserted == 0 {
                tx.commit().map_err(|error| {
                    AppError::Internal(format!("commit duplicate alert signal failed: {error}"))
                })?;
                return Ok(None);
            }

            let transition = match signal.transition.as_str() {
                "firing" => observe_signal_tx(&tx, &signal, &delivery_policy)?,
                "resolved" => {
                    let incident =
                        load_active_incident_by_fingerprint_tx(&tx, &signal.fingerprint)?;
                    match incident {
                        Some(incident) => resolve_incident_tx(
                            &tx,
                            &incident,
                            Some(&signal.source_event_id),
                            &signal.message,
                            signal.details.clone(),
                            signal.occurred_at,
                            &delivery_policy,
                        )?,
                        None => None,
                    }
                }
                other => {
                    return Err(AppError::Internal(format!(
                        "unsupported alert signal transition: {other}"
                    )));
                }
            };
            tx.execute(
                "UPDATE alert_source_events
                 SET incident_id = ?2, transition_id = ?3, processed_at = ?4
                 WHERE source_event_id = ?1",
                params![
                    signal.source_event_id,
                    transition.as_ref().map(|value| value.incident_id.as_str()),
                    transition.as_ref().map(|value| value.id.as_str()),
                    signal.occurred_at,
                ],
            )
            .map_err(|error| {
                AppError::Internal(format!("complete alert source event failed: {error}"))
            })?;
            tx.commit().map_err(|error| {
                AppError::Internal(format!("commit alert signal ingest failed: {error}"))
            })?;
            Ok(transition)
        })
        .await
        .map_err(|error| AppError::Internal(format!("alert signal task failed: {error}")))?
    }

    pub(super) async fn close_settled(
        &self,
        app: &crate::store::AppStore,
        now: i64,
    ) -> Result<bool, AppError> {
        let store = self.clone();
        let main = app.conn.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let mut ready = Vec::new();
            let mut complete = true;
            // A dropped JoinHandle does not stop a blocking worker, so it must
            // never queue for the connection. Ride out ordinary contention,
            // with one short allowance for the whole pass.
            let give_up = std::time::Instant::now() + std::time::Duration::from_millis(500);
            for incident in load_active_incidents_for_scope_tx(&conn, "client")? {
                let done = match incident.close_rule() {
                    Rule::Manual | Rule::Signal => false,
                    Rule::Record => now.saturating_sub(incident.last_seen_at) >= 86_400,
                    rule => {
                        let Some(id) = incident.entity_id.as_deref().filter(|id| !id.trim().is_empty()) else {
                            continue;
                        };
                        let guard = loop {
                            match main.try_lock() {
                                Ok(guard) => break Some(guard),
                                Err(_) if std::time::Instant::now() < give_up => {
                                    std::thread::sleep(std::time::Duration::from_millis(2));
                                }
                                Err(_) => break None,
                            }
                        };
                        let Some(guard) = guard else {
                            complete = false;
                            continue;
                        };
                        // Hold the business connection for one query only.
                        let result = rule.check(&guard, id, now);
                        drop(guard);
                        result.unwrap_or_else(|error| {
                            tracing::warn!(%error, incident_id=%incident.id, "market alert check failed");
                            false
                        })
                    }
                };
                if done {
                    ready.push(incident);
                }
            }
            if !ready.is_empty() {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|e| AppError::Internal(format!("begin market alert closure: {e}")))?;
                for checked in ready {
                    close_if_unchanged_tx(&tx, &checked, now)?;
                }
                tx.commit().map_err(|e| AppError::Internal(format!("commit market alert closure: {e}")))?;
            }
            Ok(complete)
        }).await.map_err(|e| AppError::Internal(format!("market alert check task: {e}")))?
    }

    pub(super) async fn remind_signals(
        &self,
        now: i64,
        repeat_interval_secs: i64,
        policy: AlertDeliveryPolicy,
    ) -> Result<Vec<AlertTransition>, AppError> {
        use crate::notification_kinds::{NoticeLevel, alert_level};

        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| AppError::Internal(format!("begin alert reminders: {e}")))?;
            let active = load_active_incidents_for_scope_tx(&tx, "client")?;
            let mut groups = HashMap::new();
            for incident in &active {
                if incident.status != "firing"
                    || alert_level(&incident.kind, &incident.severity) != NoticeLevel::Action
                {
                    continue;
                }
                let (oldest, count) = groups.entry(&incident.kind).or_insert((incident, 0usize));
                *count += 1;
                if (incident.started_at, &incident.id) < (oldest.started_at, &oldest.id) {
                    *oldest = incident;
                }
            }

            let mut reminders = Vec::new();
            for (incident, count) in groups.into_values() {
                let last = latest_notification_transition_at_tx(&tx, &incident.id)?;
                let interval = reminder_interval_secs_tx(&tx, &incident.id, repeat_interval_secs)?;
                if now.saturating_sub(last) < interval {
                    continue;
                }
                // A previous representative may already be closed. Only reminders
                // from its kind count here, never another incident's first alert.
                let since: i64 = tx
                    .query_row(
                        "SELECT COALESCE(MAX(t.occurred_at), ?2)
                     FROM alert_transitions t JOIN alert_incidents i ON i.id = t.incident_id
                     WHERE i.kind = ?1 AND t.transition = 'reminder' AND t.occurred_at > ?2",
                        params![incident.kind, last],
                        |row| row.get(0),
                    )
                    .map_err(|e| AppError::Internal(format!("load last reminder by kind: {e}")))?;
                if now.saturating_sub(since) >= interval {
                    reminders.push(notify_active_tx(
                        &tx,
                        incident,
                        "reminder",
                        Some(count),
                        now,
                        &policy,
                    )?);
                }
            }
            tx.commit()
                .map_err(|e| AppError::Internal(format!("commit alert reminders: {e}")))?;
            Ok(reminders)
        })
        .await
        .map_err(|e| AppError::Internal(format!("alert reminder task: {e}")))?
    }

    pub async fn expire_silences(
        &self,
        now: i64,
        delivery_policy: AlertDeliveryPolicy,
    ) -> Result<Vec<AlertTransition>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| {
                    AppError::Internal(format!("begin silence expiry failed: {error}"))
                })?;
            let incidents = load_expired_silences_tx(&tx, now)?;
            let mut transitions = Vec::new();
            for incident in incidents {
                tx.execute(
                    "UPDATE alert_incidents
                     SET status = 'firing', silenced_at = NULL, silenced_until = NULL,
                         silenced_by = NULL, silence_note = NULL, last_transition_at = ?2
                     WHERE id = ?1 AND resolved_at IS NULL",
                    params![incident.id, now],
                )
                .map_err(|error| {
                    AppError::Internal(format!("expire incident silence failed: {error}"))
                })?;
                transitions.push(insert_transition_tx(
                    &tx,
                    &incident,
                    None,
                    "unsilenced",
                    "Silence expired while the condition is still firing",
                    incident.details.clone(),
                    None,
                    None,
                    now,
                    true,
                    &delivery_policy,
                )?);
            }
            tx.commit().map_err(|error| {
                AppError::Internal(format!("commit silence expiry failed: {error}"))
            })?;
            Ok(transitions)
        })
        .await
        .map_err(|error| AppError::Internal(format!("silence expiry task failed: {error}")))?
    }

    /// Uncapped, including acknowledged and silenced incidents. The payment
    /// worker merges signals still in the main database's transactional outbox.
    pub(crate) async fn open_payment_alerts(&self) -> Result<HashMap<String, String>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            let mut stmt = conn.prepare(
                "SELECT fingerprint,COALESCE(json_extract(details_json,'$.observedAt'),strftime('%Y-%m-%dT%H:%M:%S+00:00',started_at,'unixepoch')) FROM alert_incidents
                 WHERE resolved_at IS NULL AND (fingerprint GLOB 'market:payment_*'
                    OR fingerprint GLOB 'market:topup_reconcile_failing:payment_channel:*')"
            ).map_err(|e| AppError::Internal(format!("prepare payment alerts: {e}")))?;
            stmt.query_map([], |r| Ok((r.get(0)?,r.get(1)?))).and_then(|rows|rows.collect())
                .map_err(|e|AppError::Internal(format!("read payment alerts: {e}")))
        }).await.map_err(|e|AppError::Internal(format!("read open payment alerts failed: {e}")))?
    }

    pub(crate) async fn open_email_failure(&self) -> Result<Option<serde_json::Value>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn.transaction().map_err(|error| {
                AppError::Internal(format!("begin open email alert read failed: {error}"))
            })?;
            let open = load_active_incident_by_fingerprint_tx(
                &tx,
                "platform_email_failing:router:router",
            )?;
            Ok(open.map(|incident| incident.details))
        })
        .await
        .map_err(|error| AppError::Internal(format!("read open email alert failed: {error}")))?
    }

    pub async fn incident(&self, id: String) -> Result<Option<AlertIncident>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            let stored = load_incident_by_id_tx(&conn, &id)?;
            Ok(with_trigger_evidence(&conn, stored.into_iter().collect())?.pop())
        })
        .await
        .map_err(|e| AppError::Internal(format!("load focused incident: {e}")))?
    }

    pub async fn alert_trigger_evidence(
        &self,
        cutoffs: HashMap<String, i64>,
    ) -> Result<HashMap<String, serde_json::Value>, AppError> {
        let store = self.clone();
        spawn_blocking(move || trigger_evidence(&store.open()?, &cutoffs))
            .await
            .map_err(|e| AppError::Internal(format!("load historical alerts: {e}")))?
    }

    pub(super) async fn active_incidents(&self, limit: usize) -> Result<ActiveIncidents, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn.transaction().map_err(|e| AppError::Internal(format!("read active incidents: {e}")))?;
            let (firing_count, handled_count, first_handled_id) = tx.query_row(
                &format!("SELECT COUNT(*) FILTER (WHERE status = 'firing'),
                         COUNT(*) FILTER (WHERE status IN ('acknowledged','silenced')),
                         (SELECT id FROM alert_incidents WHERE resolved_at IS NULL
                          AND status IN ('acknowledged','silenced') ORDER BY {INCIDENT_ORDER} LIMIT 1)
                         FROM alert_incidents WHERE resolved_at IS NULL"),
                [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            ).map_err(|e| AppError::Internal(format!("count active incidents: {e}")))?;
            Ok(ActiveIncidents {
                incidents: load_incidents(&tx, limit, true)?,
                firing_count,
                handled_count,
                first_handled_id,
            })
        }).await.map_err(|e| AppError::Internal(format!("active incidents task failed: {e}")))?
    }

    pub async fn list_incidents(
        &self,
        limit: usize,
        active_only: bool,
    ) -> Result<Vec<AlertIncident>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            load_incidents(&conn, limit.clamp(1, 10_000), active_only)
        })
        .await
        .map_err(|error| AppError::Internal(format!("list alert incidents task failed: {error}")))?
    }

    pub async fn list_deliveries(&self, limit: usize) -> Result<Vec<AlertDelivery>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            load_deliveries(&conn, limit.clamp(1, 10_000))
        })
        .await
        .map_err(|error| {
            AppError::Internal(format!("list alert deliveries task failed: {error}"))
        })?
    }

    pub async fn overview_counts(&self) -> Result<AlertOverviewCounts, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            let (active, critical, resolved) = conn
                .query_row(
                    "SELECT
                        COALESCE(SUM(CASE WHEN resolved_at IS NULL THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN resolved_at IS NULL AND severity = 'critical' THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN resolved_at IS NOT NULL THEN 1 ELSE 0 END), 0)
                     FROM alert_incidents",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?.max(0) as u64,
                            row.get::<_, i64>(1)?.max(0) as u64,
                            row.get::<_, i64>(2)?.max(0) as u64,
                        ))
                    },
                )
                .map_err(|error| {
                    AppError::Internal(format!("count alert incidents failed: {error}"))
                })?;
            let failed_deliveries = conn
                .query_row(
                    "SELECT COUNT(*) FROM alert_deliveries
                     WHERE status IN ('retry', 'dead_letter', 'suppressed_disabled')",
                    [],
                    |row| Ok(row.get::<_, i64>(0)?.max(0) as u64),
                )
                .map_err(|error| {
                    AppError::Internal(format!("count failed alert deliveries failed: {error}"))
                })?;
            Ok(AlertOverviewCounts {
                active,
                critical,
                resolved,
                failed_deliveries,
            })
        })
        .await
        .map_err(|error| AppError::Internal(format!("alert count task failed: {error}")))?
    }

    pub async fn acknowledge(
        &self,
        incident_id: String,
        actor_email: String,
        note: Option<String>,
        now: i64,
    ) -> Result<AlertIncident, AppError> {
        self.change_incident_state(incident_id, actor_email, note, now, "acknowledged", None)
            .await
    }

    pub async fn close(
        &self,
        incident_id: String,
        actor_email: String,
        note: Option<String>,
        now: i64,
    ) -> Result<AlertIncident, AppError> {
        self.change_incident_state(incident_id, actor_email, note, now, "resolved", None)
            .await
    }

    pub async fn silence(
        &self,
        incident_id: String,
        actor_email: String,
        note: Option<String>,
        now: i64,
        duration_secs: i64,
    ) -> Result<AlertIncident, AppError> {
        if !(60..=30 * 86_400).contains(&duration_secs) {
            return Err(AppError::BadRequest(
                "silence duration must be between 60 seconds and 30 days".into(),
            ));
        }
        self.change_incident_state(
            incident_id,
            actor_email,
            note,
            now,
            "silenced",
            Some(now.saturating_add(duration_secs)),
        )
        .await
    }

    pub async fn resume(
        &self,
        incident_id: String,
        actor_email: String,
        note: Option<String>,
        now: i64,
        delivery_policy: AlertDeliveryPolicy,
    ) -> Result<AlertIncident, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| {
                    AppError::Internal(format!("begin alert resume failed: {error}"))
                })?;
            let incident = load_incident_by_id_tx(&tx, &incident_id)?
                .ok_or_else(|| AppError::NotFound("alert incident not found".into()))?;
            if incident.resolved_at.is_some() {
                return Err(AppError::Conflict(
                    "resolved incident cannot be resumed".into(),
                ));
            }
            reset_to_firing_tx(&tx, &incident_id, now)?;
            insert_transition_tx(
                &tx,
                &incident,
                None,
                "resumed",
                "Operator resumed notifications for this incident",
                incident.details.clone(),
                Some(&actor_email),
                note.as_deref(),
                now,
                true,
                &delivery_policy,
            )?;
            let updated = load_incident_by_id_tx(&tx, &incident_id)?
                .ok_or_else(|| AppError::Internal("resumed incident disappeared".into()))?;
            tx.commit().map_err(|error| {
                AppError::Internal(format!("commit alert resume failed: {error}"))
            })?;
            Ok(updated.into())
        })
        .await
        .map_err(|error| AppError::Internal(format!("alert resume task failed: {error}")))?
    }

    async fn change_incident_state(
        &self,
        incident_id: String,
        actor_email: String,
        note: Option<String>,
        now: i64,
        next_status: &'static str,
        silenced_until: Option<i64>,
    ) -> Result<AlertIncident, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| {
                    AppError::Internal(format!("begin alert state update failed: {error}"))
                })?;
            let incident = load_incident_by_id_tx(&tx, &incident_id)?
                .ok_or_else(|| AppError::NotFound("alert incident not found".into()))?;
            if incident.resolved_at.is_some() {
                return Err(AppError::Conflict("incident is already resolved".into()));
            }
            let normalized_note = note
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| value.chars().take(500).collect::<String>());
            match next_status {
                "resolved" => {
                    if !matches!(incident.close_rule(), Rule::Manual) {
                        return Err(AppError::Conflict("incident closes automatically".into()));
                    }
                    close_incident_tx(
                        &tx,
                        &incident,
                        now,
                        Some(&actor_email),
                        normalized_note.as_deref(),
                    )?;
                }
                "acknowledged" => {
                    tx.execute(
                        "UPDATE alert_incidents
                         SET status = 'acknowledged', acknowledged_at = ?2,
                             acknowledged_by = ?3, acknowledgement_note = ?4,
                             silenced_at = NULL, silenced_until = NULL,
                             silenced_by = NULL, silence_note = NULL,
                             last_transition_at = ?2
                         WHERE id = ?1",
                        params![incident_id, now, actor_email, normalized_note],
                    )
                    .map_err(|error| {
                        AppError::Internal(format!("acknowledge alert incident failed: {error}"))
                    })?;
                }
                "silenced" => {
                    tx.execute(
                        "UPDATE alert_incidents
                         SET status = 'silenced', silenced_at = ?2, silenced_until = ?3,
                             silenced_by = ?4, silence_note = ?5,
                             acknowledged_at = NULL, acknowledged_by = NULL,
                             acknowledgement_note = NULL, last_transition_at = ?2
                         WHERE id = ?1",
                        params![
                            incident_id,
                            now,
                            silenced_until,
                            actor_email,
                            normalized_note
                        ],
                    )
                    .map_err(|error| {
                        AppError::Internal(format!("silence alert incident failed: {error}"))
                    })?;
                }
                _ => return Err(AppError::Internal("invalid alert state update".into())),
            }
            if next_status != "resolved" {
                insert_transition_tx(
                    &tx,
                    &incident,
                    None,
                    next_status,
                    if next_status == "silenced" {
                        "Operator silenced this incident"
                    } else {
                        "Operator acknowledged this incident"
                    },
                    serde_json::json!({ "silencedUntil": silenced_until }),
                    Some(&actor_email),
                    normalized_note.as_deref(),
                    now,
                    false,
                    &AlertDeliveryPolicy::default(),
                )?;
            }
            let updated = load_incident_by_id_tx(&tx, &incident_id)?
                .ok_or_else(|| AppError::Internal("updated incident disappeared".into()))?;
            tx.commit().map_err(|error| {
                AppError::Internal(format!("commit alert state update failed: {error}"))
            })?;
            Ok(updated.into())
        })
        .await
        .map_err(|error| AppError::Internal(format!("alert state task failed: {error}")))?
    }

    pub async fn claim_delivery(
        &self,
        worker_id: String,
        now: i64,
        lease_secs: i64,
    ) -> Result<Option<AlertDeliveryClaim>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| {
                    AppError::Internal(format!("begin alert delivery claim failed: {error}"))
                })?;
            let delivery = tx
                .query_row(
                    "SELECT d.id, d.incident_id, d.transition_id, d.channel, d.payload_text, d.attempts,
                        COALESCE(i.kind,''), COALESCE(t.transition,''), COALESCE(i.entity_kind,''),
                        i.entity_id, COALESCE(t.details_json,'')
                     FROM alert_deliveries d
                     LEFT JOIN alert_incidents i ON i.id = d.incident_id
                     LEFT JOIN alert_transitions t ON t.id = d.transition_id
                     WHERE (
                         d.status IN ('pending', 'retry')
                         AND COALESCE(d.next_attempt_at, 0) <= ?1
                     ) OR (
                         d.status = 'claimed' AND COALESCE(d.claim_expires_at, 0) <= ?1
                     )
                     ORDER BY d.created_at, d.id
                     LIMIT 1",
                    params![now],
                    |row| {
                        let details: String = row.get(10)?;
                        let path = alert_path(
                            &row.get::<_, String>(1)?,
                            &row.get::<_, String>(6)?,
                            &row.get::<_, String>(7)?,
                            &row.get::<_, String>(8)?,
                            row.get::<_, Option<String>>(9)?.as_deref(),
                            &serde_json::from_str(&details).unwrap_or_default(),
                        );
                        Ok(AlertDeliveryClaim {
                            id: row.get(0)?,
                            incident_id: row.get(1)?,
                            transition_id: row.get(2)?,
                            channel: row.get(3)?,
                            payload_text: row.get(4)?,
                            path,
                            attempts: row.get::<_, i64>(5)?.max(0) as u32 + 1,
                        })
                    },
                )
                .optional()
                .map_err(|error| {
                    AppError::Internal(format!("select alert delivery failed: {error}"))
                })?;
            let Some(delivery) = delivery else {
                tx.commit().map_err(|error| {
                    AppError::Internal(format!("commit empty alert claim failed: {error}"))
                })?;
                return Ok(None);
            };
            let claimed = tx
                .execute(
                    "UPDATE alert_deliveries
                     SET status = 'claimed', attempts = ?2, claimed_by = ?3,
                         claim_expires_at = ?4, updated_at = ?5
                     WHERE id = ?1 AND (
                         (status IN ('pending', 'retry') AND COALESCE(next_attempt_at, 0) <= ?5)
                         OR (status = 'claimed' AND COALESCE(claim_expires_at, 0) <= ?5)
                     )",
                    params![
                        delivery.id,
                        delivery.attempts,
                        worker_id,
                        now.saturating_add(lease_secs.max(1)),
                        now
                    ],
                )
                .map_err(|error| {
                    AppError::Internal(format!("claim alert delivery failed: {error}"))
                })?;
            tx.commit().map_err(|error| {
                AppError::Internal(format!("commit alert delivery claim failed: {error}"))
            })?;
            Ok((claimed == 1).then_some(delivery))
        })
        .await
        .map_err(|error| AppError::Internal(format!("alert delivery claim task failed: {error}")))?
    }

    pub async fn finish_delivery(
        &self,
        delivery: AlertDeliveryClaim,
        result: AlertDeliveryResult,
        now: i64,
    ) -> Result<(), AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let mut conn = store.open()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| {
                    AppError::Internal(format!("begin alert delivery finish failed: {error}"))
                })?;
            let (
                status,
                provider_message_id,
                next_attempt_at,
                last_error,
                failure_code,
                failure_hint,
                failure_details,
                http_status,
            ) = match &result {
                AlertDeliveryResult::Sent {
                    provider_message_id,
                    http_status,
                } => (
                    "sent",
                    provider_message_id.clone(),
                    None,
                    None,
                    None,
                    None,
                    None,
                    *http_status,
                ),
                AlertDeliveryResult::Retry {
                    error,
                    failure_code,
                    failure_hint,
                    failure_details,
                    next_attempt_at,
                    http_status,
                } => (
                    "retry",
                    None,
                    Some(*next_attempt_at),
                    Some(error.clone()),
                    failure_code.clone(),
                    failure_hint.clone(),
                    failure_details.clone(),
                    *http_status,
                ),
                AlertDeliveryResult::DeadLetter {
                    error,
                    failure_code,
                    failure_hint,
                    failure_details,
                    http_status,
                } => (
                    "dead_letter",
                    None,
                    None,
                    Some(error.clone()),
                    failure_code.clone(),
                    failure_hint.clone(),
                    failure_details.clone(),
                    *http_status,
                ),
                AlertDeliveryResult::Suppressed { reason } => (
                    "suppressed_disabled",
                    None,
                    None,
                    Some(reason.clone()),
                    None,
                    None,
                    None,
                    None,
                ),
            };
            let updated = tx
                .execute(
                    "UPDATE alert_deliveries
                 SET status = ?2, provider_message_id = ?3, next_attempt_at = ?4,
                     last_error = ?5, claimed_by = NULL, claim_expires_at = NULL,
                     sent_at = CASE WHEN ?2 = 'sent' THEN ?6 ELSE sent_at END,
                     updated_at = ?6
                 WHERE id = ?1 AND status = 'claimed' AND attempts = ?7",
                    params![
                        delivery.id,
                        status,
                        provider_message_id,
                        next_attempt_at,
                        last_error,
                        now,
                        delivery.attempts,
                    ],
                )
                .map_err(|error| {
                    AppError::Internal(format!("finish alert delivery failed: {error}"))
                })?;
            if updated == 0 {
                tx.commit().map_err(|error| {
                    AppError::Internal(format!("commit stale alert finish failed: {error}"))
                })?;
                return Ok(());
            }
            tx.execute(
                "INSERT INTO alert_delivery_attempts (
                    id, delivery_id, attempt_number, status, http_status,
                    provider_message_id, error_message, failure_code, failure_hint,
                    failure_details_json, attempted_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    Uuid::new_v4().to_string(),
                    delivery.id,
                    delivery.attempts,
                    status,
                    http_status,
                    provider_message_id,
                    last_error,
                    failure_code,
                    failure_hint,
                    failure_details.and_then(|value| serde_json::to_string(&value).ok()),
                    now
                ],
            )
            .map_err(|error| {
                AppError::Internal(format!("record alert delivery attempt failed: {error}"))
            })?;
            tx.commit().map_err(|error| {
                AppError::Internal(format!("commit alert delivery finish failed: {error}"))
            })?;
            Ok(())
        })
        .await
        .map_err(|error| {
            AppError::Internal(format!("alert delivery finish task failed: {error}"))
        })?
    }

    pub async fn retry_delivery(&self, delivery_id: String, now: i64) -> Result<(), AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            let updated = conn
                .execute(
                    "UPDATE alert_deliveries
                     SET status = 'pending', next_attempt_at = ?2, last_error = NULL,
                         claimed_by = NULL, claim_expires_at = NULL, updated_at = ?2
                     WHERE id = ?1 AND status IN (
                         'retry', 'dead_letter', 'suppressed_disabled'
                     )",
                    params![delivery_id, now],
                )
                .map_err(|error| {
                    AppError::Internal(format!("retry alert delivery failed: {error}"))
                })?;
            if updated == 0 {
                return Err(AppError::Conflict(
                    "only failed or suppressed alert deliveries can be retried".into(),
                ));
            }
            Ok(())
        })
        .await
        .map_err(|error| AppError::Internal(format!("alert retry task failed: {error}")))?
    }

    pub async fn suppress_disabled_deliveries(
        &self,
        enabled_channels: HashSet<String>,
        now: i64,
    ) -> Result<u64, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            let mut statement = conn
                .prepare(
                    "SELECT id, channel FROM alert_deliveries
                     WHERE status IN ('pending', 'retry')",
                )
                .map_err(|error| {
                    AppError::Internal(format!("prepare disabled alert deliveries failed: {error}"))
                })?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|error| {
                    AppError::Internal(format!("query disabled alert deliveries failed: {error}"))
                })?;
            let mut ids = Vec::new();
            for row in rows {
                let (id, channel) = row.map_err(|error| {
                    AppError::Internal(format!("read disabled alert delivery failed: {error}"))
                })?;
                if !enabled_channels.contains(&channel) {
                    ids.push(id);
                }
            }
            drop(statement);
            let mut updated = 0_u64;
            for id in ids {
                updated += conn
                    .execute(
                        "UPDATE alert_deliveries
                         SET status = 'suppressed_disabled',
                             last_error = 'channel disabled before delivery', updated_at = ?2
                         WHERE id = ?1 AND status IN ('pending', 'retry')",
                        params![id, now],
                    )
                    .map_err(|error| {
                        AppError::Internal(format!("suppress alert delivery failed: {error}"))
                    })? as u64;
            }
            Ok(updated)
        })
        .await
        .map_err(|error| AppError::Internal(format!("suppress alert task failed: {error}")))?
    }

    pub async fn channel_activity(
        &self,
    ) -> Result<HashMap<String, AlertChannelActivity>, AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            let mut statement = conn
                .prepare(
                    "SELECT channel, attempted_at, success_at, error_message,
                            failure_code, failure_hint, failure_details_json
                     FROM (
                         SELECT d.channel AS channel, a.attempted_at AS attempted_at,
                                CASE WHEN a.status = 'sent' THEN a.attempted_at END AS success_at,
                                CASE WHEN a.status = 'sent' THEN NULL ELSE a.error_message END AS error_message,
                                CASE WHEN a.status = 'sent' THEN NULL ELSE a.failure_code END AS failure_code,
                                CASE WHEN a.status = 'sent' THEN NULL ELSE a.failure_hint END AS failure_hint,
                                CASE WHEN a.status = 'sent' THEN NULL ELSE a.failure_details_json END AS failure_details_json,
                                a.id AS activity_id
                         FROM alert_delivery_attempts a
                         INNER JOIN alert_deliveries d ON d.id = a.delivery_id
                         UNION ALL
                         SELECT channel, tested_at,
                                CASE WHEN status = 'success' THEN tested_at END,
                                CASE WHEN status = 'success' THEN NULL ELSE error_message END,
                                CASE WHEN status = 'success' THEN NULL ELSE failure_code END,
                                CASE WHEN status = 'success' THEN NULL ELSE failure_hint END,
                                CASE WHEN status = 'success' THEN NULL ELSE failure_details_json END,
                                id
                         FROM alert_channel_checks
                     )
                     ORDER BY attempted_at, activity_id",
                )
                .map_err(|error| {
                    AppError::Internal(format!("prepare alert channel activity failed: {error}"))
                })?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                    ))
                })
                .map_err(|error| {
                    AppError::Internal(format!("query alert channel activity failed: {error}"))
                })?;
            let mut activity: HashMap<String, AlertChannelActivity> = HashMap::new();
            for row in rows {
                let (
                    channel,
                    attempted_at,
                    success_at,
                    error_message,
                    failure_code,
                    failure_hint,
                    failure_details_json,
                ) = row.map_err(|error| {
                    AppError::Internal(format!("read alert channel activity failed: {error}"))
                })?;
                let entry = activity.entry(channel).or_default();
                entry.last_attempt_at = Some(attempted_at);
                if let Some(success_at) = success_at {
                    entry.last_success_at = Some(
                        entry
                            .last_success_at
                            .map_or(success_at, |current| current.max(success_at)),
                    );
                }
                entry.last_error = error_message;
                entry.failure_code = failure_code;
                entry.failure_hint = failure_hint;
                entry.failure_details = failure_details_json
                    .as_deref()
                    .and_then(|value| serde_json::from_str(value).ok());
            }
            Ok(activity)
        })
        .await
        .map_err(|error| AppError::Internal(format!("alert channel task failed: {error}")))?
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_channel_test(
        &self,
        channel: String,
        success: bool,
        provider_message_id: Option<String>,
        http_status: Option<u16>,
        error_message: Option<String>,
        failure_code: Option<String>,
        failure_hint: Option<String>,
        failure_details: Option<serde_json::Value>,
        tested_at: i64,
    ) -> Result<(), AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            conn.execute(
                "INSERT INTO alert_channel_checks (
                    id, channel, status, http_status, provider_message_id,
                    error_message, failure_code, failure_hint, failure_details_json,
                    tested_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    Uuid::new_v4().to_string(),
                    channel,
                    if success { "success" } else { "failed" },
                    http_status.map(i64::from),
                    provider_message_id,
                    error_message,
                    failure_code,
                    failure_hint,
                    failure_details.and_then(|value| serde_json::to_string(&value).ok()),
                    tested_at,
                ],
            )
            .map_err(|error| {
                AppError::Internal(format!("record alert channel test failed: {error}"))
            })?;
            Ok(())
        })
        .await
        .map_err(|error| AppError::Internal(format!("alert channel test task failed: {error}")))?
    }

    pub async fn prune(&self, now: i64, retention_days: u32) -> Result<(), AppError> {
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            let cutoff = now.saturating_sub(i64::from(retention_days.max(1)) * 86_400);
            conn.execute(
                "DELETE FROM alert_incidents
                 WHERE resolved_at IS NOT NULL AND resolved_at < ?1",
                params![cutoff],
            )
            .map_err(|error| {
                AppError::Internal(format!("prune resolved alert incidents failed: {error}"))
            })?;
            conn.execute(
                "DELETE FROM alert_source_events
                 WHERE processed_at IS NOT NULL AND processed_at < ?1",
                params![cutoff],
            )
            .map_err(|error| {
                AppError::Internal(format!("prune alert source events failed: {error}"))
            })?;
            conn.execute(
                "DELETE FROM alert_channel_checks WHERE tested_at < ?1",
                params![cutoff],
            )
            .map_err(|error| {
                AppError::Internal(format!("prune alert channel checks failed: {error}"))
            })?;
            Ok(())
        })
        .await
        .map_err(|error| AppError::Internal(format!("alert prune task failed: {error}")))?
    }
}

#[derive(Debug, Clone)]
pub enum AlertDeliveryResult {
    Sent {
        provider_message_id: Option<String>,
        http_status: Option<u16>,
    },
    Retry {
        error: String,
        failure_code: Option<String>,
        failure_hint: Option<String>,
        failure_details: Option<serde_json::Value>,
        next_attempt_at: i64,
        http_status: Option<u16>,
    },
    DeadLetter {
        error: String,
        failure_code: Option<String>,
        failure_hint: Option<String>,
        failure_details: Option<serde_json::Value>,
        http_status: Option<u16>,
    },
    Suppressed {
        reason: String,
    },
}

fn init_alert_db(conn: &Connection) -> Result<(), AppError> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS alert_incidents (
            id TEXT PRIMARY KEY,
            fingerprint TEXT NOT NULL,
            scope TEXT NOT NULL,
            kind TEXT NOT NULL,
            entity_kind TEXT NOT NULL,
            entity_id TEXT,
            severity TEXT NOT NULL CHECK (severity IN ('info', 'warning', 'critical')),
            status TEXT NOT NULL CHECK (status IN ('firing', 'acknowledged', 'silenced', 'resolved')),
            title TEXT NOT NULL,
            message TEXT NOT NULL,
            details_json TEXT NOT NULL DEFAULT '{}',
            occurrence_count INTEGER NOT NULL DEFAULT 1,
            started_at INTEGER NOT NULL,
            last_seen_at INTEGER NOT NULL,
            last_transition_at INTEGER NOT NULL,
            resolved_at INTEGER,
            acknowledged_at INTEGER,
            acknowledged_by TEXT,
            acknowledgement_note TEXT,
            silenced_at INTEGER,
            silenced_until INTEGER,
            silenced_by TEXT,
            silence_note TEXT
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_alert_incidents_active_fingerprint
            ON alert_incidents(fingerprint) WHERE resolved_at IS NULL;
        CREATE INDEX IF NOT EXISTS idx_alert_incidents_status_seen
            ON alert_incidents(status, last_seen_at DESC);

        CREATE TABLE IF NOT EXISTS alert_condition_candidates (
            fingerprint TEXT PRIMARY KEY,
            scope TEXT NOT NULL,
            first_seen_at INTEGER NOT NULL,
            last_seen_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_alert_condition_candidates_scope_seen
            ON alert_condition_candidates(scope, last_seen_at);

        CREATE TABLE IF NOT EXISTS alert_transitions (
            id TEXT PRIMARY KEY,
            incident_id TEXT NOT NULL,
            source_event_id TEXT UNIQUE,
            transition TEXT NOT NULL,
            severity TEXT NOT NULL,
            message TEXT NOT NULL,
            details_json TEXT NOT NULL DEFAULT '{}',
            actor_email TEXT,
            note TEXT,
            occurred_at INTEGER NOT NULL,
            FOREIGN KEY (incident_id) REFERENCES alert_incidents(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_alert_transitions_time ON alert_transitions(occurred_at);
        CREATE INDEX IF NOT EXISTS idx_alert_transitions_incident_time
            ON alert_transitions(incident_id, occurred_at DESC);

        CREATE TABLE IF NOT EXISTS alert_deliveries (
            id TEXT PRIMARY KEY,
            incident_id TEXT NOT NULL,
            transition_id TEXT NOT NULL,
            channel TEXT NOT NULL CHECK (
                length(channel) BETWEEN 1 AND 64
                AND channel = lower(channel)
                AND channel NOT GLOB '*[^a-z0-9_-]*'
            ),
            status TEXT NOT NULL CHECK (status IN (
                'pending', 'claimed', 'retry', 'sent', 'dead_letter',
                'suppressed_disabled', 'superseded'
            )),
            payload_text TEXT NOT NULL,
            attempts INTEGER NOT NULL DEFAULT 0,
            provider_message_id TEXT,
            next_attempt_at INTEGER,
            claimed_by TEXT,
            claim_expires_at INTEGER,
            last_error TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            sent_at INTEGER,
            UNIQUE (transition_id, channel),
            FOREIGN KEY (incident_id) REFERENCES alert_incidents(id) ON DELETE CASCADE,
            FOREIGN KEY (transition_id) REFERENCES alert_transitions(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_alert_deliveries_pending
            ON alert_deliveries(status, next_attempt_at, created_at);

        CREATE TABLE IF NOT EXISTS alert_delivery_attempts (
            id TEXT PRIMARY KEY,
            delivery_id TEXT NOT NULL,
            attempt_number INTEGER NOT NULL,
            status TEXT NOT NULL,
            http_status INTEGER,
            provider_message_id TEXT,
            error_message TEXT,
            failure_code TEXT,
            failure_hint TEXT,
            failure_details_json TEXT,
            attempted_at INTEGER NOT NULL,
            FOREIGN KEY (delivery_id) REFERENCES alert_deliveries(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_alert_delivery_attempts_delivery
            ON alert_delivery_attempts(delivery_id, attempted_at DESC);
        CREATE UNIQUE INDEX IF NOT EXISTS idx_alert_delivery_attempts_number
            ON alert_delivery_attempts(delivery_id, attempt_number);

        CREATE TABLE IF NOT EXISTS alert_channel_checks (
            id TEXT PRIMARY KEY,
            channel TEXT NOT NULL CHECK (
                length(channel) BETWEEN 1 AND 64
                AND channel = lower(channel)
                AND channel NOT GLOB '*[^a-z0-9_-]*'
            ),
            status TEXT NOT NULL CHECK (status IN ('success', 'failed')),
            http_status INTEGER,
            provider_message_id TEXT,
            error_message TEXT,
            failure_code TEXT,
            failure_hint TEXT,
            failure_details_json TEXT,
            tested_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_alert_channel_checks_channel_time
            ON alert_channel_checks(channel, tested_at DESC);

        CREATE TABLE IF NOT EXISTS alert_source_events (
            source_event_id TEXT PRIMARY KEY,
            source_kind TEXT NOT NULL,
            received_at INTEGER NOT NULL,
            incident_id TEXT,
            transition_id TEXT,
            processed_at INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_alert_source_events_processed
            ON alert_source_events(processed_at);
        ",
    )
    .map_err(|error| AppError::Internal(format!("init alert database failed: {error}")))?;
    for (table, column, definition) in [
        ("alert_incidents", "last_resolved_at", "INTEGER"),
        ("alert_transitions", "in_app_synced_at", "INTEGER"),
        ("alert_delivery_attempts", "failure_code", "TEXT"),
        ("alert_delivery_attempts", "failure_hint", "TEXT"),
        ("alert_delivery_attempts", "failure_details_json", "TEXT"),
        ("alert_channel_checks", "failure_code", "TEXT"),
        ("alert_channel_checks", "failure_hint", "TEXT"),
        ("alert_channel_checks", "failure_details_json", "TEXT"),
    ] {
        ensure_alert_column(conn, table, column, definition)?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_alert_transitions_in_app_v2
        ON alert_transitions(in_app_synced_at) WHERE in_app_synced_at IS NULL
        AND transition IN ('firing', 'escalated', 'resolved', 'reopened');
        DROP INDEX IF EXISTS idx_alert_transitions_in_app;",
    )
    .map_err(|error| AppError::Internal(format!("index in-app alerts failed: {error}")))?;
    // Older flap suppression reopened incidents without exporting the new
    // state. Append only the missing in-app event, leaving deliveries intact.
    conn.execute(
        "INSERT INTO alert_transitions
            (id, incident_id, transition, severity, message, details_json, occurred_at)
         SELECT lower(hex(randomblob(16))), i.id, 'reopened', i.severity, i.message,
                i.details_json, i.last_transition_at
         FROM alert_incidents i
         WHERE i.resolved_at IS NULL AND i.scope IN ('metrics', 'clock')
           AND (SELECT t.transition FROM alert_transitions t WHERE t.incident_id = i.id
                AND t.transition IN ('firing', 'escalated', 'resolved', 'reopened')
                ORDER BY t.rowid DESC LIMIT 1) = 'resolved'",
        [],
    )
    .map_err(|error| AppError::Internal(format!("repair in-app alert state failed: {error}")))?;
    Ok(())
}

fn ensure_alert_column(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<(), AppError> {
    let mut statement = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|error| {
            AppError::Internal(format!("inspect alert table {table} failed: {error}"))
        })?;
    let mut rows = statement.query([]).map_err(|error| {
        AppError::Internal(format!("read alert table {table} columns failed: {error}"))
    })?;
    let mut exists = false;
    while let Some(row) = rows.next().map_err(|error| {
        AppError::Internal(format!(
            "iterate alert table {table} columns failed: {error}"
        ))
    })? {
        if row.get::<_, String>(1).map_err(|error| {
            AppError::Internal(format!("read alert table {table} column failed: {error}"))
        })? == column
        {
            exists = true;
            break;
        }
    }
    drop(rows);
    drop(statement);
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )
        .map_err(|error| {
            AppError::Internal(format!("add alert table {table}.{column} failed: {error}"))
        })?;
    }
    Ok(())
}

/// Non-observed candidates are deleted by the surrounding scope transaction.
/// Checking the sample gap also breaks continuity across process downtime.
fn candidate_starts(
    tx: &Transaction<'_>,
    scope: &str,
    candidates: &HashMap<impl serde::Serialize, i64>,
    now: i64,
    max_gap: i64,
) -> Result<HashMap<String, i64>, AppError> {
    if candidates.is_empty() {
        return Ok(HashMap::new());
    }
    let error = |e| AppError::Internal(format!("observe alert condition duration: {e}"));
    let mut stmt = tx
        .prepare(
            "INSERT INTO alert_condition_candidates(fingerprint,scope,first_seen_at,last_seen_at)
         SELECT key, ?2, value, ?3 FROM json_each(?1) WHERE true
         ON CONFLICT(fingerprint) DO UPDATE SET
         first_seen_at=CASE WHEN ?3-last_seen_at BETWEEN 0 AND ?4
                            THEN first_seen_at ELSE excluded.first_seen_at END,
         last_seen_at=?3 RETURNING fingerprint, first_seen_at",
        )
        .map_err(error)?;
    stmt.query_map(
        params![
            serde_json::json!(candidates).to_string(),
            scope,
            now,
            max_gap
        ],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .map_err(error)?
    .collect::<rusqlite::Result<_>>()
    .map_err(error)
}

fn sustained(
    tx: &Transaction<'_>,
    scope: &str,
    key: &str,
    now: i64,
    duration: i64,
    max_gap: i64,
) -> Result<bool, AppError> {
    let starts = candidate_starts(tx, scope, &HashMap::from([(key, now)]), now, max_gap)?;
    Ok(now.saturating_sub(starts[key]) >= duration)
}

/// Time every eligible candidate, including those waiting for a slot. Existing
/// incidents have already been observed or resolved and never compete here.
fn open_ranked_tx(
    tx: &Transaction<'_>,
    mut pending: Vec<AlertCondition>,
    mut occupied: HashMap<String, usize>,
    now: i64,
    max_gap: i64,
    policy: &AlertDeliveryPolicy,
) -> Result<Vec<AlertTransition>, AppError> {
    const LIMIT: usize = 5;
    let timers = pending
        .iter()
        .filter(|c| c.kind != CLIENT_ENTRY)
        .map(|c| (c.fingerprint.as_str(), now))
        .collect();
    let starts = candidate_starts(tx, "metrics", &timers, now, max_gap)?;
    pending.sort_by_key(|c| {
        std::cmp::Reverse(
            c.details["failed"]
                .as_u64()
                .or_else(|| c.details["held"].as_u64())
                .or_else(|| c.details["refused"].as_u64())
                .or_else(|| c.details["failedSecs"].as_u64())
                .unwrap_or(0),
        )
    });
    let mut opened = Vec::new();
    for condition in pending {
        let count = occupied.entry(condition.kind.clone()).or_default();
        if *count < LIMIT
            && (condition.kind == CLIENT_ENTRY
                || now.saturating_sub(starts[&condition.fingerprint])
                    >= CONDITION_FIRING_GRACE_SECS)
        {
            opened.push(create_incident_tx(tx, &condition, None, now, policy)?);
            *count += 1;
        }
    }
    Ok(opened)
}

fn recovery_secs(kind: &str) -> i64 {
    // The producer already confirmed recovery.
    if matches!(
        kind,
        "platform_email_failing"
            | CLIENT_ENTRY
            | crate::entry_health::KIND
            | PEER_KIND
            | crate::database_watch::KIND
    ) {
        return 0;
    }
    match crate::notification_kinds::flap_suppress_secs_for(kind) {
        0 => CONDITION_RECOVERY_GRACE_SECS,
        seconds => seconds,
    }
}

fn update_evaluation_tx(
    tx: &Transaction<'_>,
    incident: &StoredIncident,
    evaluation: Option<&str>,
    minutes: Option<i64>,
) -> Result<(), AppError> {
    if incident.details["evaluation"].as_str() == evaluation
        && incident.details["recoveryMinutes"].as_i64() == minutes
    {
        return Ok(());
    }
    let mut details = incident.details.clone();
    if let Some(fields) = details.as_object_mut() {
        fields.remove("evaluation");
        fields.remove("recoveryMinutes");
    }
    if let Some(state) = evaluation {
        details["evaluation"] = state.into();
    }
    if let Some(minutes) = minutes {
        details["recoveryMinutes"] = minutes.into();
    }
    tx.execute(
        "UPDATE alert_incidents SET details_json = ?2 WHERE id = ?1",
        params![incident.id, details.to_string()],
    )
    .map_err(|e| AppError::Internal(format!("update alert evaluation: {e}")))?;
    Ok(())
}

fn critical_pressure(incident: &StoredIncident) -> bool {
    incident.severity == "critical"
        && matches!(
            incident.kind.as_str(),
            "host_disk_pressure" | "host_memory_pressure" | "fd_pressure"
        )
}

fn downgrade_ready(
    tx: &Transaction<'_>,
    incident: &StoredIncident,
    now: i64,
    max_gap: i64,
) -> Result<bool, AppError> {
    sustained(
        tx,
        &incident.scope,
        &format!("downgrade:{}", incident.fingerprint),
        now,
        recovery_secs(&incident.kind),
        max_gap,
    )
}

fn reset_to_firing_tx(tx: &Transaction<'_>, incident_id: &str, now: i64) -> Result<(), AppError> {
    tx.execute(
        "UPDATE alert_incidents
         SET status = 'firing', acknowledged_at = NULL, acknowledged_by = NULL,
             acknowledgement_note = NULL, silenced_at = NULL, silenced_until = NULL,
             silenced_by = NULL, silence_note = NULL, last_transition_at = ?2
         WHERE id = ?1",
        params![incident_id, now],
    )
    .map_err(|error| AppError::Internal(format!("resume alert incident failed: {error}")))?;
    Ok(())
}

fn update_observation_tx(
    tx: &Transaction<'_>,
    incident: &mut StoredIncident,
    condition: AlertCondition,
    now: i64,
    silence_expired: bool,
) -> Result<bool, AppError> {
    let escalated = severity_rank(&condition.severity) > severity_rank(&incident.severity);
    if escalated || silence_expired {
        reset_to_firing_tx(tx, &incident.id, now)?;
        incident.status = "firing".into();
    }
    tx.execute(
        "UPDATE alert_incidents
         SET severity = ?2, title = ?3, message = ?4, details_json = ?5,
             occurrence_count = coalesce(?7, occurrence_count + 1), last_seen_at = ?6
         WHERE id = ?1",
        params![
            incident.id,
            condition.severity,
            condition.title,
            condition.message,
            condition.details.to_string(),
            now,
            presence_count(&condition),
        ],
    )
    .map_err(|error| AppError::Internal(format!("update active alert incident failed: {error}")))?;

    incident.occurrence_count =
        presence_count(&condition).unwrap_or_else(|| incident.occurrence_count.saturating_add(1));
    incident.severity = condition.severity;
    incident.title = condition.title;
    incident.message = condition.message;
    incident.details = condition.details;
    incident.last_seen_at = now;
    Ok(escalated)
}

fn observe_condition_tx(
    tx: &Transaction<'_>,
    active: Option<StoredIncident>,
    mut condition: AlertCondition,
    now: i64,
    max_gap: i64,
    repeat_interval_secs: i64,
    policy: &AlertDeliveryPolicy,
) -> Result<Option<AlertTransition>, AppError> {
    // An overloaded host samples late. Firing tolerates that; only recovery
    // needs the strict gap, or memory exhaustion would silence its own alert.
    let firing_gap = max_gap.max(CONDITION_CANDIDATE_MAX_GAP_SECS);
    // Time above warning and time above critical independently. A first
    // critical sample can complete the warning window, but cannot page.
    if matches!(
        condition.kind.as_str(),
        "host_disk_pressure" | "host_memory_pressure"
    ) && condition.severity == "critical"
        && !active.as_ref().is_some_and(critical_pressure)
        && !sustained(
            tx,
            &condition.scope,
            &format!("critical:{}", condition.fingerprint),
            now,
            CONDITION_FIRING_GRACE_SECS,
            firing_gap,
        )?
    {
        condition.severity = "warning".into();
    }
    let mut condition_severity = crate::notification_kinds::severity_for_level(
        crate::notification_kinds::alert_level(&condition.kind, &condition.severity),
    );
    let Some(mut incident) = active else {
        if condition_severity != "critical"
            && condition.fingerprint != llm::FINGERPRINT
            && !sustained(
                tx,
                &condition.scope,
                &condition.fingerprint,
                now,
                CONDITION_FIRING_GRACE_SECS,
                firing_gap,
            )?
        {
            return Ok(None);
        }
        tx.execute(
            "DELETE FROM alert_condition_candidates WHERE fingerprint = ?1",
            params![condition.fingerprint],
        )
        .map_err(|error| AppError::Internal(format!("promote alert candidate failed: {error}")))?;
        // Only LLM service failures fold a re-fire into a resolved incident.
        if condition.fingerprint == llm::FINGERPRINT {
            let flap_window = crate::notification_kinds::flap_suppress_secs_for(&condition.kind);
            let recent: Option<(String, i64, String)> = tx
                .query_row(
                    "SELECT id, COALESCE(last_resolved_at, resolved_at), severity FROM alert_incidents
                     WHERE fingerprint = ?1 AND resolved_at IS NOT NULL
                     ORDER BY resolved_at DESC LIMIT 1",
                    params![condition.fingerprint],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(|error| {
                    AppError::Internal(format!("read recent alert incident failed: {error}"))
                })?;
            if let Some((incident_id, last_resolved_at, prior_severity)) = recent
                && now.saturating_sub(last_resolved_at) < flap_window
            {
                let reopened = reopen_incident_tx(tx, &incident_id, &condition, now)?;
                let upgraded = severity_rank(condition_severity) > severity_rank(&prior_severity);
                return insert_transition_tx(
                    tx,
                    &reopened,
                    None,
                    if upgraded { "escalated" } else { "reopened" },
                    &condition.message,
                    condition.details,
                    None,
                    None,
                    now,
                    upgraded,
                    policy,
                )
                .map(Some);
            }
        }
        return create_incident_tx(tx, &condition, None, now, policy).map(Some);
    };

    // A restart can reset the in-memory streak during the same outage.
    if condition.kind == crate::database_watch::KIND {
        // The original holder (or queue head) cannot be reconstructed later.
        condition.details = incident
            .trigger
            .as_ref()
            .unwrap_or(&incident.details)
            .clone();
    } else if matches!(
        condition.kind.as_str(),
        crate::entry_health::KIND | PEER_KIND
    ) {
        condition.details["since"] = incident.details["since"].clone();
    }
    if condition_severity == "warning"
        && critical_pressure(&incident)
        && !downgrade_ready(tx, &incident, now, max_gap)?
    {
        condition_severity = "critical";
    }
    let silence_expired =
        incident.status == "silenced" && incident.silenced_until.is_some_and(|until| until <= now);
    condition.severity = condition_severity.into();
    let escalated = update_observation_tx(tx, &mut incident, condition, now, silence_expired)?;

    let transition_kind = if escalated {
        Some("escalated")
    } else if silence_expired {
        Some("unsilenced")
    } else if incident.status == "firing"
        && incident.severity == "critical"
        && now.saturating_sub(latest_notification_transition_at_tx(tx, &incident.id)?)
            >= reminder_interval_secs_tx(tx, &incident.id, repeat_interval_secs)?
    {
        Some("reminder")
    } else {
        None
    };
    let Some(transition_kind) = transition_kind else {
        return Ok(None);
    };
    notify_active_tx(tx, &incident, transition_kind, None, now, policy).map(Some)
}

fn notify_active_tx(
    tx: &Transaction<'_>,
    incident: &StoredIncident,
    transition_kind: &str,
    open_count: Option<usize>,
    now: i64,
    policy: &AlertDeliveryPolicy,
) -> Result<AlertTransition, AppError> {
    let mut details = incident.details.clone();
    if transition_kind == "reminder" {
        details = with_duration(details, incident.started_at, now);
        if let Some(count) = open_count {
            details["openCount"] = count.into();
        }
    }
    tx.execute(
        "UPDATE alert_incidents SET last_transition_at = ?2 WHERE id = ?1",
        params![incident.id, now],
    )
    .map_err(|error| AppError::Internal(format!("touch alert transition time failed: {error}")))?;
    insert_transition_tx(
        tx,
        incident,
        None,
        transition_kind,
        &incident.message,
        details,
        None,
        None,
        now,
        true,
        policy,
    )
}

fn reminder_interval_secs_tx(
    tx: &Transaction<'_>,
    incident_id: &str,
    base_interval_secs: i64,
) -> Result<i64, AppError> {
    let reminders = tx
        .query_row(
            "SELECT COUNT(*) FROM alert_transitions
             WHERE incident_id = ?1 AND transition = 'reminder'",
            params![incident_id],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|error| AppError::Internal(format!("count alert reminders failed: {error}")))?;
    let multiplier = 1_i64 << reminders.clamp(0, 10);
    Ok(base_interval_secs
        .max(60)
        .saturating_mul(multiplier)
        .min(MAX_REMINDER_INTERVAL_SECS))
}

fn reopen_incident_tx(
    tx: &Transaction<'_>,
    incident_id: &str,
    condition: &AlertCondition,
    now: i64,
) -> Result<StoredIncident, AppError> {
    tx.execute(
        "UPDATE alert_incidents
         SET severity = ?2, status = 'firing', title = ?3, message = ?4,
             details_json = ?5, occurrence_count = occurrence_count + 1,
             last_seen_at = ?6, last_transition_at = ?6,
             resolved_at = NULL, acknowledged_at = NULL, acknowledged_by = NULL,
             acknowledgement_note = NULL, silenced_at = NULL, silenced_until = NULL,
             silenced_by = NULL, silence_note = NULL
         WHERE id = ?1",
        params![
            incident_id,
            condition.severity,
            condition.title,
            condition.message,
            condition.details.to_string(),
            now,
        ],
    )
    .map_err(|error| {
        AppError::Internal(format!("reopen flapping alert incident failed: {error}"))
    })?;
    let reopened = load_incident_by_id_tx(tx, &incident_id)?
        .ok_or_else(|| AppError::Internal("missing reopened alert incident".into()))?;
    Ok(reopened)
}

fn presence_count(condition: &AlertCondition) -> Option<u64> {
    (condition.kind == "client_offline")
        .then(|| condition.details["outageCount"].as_u64())
        .flatten()
        .filter(|n| *n > 0)
}

fn observe_signal_tx(
    tx: &Transaction<'_>,
    signal: &OperatorAlertSignal,
    policy: &AlertDeliveryPolicy,
) -> Result<Option<AlertTransition>, AppError> {
    let condition = AlertCondition {
        fingerprint: signal.fingerprint.clone(),
        scope: "client".into(),
        kind: signal.kind.clone(),
        entity_kind: signal.entity_kind.clone(),
        entity_id: signal.entity_id.clone(),
        // The kind sets the level here as it does on creation, so a repeat never looks escalated.
        severity: crate::notification_kinds::severity_for_level(
            crate::notification_kinds::alert_level(&signal.kind, &signal.severity),
        )
        .into(),
        title: signal.title.clone(),
        message: signal.message.clone(),
        details: signal.details.clone(),
    };
    let phase = if signal.kind == "client_offline" {
        signal.details["presenceEvent"].as_str()
    } else {
        None
    };
    let record = |incident: &StoredIncident, transition: &str, notify: bool| {
        insert_transition_tx(
            tx,
            incident,
            Some(&signal.source_event_id),
            transition,
            &signal.message,
            signal.details.clone(),
            None,
            None,
            signal.occurred_at,
            notify,
            policy,
        )
        .map(Some)
    };
    if let Some(mut incident) = load_active_incident_by_fingerprint_tx(tx, &signal.fingerprint)? {
        let escalated =
            update_observation_tx(tx, &mut incident, condition, signal.occurred_at, false)?;
        // A long outage overrides acknowledgement, but respects an active silence.
        if phase == Some("long")
            && incident.status == "silenced"
            && incident
                .silenced_until
                .is_some_and(|until| until > signal.occurred_at)
        {
            return record(&incident, "observed", false);
        }
        if matches!(phase, Some("long" | "again")) {
            reset_to_firing_tx(tx, &incident.id, signal.occurred_at)?;
            return record(&incident, "firing", true);
        }
        return record(
            &incident,
            if escalated { "escalated" } else { "observed" },
            escalated,
        );
    }
    if matches!(phase, Some("watching" | "update")) {
        return Ok(None);
    }
    // The presence producer already decided the window. Look up exactly the
    // previous recovery, even if signal ingestion was delayed by a restart.
    if phase == Some("again")
        && let (Some(id), Some(episode)) = (
            signal.entity_id.as_deref(),
            signal.details["episode"].as_i64(),
        )
    {
        let previous = format!(
            "client_presence:recovered:{id}:{}",
            episode.saturating_sub(1)
        );
        let closed: Option<String> = tx
            .query_row(
                "SELECT i.id FROM alert_transitions t JOIN alert_incidents i ON i.id=t.incident_id
             WHERE t.source_event_id=?1 AND t.transition='resolved'
               AND i.fingerprint=?2 AND i.resolved_at IS NOT NULL",
                params![previous, signal.fingerprint],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| AppError::Internal(format!("read previous Client recovery: {e}")))?;
        if let Some(id) = closed {
            return record(
                &reopen_incident_tx(tx, &id, &condition, signal.occurred_at)?,
                "reopened",
                true,
            );
        }
    }
    create_incident_tx(
        tx,
        &condition,
        Some(&signal.source_event_id),
        signal.occurred_at,
        policy,
    )
    .map(Some)
}

fn create_incident_tx(
    tx: &Transaction<'_>,
    condition: &AlertCondition,
    source_event_id: Option<&str>,
    now: i64,
    policy: &AlertDeliveryPolicy,
) -> Result<AlertTransition, AppError> {
    let incident = StoredIncident {
        id: Uuid::new_v4().to_string(),
        fingerprint: condition.fingerprint.clone(),
        scope: condition.scope.clone(),
        kind: condition.kind.clone(),
        entity_kind: condition.entity_kind.clone(),
        entity_id: condition.entity_id.clone(),
        // Severity follows the registered kind's level so a producer cannot
        // pair an attention kind with a critical page.
        severity: crate::notification_kinds::severity_for_level(
            crate::notification_kinds::alert_level(&condition.kind, &condition.severity),
        )
        .into(),
        status: "firing".into(),
        title: condition.title.clone(),
        message: condition.message.clone(),
        details: condition.details.clone(),
        trigger: None,
        occurrence_count: presence_count(condition).unwrap_or(1),
        started_at: now,
        last_seen_at: now,
        last_transition_at: now,
        resolved_at: None,
        acknowledged_at: None,
        acknowledged_by: None,
        acknowledgement_note: None,
        silenced_at: None,
        silenced_until: None,
        silenced_by: None,
        silence_note: None,
    };
    tx.execute(
        "INSERT INTO alert_incidents (
            id, fingerprint, scope, kind, entity_kind, entity_id, severity, status,
            title, message, details_json, occurrence_count, started_at, last_seen_at,
            last_transition_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'firing', ?8, ?9, ?10, ?12, ?11, ?11, ?11)",
        params![
            incident.id,
            incident.fingerprint,
            incident.scope,
            incident.kind,
            incident.entity_kind,
            incident.entity_id,
            incident.severity,
            incident.title,
            incident.message,
            incident.details.to_string(),
            now,
            incident.occurrence_count,
        ],
    )
    .map_err(|error| AppError::Internal(format!("create alert incident failed: {error}")))?;
    insert_transition_tx(
        tx,
        &incident,
        source_event_id,
        "firing",
        &condition.message,
        condition.details.clone(),
        None,
        None,
        now,
        true,
        policy,
    )
}

fn close_if_unchanged_tx(
    tx: &Transaction<'_>,
    checked: &StoredIncident,
    now: i64,
) -> Result<(), AppError> {
    if let Some(current) = load_incident_by_id_tx(tx, &checked.id)?
        && current.resolved_at.is_none()
        && current.last_seen_at == checked.last_seen_at
        && current.occurrence_count == checked.occurrence_count
    {
        close_incident_tx(tx, &current, now, None, None)?;
    }
    Ok(())
}

fn close_incident_tx(
    tx: &Transaction<'_>,
    incident: &StoredIncident,
    now: i64,
    actor: Option<&str>,
    note: Option<&str>,
) -> Result<(), AppError> {
    let mut details = incident.details.clone();
    if !details.is_object() {
        details = serde_json::json!({"original": details});
    }
    // Not "reason": the alert text of a dispute quotes that field.
    let is_record = matches!(incident.close_rule(), Rule::Record);
    details["closedBy"] = match actor {
        Some(_) => "owner",
        None if is_record => "age",
        None => "settled",
    }
    .into();
    // An ordinary recovery supersedes pending deliveries. A disabled policy
    // keeps this local closure from creating any new outbound messages.
    let transition = resolve_incident_tx(
        tx,
        incident,
        None,
        &incident.message,
        details,
        now,
        &AlertDeliveryPolicy::default(),
    )?
    .ok_or_else(|| AppError::Conflict("incident is already resolved".into()))?;
    if actor.is_some() || is_record {
        tx.execute(
            "UPDATE alert_transitions SET actor_email=?2, note=?3, in_app_synced_at=?4 WHERE id=?1",
            params![transition.id, actor, note, is_record.then_some(now)],
        )
        .map_err(|e| AppError::Internal(format!("record market alert closure: {e}")))?;
    }
    Ok(())
}

fn with_duration(mut details: serde_json::Value, started_at: i64, now: i64) -> serde_json::Value {
    if !details.is_object() {
        details = serde_json::json!({"original": details});
    }
    details["durationSecs"] = now.saturating_sub(started_at).max(0).into();
    details
}

fn resolve_incident_tx(
    tx: &Transaction<'_>,
    incident: &StoredIncident,
    source_event_id: Option<&str>,
    message: &str,
    details: serde_json::Value,
    now: i64,
    policy: &AlertDeliveryPolicy,
) -> Result<Option<AlertTransition>, AppError> {
    if incident.resolved_at.is_some() {
        return Ok(None);
    }
    let mut details = with_duration(details, incident.started_at, now);
    // An external resolution can contain just an ID or a new summary of the outcome.
    // Local closures already carry the incident's original facts.
    if source_event_id.is_some() && crate::notification_compose::is_market_alert(&incident.kind) {
        details["trigger"] = incident.details.clone();
    }
    if let Some(trigger) = &incident.trigger {
        details["trigger"] = trigger.clone();
    }
    if incident.kind == "ssh_emfile" {
        if incident.trigger.is_none() {
            details["lastFailureSample"] = incident.details.clone();
        }
        details["ruleVersion"] = 2.into();
    }
    let updated = tx
        .execute(
            "UPDATE alert_incidents
             SET status = 'resolved', resolved_at = ?2, last_resolved_at = ?2,
                 last_seen_at = ?2,
                 last_transition_at = ?2, message = ?3, details_json = ?4
             WHERE id = ?1 AND resolved_at IS NULL",
            params![incident.id, now, message, details.to_string()],
        )
        .map_err(|error| AppError::Internal(format!("resolve alert incident failed: {error}")))?;
    if updated == 0 {
        return Ok(None);
    }
    let notify = !(incident.kind == "client_offline" && details["presenceEvent"] == "ended");
    insert_transition_tx(
        tx,
        incident,
        source_event_id,
        "resolved",
        message,
        details,
        None,
        None,
        now,
        notify,
        policy,
    )
    .map(Some)
}

#[allow(clippy::too_many_arguments)]
fn insert_transition_tx(
    tx: &Transaction<'_>,
    incident: &StoredIncident,
    source_event_id: Option<&str>,
    transition: &str,
    message: &str,
    details: serde_json::Value,
    actor_email: Option<&str>,
    note: Option<&str>,
    now: i64,
    notify: bool,
    policy: &AlertDeliveryPolicy,
) -> Result<AlertTransition, AppError> {
    let record = AlertTransition {
        id: Uuid::new_v4().to_string(),
        incident_id: incident.id.clone(),
        source_event_id: source_event_id.map(str::to_string),
        transition: transition.into(),
        severity: incident.severity.clone(),
        message: message.into(),
        details,
        actor_email: actor_email.map(str::to_string),
        note: note.map(str::to_string),
        occurred_at: now,
    };
    tx.execute(
        "INSERT INTO alert_transitions (
            id, incident_id, source_event_id, transition, severity, message,
            details_json, actor_email, note, occurred_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            record.id,
            record.incident_id,
            record.source_event_id,
            record.transition,
            record.severity,
            record.message,
            record.details.to_string(),
            record.actor_email,
            record.note,
            record.occurred_at,
        ],
    )
    .map_err(|error| AppError::Internal(format!("insert alert transition failed: {error}")))?;
    if notify
        || matches!(
            transition,
            "acknowledged" | "silenced" | "reopened" | "resolved"
        )
    {
        supersede_stale_deliveries_tx(tx, incident, &record, now)?;
    }
    if notify && policy.enabled {
        enqueue_deliveries_tx(tx, incident, &record, policy)?;
    }
    Ok(record)
}

fn enqueue_deliveries_tx(
    tx: &Transaction<'_>,
    incident: &StoredIncident,
    transition: &AlertTransition,
    policy: &AlertDeliveryPolicy,
) -> Result<(), AppError> {
    let notice = compose_delivery_notice(incident, transition, policy);
    for channel in &policy.channels {
        let meets = notice
            .level
            .meets(crate::notification_kinds::NoticeLevel::parse(
                &channel.min_severity,
            ));
        if !meets && transition.transition != "resolved" {
            continue;
        }
        let payload = if channel.channel == super::channels::TELEGRAM_CHANNEL {
            notice.telegram_plain()
        } else {
            notice.bark_body_with_header()
        };
        tx.execute(
            "INSERT OR IGNORE INTO alert_deliveries (
                id, incident_id, transition_id, channel, status, payload_text,
                attempts, next_attempt_at, created_at, updated_at
             ) SELECT ?1, ?2, ?3, ?4, 'pending', ?5, 0, ?6, ?6, ?6
               WHERE ?7 OR EXISTS (
                   SELECT 1 FROM alert_deliveries WHERE incident_id = ?2 AND channel = ?4
               )",
            params![
                Uuid::new_v4().to_string(),
                incident.id,
                transition.id,
                channel.channel,
                payload,
                transition.occurred_at,
                meets,
            ],
        )
        .map_err(|error| AppError::Internal(format!("enqueue alert delivery failed: {error}")))?;
    }
    Ok(())
}

fn supersede_stale_deliveries_tx(
    tx: &Transaction<'_>,
    incident: &StoredIncident,
    transition: &AlertTransition,
    now: i64,
) -> Result<(), AppError> {
    tx.execute(
        "UPDATE alert_deliveries
         SET status = 'superseded', next_attempt_at = NULL,
             claimed_by = NULL, claim_expires_at = NULL,
             last_error = ?3, updated_at = ?4
         WHERE incident_id = ?1 AND transition_id != ?2
           AND status IN ('pending', 'retry', 'dead_letter', 'suppressed_disabled')",
        params![
            incident.id,
            transition.id,
            format!("superseded by {} transition", transition.transition),
            now,
        ],
    )
    .map_err(|error| AppError::Internal(format!("supersede alert deliveries failed: {error}")))?;
    Ok(())
}

/// Prefer the relevant operations page when the incident has a direct action.
/// The text and the Bark tap target both use it.
fn alert_path(
    incident: &str,
    kind: &str,
    transition: &str,
    entity: &str,
    id: Option<&str>,
    facts: &serde_json::Value,
) -> String {
    if matches!(
        kind,
        crate::entry_health::KIND | PEER_KIND | crate::database_watch::KIND
    ) {
        return "/metrics/?tab=router".into();
    }
    if matches!(
        kind,
        crate::database_backup::KIND | crate::database_backup::offsite::KIND
    ) {
        return "/operations/?section=service".into();
    }
    crate::notification_kinds::market_alert_path(kind, transition, entity, id, facts)
        .unwrap_or_else(|| format!("/metrics/?tab=alerts&incident={incident}"))
}

/// Every operator alert now renders through the shared composer so Bark,
/// Telegram and the in-app center show the same title, facts and frame.
fn compose_delivery_notice(
    incident: &StoredIncident,
    transition: &AlertTransition,
    policy: &AlertDeliveryPolicy,
) -> crate::notification_compose::ComposedNotice {
    let href = super::alert_url(
        &policy.dashboard_url,
        &alert_path(
            &incident.id,
            &incident.kind,
            &transition.transition,
            &incident.entity_kind,
            incident.entity_id.as_deref(),
            &transition.details,
        ),
    );
    let mut notice = crate::notification_compose::ComposedNotice::for_alert(
        &incident.kind,
        &incident.title,
        &transition.transition,
        &transition.details,
        href,
        transition.occurred_at,
        policy.region.clone(),
        policy
            .dashboard_url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .to_string(),
    );
    notice.level = crate::notification_kinds::delivery_level(
        &incident.kind,
        &transition.severity,
        &transition.details,
    );
    notice
}

fn latest_notification_transition_at_tx(
    tx: &Transaction<'_>,
    incident_id: &str,
) -> Result<i64, AppError> {
    tx.query_row(
        "SELECT COALESCE(MAX(occurred_at), 0) FROM alert_transitions
         WHERE incident_id = ?1
           AND transition IN ('firing', 'escalated', 'reminder', 'unsilenced', 'resumed')",
        params![incident_id],
        |row| row.get(0),
    )
    .map_err(|error| AppError::Internal(format!("load alert reminder time failed: {error}")))
}

fn load_active_incident_by_fingerprint_tx(
    tx: &Transaction<'_>,
    fingerprint: &str,
) -> Result<Option<StoredIncident>, AppError> {
    tx.query_row(
        &format!(
            "SELECT {INCIDENT_COLUMNS} FROM alert_incidents
             WHERE fingerprint = ?1 AND resolved_at IS NULL LIMIT 1"
        ),
        params![fingerprint],
        map_incident_row,
    )
    .optional()
    .map_err(|error| AppError::Internal(format!("load active alert incident failed: {error}")))
}

fn load_incident_by_id_tx(
    tx: &Connection,
    incident_id: &str,
) -> Result<Option<StoredIncident>, AppError> {
    tx.query_row(
        &format!("SELECT {INCIDENT_COLUMNS} FROM alert_incidents WHERE id = ?1"),
        params![incident_id],
        map_incident_row,
    )
    .optional()
    .map_err(|error| AppError::Internal(format!("load alert incident failed: {error}")))
}

fn load_active_incidents_for_scope_tx(
    tx: &Connection,
    scope: &str,
) -> Result<Vec<StoredIncident>, AppError> {
    let mut statement = tx
        .prepare(&format!(
            "SELECT {INCIDENT_COLUMNS} FROM alert_incidents
             WHERE scope = ?1 AND resolved_at IS NULL"
        ))
        .map_err(|error| AppError::Internal(format!("prepare active incidents failed: {error}")))?;
    let rows = statement
        .query_map(params![scope], map_incident_row)
        .map_err(|error| AppError::Internal(format!("query active incidents failed: {error}")))?;
    collect_rows(rows, "active alert incidents")
}

fn load_expired_silences_tx(
    tx: &Transaction<'_>,
    now: i64,
) -> Result<Vec<StoredIncident>, AppError> {
    let mut statement = tx
        .prepare(&format!(
            "SELECT {INCIDENT_COLUMNS} FROM alert_incidents
             WHERE status = 'silenced' AND resolved_at IS NULL
               AND silenced_until IS NOT NULL AND silenced_until <= ?1"
        ))
        .map_err(|error| AppError::Internal(format!("prepare expired silences failed: {error}")))?;
    let rows = statement
        .query_map(params![now], map_incident_row)
        .map_err(|error| AppError::Internal(format!("query expired silences failed: {error}")))?;
    collect_rows(rows, "expired alert silences")
}

// Keep resolved history chronological, independently of the priority of open alerts.
const INCIDENT_ORDER: &str = "CASE WHEN resolved_at IS NOT NULL THEN 4
        WHEN status = 'firing' THEN 0 WHEN status = 'acknowledged' THEN 1
        WHEN status = 'silenced' THEN 2 ELSE 3 END,
    CASE WHEN resolved_at IS NOT NULL THEN 0
        WHEN severity = 'critical' THEN 0 WHEN severity = 'warning' THEN 1 ELSE 2 END,
    last_transition_at DESC, started_at DESC, id";

fn load_incidents(
    conn: &Connection,
    limit: usize,
    active_only: bool,
) -> Result<Vec<AlertIncident>, AppError> {
    let predicate = if active_only {
        "WHERE resolved_at IS NULL"
    } else {
        ""
    };
    let mut statement = conn
        .prepare(&format!(
            "SELECT {INCIDENT_COLUMNS} FROM alert_incidents {predicate}
             ORDER BY {INCIDENT_ORDER} LIMIT ?1"
        ))
        .map_err(|error| AppError::Internal(format!("prepare alert incidents failed: {error}")))?;
    let rows = statement
        .query_map(params![limit as i64], map_incident_row)
        .map_err(|error| AppError::Internal(format!("query alert incidents failed: {error}")))?;
    with_trigger_evidence(conn, collect_rows(rows, "alert incidents")?)
}

fn trigger_evidence(
    conn: &Connection,
    cutoffs: &HashMap<String, i64>,
) -> Result<HashMap<String, serde_json::Value>, AppError> {
    if cutoffs.is_empty() {
        return Ok(HashMap::new());
    }
    let mut stmt = conn.prepare("SELECT t.incident_id, t.details_json FROM json_each(?1) AS selected
        JOIN alert_incidents i ON i.id = selected.key
        JOIN alert_transitions t ON t.rowid = CASE WHEN i.kind = 'ssh_emfile' THEN
            (SELECT rowid FROM alert_transitions WHERE incident_id = i.id AND occurred_at <= selected.value
             AND transition IN ('firing','reopened','escalated') ORDER BY occurred_at DESC, rowid DESC LIMIT 1)
        ELSE
            (SELECT rowid FROM alert_transitions WHERE incident_id = i.id
             AND transition = 'firing' ORDER BY occurred_at, rowid LIMIT 1)
        END")
        .map_err(|e| AppError::Internal(format!("prepare trigger evidence: {e}")))?;
    let rows = stmt
        .query_map([serde_json::json!(cutoffs).to_string()], |r| {
            let facts: String = r.get(1)?;
            Ok((
                r.get::<_, String>(0)?,
                serde_json::from_str(&facts).unwrap_or_default(),
            ))
        })
        .map_err(|e| AppError::Internal(format!("read trigger evidence: {e}")))?;
    Ok(collect_rows(rows, "trigger evidence")?
        .into_iter()
        .collect())
}

fn with_trigger_evidence(
    conn: &Connection,
    mut rows: Vec<StoredIncident>,
) -> Result<Vec<AlertIncident>, AppError> {
    let cutoffs = rows
        .iter()
        .filter(|i| {
            i.resolved_at.is_some()
                && matches!(i.kind.as_str(), "llm_error_rate" | "ssh_emfile")
                && !i.details["trigger"].is_object()
        })
        .map(|i| (i.id.clone(), i.last_transition_at))
        .collect();
    let mut evidence = trigger_evidence(conn, &cutoffs)?;
    for row in &mut rows {
        if let Some(trigger) = evidence.remove(&row.id) {
            row.details["trigger"] = trigger;
        }
    }
    Ok(rows.into_iter().map(AlertIncident::from).collect())
}

fn load_deliveries(conn: &Connection, limit: usize) -> Result<Vec<AlertDelivery>, AppError> {
    let mut statement = conn
        .prepare(
            "SELECT d.id, d.incident_id, d.transition_id, d.channel,
                    i.title, i.kind, t.transition, t.severity,
                    substr(d.payload_text, 1, 500),
                    d.status, d.attempts, d.provider_message_id,
                    d.next_attempt_at, d.last_error,
                    d.created_at, d.updated_at, d.sent_at
             FROM alert_deliveries d
             INNER JOIN alert_incidents i ON i.id = d.incident_id
             INNER JOIN alert_transitions t ON t.id = d.transition_id
             ORDER BY d.updated_at DESC, d.created_at DESC LIMIT ?1",
        )
        .map_err(|error| AppError::Internal(format!("prepare alert deliveries failed: {error}")))?;
    let rows = statement
        .query_map(params![limit as i64], |row| {
            Ok(AlertDelivery {
                id: row.get(0)?,
                incident_id: row.get(1)?,
                transition_id: row.get(2)?,
                channel: row.get(3)?,
                title: row.get(4)?,
                event_kind: row.get(5)?,
                transition: row.get(6)?,
                severity: row.get(7)?,
                body_preview: row.get(8)?,
                status: row.get(9)?,
                attempts: row.get::<_, i64>(10)?.max(0) as u32,
                provider_message_id: row.get(11)?,
                next_attempt_at: row.get(12)?,
                last_error: row.get(13)?,
                created_at: row.get(14)?,
                updated_at: row.get(15)?,
                sent_at: row.get(16)?,
            })
        })
        .map_err(|error| AppError::Internal(format!("query alert deliveries failed: {error}")))?;
    collect_rows(rows, "alert deliveries")
}

const INCIDENT_COLUMNS: &str = "id, fingerprint, scope, kind, entity_kind, entity_id,
    severity, status, title, message, details_json, occurrence_count,
    started_at, last_seen_at, last_transition_at, resolved_at,
    acknowledged_at, acknowledged_by, acknowledgement_note,
    silenced_at, silenced_until, silenced_by, silence_note";

fn map_incident_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredIncident> {
    let details_raw = row.get::<_, String>(10)?;
    Ok(StoredIncident {
        id: row.get(0)?,
        fingerprint: row.get(1)?,
        scope: row.get(2)?,
        kind: row.get(3)?,
        entity_kind: row.get(4)?,
        entity_id: row.get(5)?,
        severity: row.get(6)?,
        status: row.get(7)?,
        title: row.get(8)?,
        message: row.get(9)?,
        details: serde_json::from_str(&details_raw).unwrap_or_else(|_| serde_json::json!({})),
        trigger: None,
        occurrence_count: row.get::<_, i64>(11)?.max(0) as u64,
        started_at: row.get(12)?,
        last_seen_at: row.get(13)?,
        last_transition_at: row.get(14)?,
        resolved_at: row.get(15)?,
        acknowledged_at: row.get(16)?,
        acknowledged_by: row.get(17)?,
        acknowledgement_note: row.get(18)?,
        silenced_at: row.get(19)?,
        silenced_until: row.get(20)?,
        silenced_by: row.get(21)?,
        silence_note: row.get(22)?,
    })
}

fn collect_rows<T, F>(rows: rusqlite::MappedRows<'_, F>, label: &str) -> Result<Vec<T>, AppError>
where
    F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
{
    let mut values = Vec::new();
    for row in rows {
        values.push(
            row.map_err(|error| AppError::Internal(format!("read {label} failed: {error}")))?,
        );
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerting::models::AlertChannelPolicy;

    fn test_connection() -> Connection {
        crate::db::initialize_sqlite_runtime().expect("initialize SQLite test runtime");
        Connection::open_in_memory().expect("open alert test database")
    }

    fn test_store(label: &str) -> AlertStore {
        crate::db::initialize_sqlite_runtime().expect("initialize SQLite test runtime");
        AlertStore::new(std::env::temp_dir().join(format!(
            "tokenswitch-router-alert-{label}-{}.db",
            Uuid::new_v4()
        )))
    }

    #[test]
    fn concurrent_first_opens_of_cloned_stores_all_succeed() {
        const THREADS: usize = 8;
        let dir = crate::test_support::TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("metrics.db"));
        let barrier = std::sync::Barrier::new(THREADS);
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                let store = store.clone();
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    store.open().expect("open shared alert database");
                });
            }
        });
    }

    #[test]
    fn init_alert_db_adds_diagnostic_columns_to_an_existing_database() {
        let conn = test_connection();
        conn.execute_batch(
            "CREATE TABLE alert_delivery_attempts (
                id TEXT PRIMARY KEY,
                delivery_id TEXT NOT NULL,
                attempt_number INTEGER NOT NULL,
                status TEXT NOT NULL,
                http_status INTEGER,
                provider_message_id TEXT,
                error_message TEXT,
                attempted_at INTEGER NOT NULL
             );
             CREATE TABLE alert_channel_checks (
                id TEXT PRIMARY KEY,
                channel TEXT NOT NULL,
                status TEXT NOT NULL,
                http_status INTEGER,
                provider_message_id TEXT,
                error_message TEXT,
                tested_at INTEGER NOT NULL
             );",
        )
        .expect("seed legacy alert tables");

        init_alert_db(&conn).expect("upgrade alert tables");
        for (table, column) in [
            ("alert_delivery_attempts", "failure_code"),
            ("alert_delivery_attempts", "failure_hint"),
            ("alert_delivery_attempts", "failure_details_json"),
            ("alert_channel_checks", "failure_code"),
            ("alert_channel_checks", "failure_hint"),
            ("alert_channel_checks", "failure_details_json"),
        ] {
            let present = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"),
                    params![column],
                    |row| row.get::<_, i64>(0),
                )
                .expect("inspect upgraded alert column");
            assert_eq!(present, 1, "missing {table}.{column}");
        }
    }

    /// A critical action-level kind: registry-derived severity stays critical
    /// regardless of the producer-provided severity string.
    fn condition() -> AlertCondition {
        AlertCondition {
            fingerprint: "route_lifecycle:router:router".into(),
            scope: "metrics".into(),
            kind: "route_lifecycle".into(),
            entity_kind: "router".into(),
            entity_id: Some("router".into()),
            severity: "critical".into(),
            title: "Route lifecycle mismatch".into(),
            message: "Route lifecycle mismatch".into(),
            details: serde_json::json!({ "mismatches": 3 }),
        }
    }

    /// An attention-level kind: severity normalizes to warning.
    fn warning_condition() -> AlertCondition {
        AlertCondition {
            fingerprint: "host_disk_pressure:router:router".into(),
            scope: "metrics".into(),
            kind: "host_disk_pressure".into(),
            entity_kind: "router".into(),
            entity_id: Some("router".into()),
            severity: "warning".into(),
            title: "Disk pressure".into(),
            message: "Disk usage is elevated".into(),
            details: serde_json::json!({ "diskUsagePercent": 82.0 }),
        }
    }

    #[tokio::test]
    async fn notification_center_exports_incident_transitions_without_channel_duplicates_or_reminders()
     {
        let store = test_store("in-app-events");
        let policy = AlertDeliveryPolicy {
            enabled: false,
            dashboard_url: "https://router.test".into(),
            region: String::new(),
            channels: vec![],
        };
        let signal = |id: &str, transition: &str, time| OperatorAlertSignal {
            source_event_id: id.into(),
            fingerprint: "client_offline:client:client-one".into(),
            transition: transition.into(),
            kind: "client_offline".into(),
            entity_kind: "client".into(),
            entity_id: Some("client-one".into()),
            severity: "critical".into(),
            title: "Client offline".into(),
            message: "Message not exported".into(),
            details: serde_json::json!({"secret": "never-export"}),
            occurred_at: time,
            attempts: 0,
        };
        store
            .ingest_signal(
                signal("client_presence:offline:client-one:7", "firing", 100),
                policy.clone(),
            )
            .await
            .unwrap();
        store
            .ingest_signal(
                signal("client_presence:offline:client-one:7", "firing", 100),
                policy.clone(),
            )
            .await
            .unwrap();
        let pending = store.pending_in_app_events().await.unwrap();
        assert_eq!(
            pending.len(),
            1,
            "export works even with outbound channels disabled"
        );
        assert_eq!(pending[0].transition, "firing");
        assert_eq!(
            pending[0].related_user_event_id.as_deref(),
            Some("client:client_offline:client-one:7")
        );
        assert_eq!(
            store.pending_in_app_events().await.unwrap()[0].id,
            pending[0].id,
            "failed/unacknowledged export remains retryable"
        );
        store
            .complete_in_app_events(pending.iter().map(|e| e.id.clone()).collect(), 101)
            .await
            .unwrap();
        assert!(store.pending_in_app_events().await.unwrap().is_empty());
        store
            .ingest_signal(signal("second", "firing", 110), policy.clone())
            .await
            .unwrap();
        assert!(
            store.pending_in_app_events().await.unwrap().is_empty(),
            "unchanged repeated signal is not another inbox event"
        );
        store
            .ingest_signal(
                signal("client_presence:recovered:client-one:7", "resolved", 120),
                policy.clone(),
            )
            .await
            .unwrap();
        let resolved = store.pending_in_app_events().await.unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].transition, "resolved");
        assert_eq!(
            resolved[0].related_user_event_id.as_deref(),
            Some("client:client_recovered:client-one:7")
        );
        store
            .complete_in_app_events(resolved.into_iter().map(|event| event.id).collect(), 121)
            .await
            .unwrap();
        store
            .ingest_signal(
                signal("client_presence:offline:client-one:8", "firing", 130),
                policy.clone(),
            )
            .await
            .unwrap();
        store
            .ingest_signal(
                signal("client_presence:removed:client-one:8", "resolved", 140),
                policy,
            )
            .await
            .unwrap();
        assert!(
            store
                .pending_in_app_events()
                .await
                .unwrap()
                .iter()
                .any(|event| event.related_user_event_id.as_deref()
                    == Some("client:client_removed:client-one:8"))
        );
    }

    async fn llm_sample(
        store: &AlertStore,
        now: i64,
        counts: Option<(u64, u64, i64, i64)>,
    ) -> Vec<AlertTransition> {
        let snapshot = counts.map(|(failed, succeeded, last_fault, last_ok)| {
            let eligible = failed + succeeded;
            crate::metrics::models::LlmMetricsSnapshot {
                service: crate::metrics::models::ServiceWindow {
                    failed,
                    succeeded,
                    error_rate: (eligible > 0).then(|| failed as f64 / eligible as f64),
                    last_failure_at: (failed > 0).then_some(last_fault),
                    last_success_at: (succeeded > 0).then_some(last_ok),
                    ..Default::default()
                },
                ..Default::default()
            }
        });
        store
            .reconcile_samples(
                "metrics".into(),
                AlertConditions::default(),
                now,
                300,
                no_delivery(),
                Some(super::super::models::MetricsSample {
                    snapshot,
                    interval: 5,
                    fd_usage_percent: Some(10.0),
                    has_previous_process_sample: true,
                    system_file_slots_available: Some(true),
                }),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn llm_incident_requires_sustained_failures_and_observed_recovery() {
        let store = test_store("llm-evidence");
        for t in (100..130).step_by(5) {
            assert!(
                llm_sample(&store, t, Some((3, 27, 100, 99)))
                    .await
                    .is_empty()
            );
        }
        let firing = llm_sample(&store, 130, Some((3, 27, 100, 99)))
            .await
            .remove(0);
        assert_eq!(
            (&*firing.transition, &*firing.severity),
            ("firing", "warning")
        );
        for t in (135..165).step_by(5) {
            assert!(
                llm_sample(&store, t, Some((5, 15, 135, 130)))
                    .await
                    .is_empty()
            );
        }
        let critical = llm_sample(&store, 165, Some((5, 15, 135, 130)))
            .await
            .remove(0);
        assert_eq!(
            (&*critical.transition, &*critical.severity),
            ("escalated", "critical")
        );
        for t in (170..240).step_by(5) {
            assert!(llm_sample(&store, t, None).await.is_empty());
        }
        for t in (240..310).step_by(5) {
            assert!(llm_sample(&store, t, Some((0, 0, 0, 0))).await.is_empty());
        }
        for t in (310..380).step_by(5) {
            assert!(llm_sample(&store, t, Some((0, 1, 0, 132))).await.is_empty());
        }
        // A sample gap breaks recovery continuity even with later successful traffic.
        for t in (380..410).step_by(5) {
            assert!(llm_sample(&store, t, Some((0, 1, 0, 380))).await.is_empty());
        }
        for t in (500..560).step_by(5) {
            assert!(llm_sample(&store, t, Some((0, 1, 0, 500))).await.is_empty());
        }
        let recovered = llm_sample(&store, 560, Some((0, 1, 0, 500)))
            .await
            .remove(0);
        assert_eq!(recovered.transition, "resolved");
        assert_eq!(recovered.incident_id, firing.incident_id);
        let detail = store
            .incident(firing.incident_id.clone())
            .await
            .unwrap()
            .unwrap();
        assert!(detail.copy.summary_zh.contains("0%"));
        assert!(detail.trigger_copy.unwrap().summary_zh.contains("10%"));
        for t in (565..595).step_by(5) {
            assert!(
                llm_sample(&store, t, Some((3, 27, 565, 500)))
                    .await
                    .is_empty()
            );
        }
        let reopened = llm_sample(&store, 595, Some((3, 27, 565, 500)))
            .await
            .remove(0);
        assert_eq!(reopened.incident_id, firing.incident_id);
        assert_eq!(reopened.transition, "reopened");
    }

    #[tokio::test]
    async fn critical_flap_after_a_warning_pages_as_an_escalation() {
        let store = test_store("llm-critical-flap");
        for t in (100..=130).step_by(5) {
            llm_sample(&store, t, Some((3, 27, 100, 99))).await;
        }
        for t in (135..=195).step_by(5) {
            llm_sample(&store, t, Some((0, 1, 0, 135))).await;
        }
        for t in (200..230).step_by(5) {
            assert!(
                llm_sample(&store, t, Some((5, 15, 200, 135)))
                    .await
                    .is_empty()
            );
        }
        let event = llm_sample(&store, 230, Some((5, 15, 200, 135)))
            .await
            .remove(0);
        assert_eq!(
            (&*event.transition, &*event.severity),
            ("escalated", "critical")
        );
        assert_eq!(store.list_incidents(10, false).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn warning_condition_requires_a_stable_firing_window() {
        let store = test_store("warning-firing-grace");
        let warning = warning_condition();
        store
            .reconcile_conditions(
                "metrics".into(),
                vec![warning.clone()],
                100,
                300,
                no_delivery(),
            )
            .await
            .unwrap();
        assert!(store.list_incidents(10, true).await.unwrap().is_empty());
        store
            .reconcile_conditions("metrics".into(), vec![warning], 130, 300, no_delivery())
            .await
            .unwrap();
        assert_eq!(store.list_incidents(10, true).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn warning_candidate_does_not_age_through_a_monitoring_gap() {
        let store = test_store("warning-candidate-gap");
        let warning = warning_condition();
        store
            .reconcile_conditions(
                "metrics".into(),
                vec![warning.clone()],
                100,
                300,
                no_delivery(),
            )
            .await
            .unwrap();
        store
            .reconcile_conditions(
                "metrics".into(),
                vec![warning.clone()],
                500,
                300,
                no_delivery(),
            )
            .await
            .unwrap();
        assert!(store.list_incidents(10, true).await.unwrap().is_empty());
        store
            .reconcile_conditions("metrics".into(), vec![warning], 530, 300, no_delivery())
            .await
            .unwrap();
        assert_eq!(store.list_incidents(10, true).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn incident_priority_precedes_the_limit_and_counts_cover_every_active_row() {
        let store = test_store("priority");
        let conn = store.open().unwrap();
        for (index, (status, severity)) in [
            ("firing", "critical"),
            ("silenced", "info"),
            ("acknowledged", "critical"),
            ("firing", "warning"),
            ("firing", "critical"),
            ("silenced", "critical"),
            ("acknowledged", "warning"),
            ("firing", "info"),
            ("firing", "critical"),
            ("acknowledged", "info"),
            ("firing", "warning"),
            ("silenced", "warning"),
            ("firing", "critical"),
        ]
        .into_iter()
        .enumerate()
        {
            let n = index as i64 + 1;
            conn.execute("INSERT INTO alert_incidents
                (id, fingerprint, scope, kind, entity_kind, severity, status, title, message, started_at, last_seen_at, last_transition_at)
                VALUES (?1, ?1, 'metrics', 'host_disk_pressure', 'router', ?2, ?3, '', '', 0, 20-?4, ?4)",
                params![n.to_string(), severity, status, n]).unwrap();
        }
        let rows = load_incidents(&conn, 13, false).unwrap();
        assert_eq!(
            rows.iter()
                .map(|i| i.last_transition_at)
                .collect::<Vec<_>>(),
            [13, 9, 5, 1, 11, 4, 8, 3, 7, 10, 6, 12, 2]
        );
        let active = store.active_incidents(4).await.unwrap();
        assert_eq!((active.firing_count, active.handled_count), (7, 6));
        assert_eq!(active.first_handled_id.as_deref(), Some("3"));
        assert_eq!(active.incidents.len(), 4);
        assert!(
            active
                .incidents
                .iter()
                .all(|i| i.severity == "critical" && i.status == "firing")
        );
        let counts = store.overview_counts().await.unwrap();
        assert_eq!((counts.active, counts.critical), (13, 6));
    }

    #[tokio::test]
    async fn incident_json_includes_one_email_action_and_only_a_local_live_link() {
        let store = test_store("mail-advice");
        let mail = AlertCondition {
            kind: "platform_email_failing".into(),
            details: serde_json::json!({"since": 100, "count": 7, "reason": "credentials", "href": "//other.test"}),
            ..condition()
        };
        store
            .reconcile_conditions("metrics".into(), vec![mail], 100, 300, no_delivery())
            .await
            .unwrap();
        let json = || {
            serde_json::to_value(
                load_incidents(&store.open().unwrap(), 1, false)
                    .unwrap()
                    .remove(0),
            )
            .unwrap()
        };
        let row = json();
        assert_eq!(row["link"]["href"], "/operations/?section=deliveries");
        for lang in ["Zh", "En"] {
            let action = row["copy"][format!("action{lang}")].as_str().unwrap();
            assert!(!action.is_empty());
            assert_eq!(row.to_string().matches(action).count(), 1);
        }
        store
            .reconcile_conditions("metrics".into(), vec![], 110, 300, no_delivery())
            .await
            .unwrap();
        let row = json();
        assert_eq!(row["status"], "resolved");
        assert!(row.get("link").is_none());
        for key in ["actionZh", "actionEn"] {
            assert!(row["copy"].get(key).is_none());
        }
    }

    async fn health(
        store: &AlertStore,
        unavailable: bool,
        handled: u64,
    ) -> crate::metrics::models::MetricsHealth {
        let active = store.active_incidents(500).await.unwrap();
        assert_eq!(active.handled_count, handled);
        crate::metrics::metrics_health(&active.incidents, unavailable)
    }

    #[tokio::test]
    async fn only_firing_incidents_determine_health_even_when_collection_fails() {
        use crate::metrics::models::MetricsHealth::*;
        let store = test_store("health");
        let a = condition();
        let b = AlertCondition {
            fingerprint: "another".into(),
            ..a.clone()
        };
        let tick = |now| {
            store.reconcile_conditions(
                "metrics".into(),
                vec![a.clone(), b.clone(), warning_condition()],
                now,
                300,
                no_delivery(),
            )
        };
        let raised = tick(100).await.unwrap();
        assert!(matches!(health(&store, false, 0).await, Critical));
        store
            .acknowledge(raised[0].incident_id.clone(), "owner".into(), None, 101)
            .await
            .unwrap();
        store
            .silence(
                raised[1].incident_id.clone(),
                "owner".into(),
                None,
                102,
                600,
            )
            .await
            .unwrap();
        assert!(matches!(health(&store, false, 2).await, Healthy));
        assert!(matches!(health(&store, true, 2).await, Unavailable));
        let counts = store.overview_counts().await.unwrap();
        assert_eq!((counts.active, counts.critical), (2, 2));
        let warning = tick(130).await.unwrap().remove(0);
        assert!(matches!(health(&store, false, 2).await, Warning));
        store
            .acknowledge(warning.incident_id, "owner".into(), None, 131)
            .await
            .unwrap();
        store
            .acknowledge(raised[1].incident_id.clone(), "owner".into(), None, 132)
            .await
            .unwrap();
        assert!(matches!(health(&store, true, 3).await, Unavailable));
    }

    #[tokio::test]
    async fn reopened_llm_alert_does_not_inherit_acknowledgement_or_silence() {
        for silence in [false, true] {
            let store = test_store("reopen");
            for t in (100..=130).step_by(5) {
                llm_sample(&store, t, Some((3, 27, 100, 99))).await;
            }
            let id = store.list_incidents(1, true).await.unwrap().remove(0).id;
            if silence {
                store
                    .silence(id.clone(), "owner".into(), Some("wait".into()), 131, 600)
                    .await
                    .unwrap();
            } else {
                store
                    .acknowledge(id.clone(), "owner".into(), Some("seen".into()), 131)
                    .await
                    .unwrap();
            }
            for t in (135..=195).step_by(5) {
                llm_sample(&store, t, Some((0, 1, 0, 135))).await;
            }
            assert!(store.list_incidents(1, true).await.unwrap().is_empty());
            for t in (200..=230).step_by(5) {
                llm_sample(&store, t, Some((3, 27, 200, 135))).await;
            }
            let row = store.incident(id).await.unwrap().unwrap();
            assert_eq!(row.status, "firing");
            assert!(row.acknowledged_at.is_none() && row.acknowledgement_note.is_none());
            assert!(row.silenced_until.is_none() && row.silence_note.is_none());
            assert!(matches!(
                health(&store, false, 0).await,
                crate::metrics::models::MetricsHealth::Warning
            ));
        }
    }

    fn both_channels() -> AlertDeliveryPolicy {
        AlertDeliveryPolicy {
            enabled: true,
            channels: ["telegram", "bark"]
                .map(|channel| AlertChannelPolicy {
                    channel: channel.into(),
                    min_severity: "warning".into(),
                })
                .into(),
            ..no_delivery()
        }
    }

    #[tokio::test]
    async fn escalation_clears_operator_state_and_pages_once_per_channel() {
        use crate::metrics::models::MetricsHealth::*;
        for silence in [false, true] {
            let store = test_store("escalation");
            let tick = |now, severity: &str| {
                store.reconcile_conditions(
                    "metrics".into(),
                    vec![AlertCondition {
                        fingerprint: "router_unexpected_exit:router:router".into(),
                        kind: "router_unexpected_exit".into(),
                        severity: severity.into(),
                        ..condition()
                    }],
                    now,
                    300,
                    both_channels(),
                )
            };
            tick(100, "warning").await.unwrap();
            let id = tick(130, "warning").await.unwrap().remove(0).incident_id;
            if silence {
                store
                    .silence(id.clone(), "owner".into(), Some("wait".into()), 131, 600)
                    .await
                    .unwrap();
            } else {
                store
                    .acknowledge(id.clone(), "owner".into(), Some("seen".into()), 131)
                    .await
                    .unwrap();
            }
            assert!(matches!(health(&store, false, 1).await, Healthy));
            let events = tick(140, "critical").await.unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].transition, "escalated");
            let i = store.incident(id.clone()).await.unwrap().unwrap();
            assert_eq!(i.status, "firing");
            assert!(
                i.acknowledged_at.is_none()
                    && i.acknowledged_by.is_none()
                    && i.acknowledgement_note.is_none()
            );
            assert!(
                i.silenced_at.is_none()
                    && i.silenced_until.is_none()
                    && i.silenced_by.is_none()
                    && i.silence_note.is_none()
            );
            assert!(matches!(health(&store, false, 0).await, Critical));
            assert!(tick(141, "critical").await.unwrap().is_empty());
            let deliveries = store.list_deliveries(10).await.unwrap();
            for channel in ["telegram", "bark"] {
                let rows: Vec<_> = deliveries
                    .iter()
                    .filter(|d| d.channel == channel && d.transition != "firing")
                    .collect();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].transition_id, events[0].id);
                assert!(rows[0].body_preview.contains("已升级"));
            }
            assert_eq!(
                tick(440, "critical").await.unwrap()[0].transition,
                "reminder"
            );
            assert!(
                store
                    .expire_silences(731, both_channels())
                    .await
                    .unwrap()
                    .is_empty()
            );

            store
                .silence(id.clone(), "owner".into(), Some("wait".into()), 740, 600)
                .await
                .unwrap();
            let prior = store.list_deliveries(20).await.unwrap().len();
            for (time, level) in [(1100, "critical"), (1110, "warning")] {
                assert!(tick(time, level).await.unwrap().is_empty());
                assert_eq!(
                    store.incident(id.clone()).await.unwrap().unwrap().status,
                    "silenced"
                );
                assert!(matches!(health(&store, false, 1).await, Healthy));
            }
            assert_eq!(store.list_deliveries(20).await.unwrap().len(), prior);
            let expired = store.expire_silences(1340, both_channels()).await.unwrap();
            assert_eq!(expired.len(), 1);
            assert_eq!(expired[0].transition, "unsilenced");
            assert!(matches!(health(&store, false, 0).await, Warning));
        }
    }

    #[tokio::test]
    async fn repeated_share_signals_keep_the_kind_level_and_the_operator_state() {
        for silence in [false, true] {
            let store = test_store("share-signal");
            let send = |time, severity: &str| {
                store.ingest_signal(
                    OperatorAlertSignal {
                        source_event_id: format!("event-{time}"),
                        fingerprint: "share_control_dead_letter:share:x".into(),
                        transition: "firing".into(),
                        kind: "share_control_dead_letter".into(),
                        entity_kind: "share".into(),
                        entity_id: Some("x".into()),
                        severity: severity.into(),
                        title: "control".into(),
                        message: "control".into(),
                        details: serde_json::json!({"shareId":"x"}),
                        occurred_at: time,
                        attempts: 0,
                    },
                    both_channels(),
                )
            };
            let id = send(100, "critical").await.unwrap().unwrap().incident_id;
            assert_eq!(
                send(101, "warning").await.unwrap().unwrap().transition,
                "observed"
            );
            let sent = store.list_deliveries(10).await.unwrap().len();
            if silence {
                store
                    .silence(id.clone(), "owner".into(), Some("wait".into()), 102, 600)
                    .await
                    .unwrap();
            } else {
                store
                    .acknowledge(id.clone(), "owner".into(), Some("seen".into()), 102)
                    .await
                    .unwrap();
            }
            for (time, severity) in [(103, "warning"), (104, "critical")] {
                assert_eq!(
                    send(time, severity).await.unwrap().unwrap().transition,
                    "observed"
                );
                let row = store.incident(id.clone()).await.unwrap().unwrap();
                assert_eq!(row.severity, "critical");
                assert_eq!(
                    row.status,
                    if silence { "silenced" } else { "acknowledged" }
                );
                assert!(matches!(
                    health(&store, false, 1).await,
                    crate::metrics::models::MetricsHealth::Healthy
                ));
            }
            assert_eq!(store.list_deliveries(10).await.unwrap().len(), sent);
            assert!(send(104, "critical").await.unwrap().is_none());
        }
    }

    fn no_delivery() -> AlertDeliveryPolicy {
        AlertDeliveryPolicy {
            enabled: false,
            dashboard_url: "https://router.example.com".into(),
            region: String::new(),
            channels: Vec::new(),
        }
    }

    #[tokio::test]
    async fn legacy_target_is_retired_without_a_recovery_delivery() {
        let store = test_store("legacy-target");
        let old = AlertCondition {
            fingerprint: "llm_target_failing:router:router".into(),
            kind: "llm_target_failing".into(),
            ..warning_condition()
        };
        let fired = {
            let mut conn = store.open().unwrap();
            let tx = conn.transaction().unwrap();
            let fired = create_incident_tx(&tx, &old, None, 100, &no_delivery()).unwrap();
            tx.commit().unwrap();
            fired
        };
        store
            .complete_in_app_events(vec![fired.id], 110)
            .await
            .unwrap();
        let policy = AlertDeliveryPolicy {
            enabled: true,
            channels: vec![AlertChannelPolicy {
                channel: "telegram".into(),
                min_severity: "warning".into(),
            }],
            ..no_delivery()
        };
        let changes = store
            .reconcile_conditions("metrics".into(), vec![], 120, 300, policy)
            .await
            .unwrap();
        assert!(changes.is_empty());
        let retired = store.incident(fired.incident_id).await.unwrap().unwrap();
        assert_eq!(retired.resolved_at, Some(120));
        assert_eq!(retired.details["reason"], "rule_replaced");
        assert!(retired.copy.summary_zh.ends_with("原规则已停用。"));
        // The in-app entry of this incident closes instead of staying open.
        let in_app = store.pending_in_app_events().await.unwrap();
        assert_eq!(in_app.len(), 1);
        assert_eq!(in_app[0].transition, "resolved");
        assert_eq!(in_app[0].incident_id, retired.id);
        assert!(store.list_deliveries(10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn ssh_fd_recovery_requires_continuous_headroom_and_preserves_legacy_trigger() {
        let store = test_store("ssh-fd");
        let mut failure = condition();
        failure.kind = "ssh_emfile".into();
        failure.fingerprint = "ssh_emfile:router:router".into();
        failure.details = serde_json::json!({"newErrors":3});
        let event = store
            .reconcile_conditions("metrics".into(), vec![failure], 100, 300, no_delivery())
            .await
            .unwrap()
            .remove(0);
        let sample = |now, percent, previous| {
            store.reconcile_samples(
                "metrics".into(),
                AlertConditions::default(),
                now,
                300,
                no_delivery(),
                Some(crate::alerting::models::MetricsSample {
                    snapshot: None,
                    interval: 10,
                    fd_usage_percent: percent,
                    has_previous_process_sample: previous,
                    system_file_slots_available: Some(true),
                }),
            )
        };
        for (now, percent, previous) in [
            (200, Some(20.0), false),
            (210, None, true),
            (220, Some(98.0), true),
            (230, Some(20.0), true),
            (300, Some(20.0), true),
            (310, Some(20.0), true),
            (320, Some(20.0), true),
            (330, Some(20.0), true),
            (340, Some(20.0), true),
            (350, Some(20.0), true),
        ] {
            assert!(sample(now, percent, previous).await.unwrap().is_empty());
        }
        // The headroom check completes at 360. The resource recovery window
        // starts then, and still requires continuous samples.
        for now in (360..1260).step_by(10) {
            assert!(sample(now, Some(20.0), true).await.unwrap().is_empty());
        }
        let resolved = sample(1260, Some(20.0), true).await.unwrap().remove(0);
        assert_eq!(resolved.details["trigger"]["newErrors"], 3);
        let db = store.open().unwrap();
        db.execute("UPDATE alert_incidents SET details_json = '{\"reason\":\"condition_cleared\"}' WHERE id = ?1", [&event.incident_id]).unwrap();
        let historic = store.incident(event.incident_id).await.unwrap().unwrap();
        assert!(historic.copy.summary_zh.contains("3 次"));
        assert!(!historic.copy.summary_zh.contains("转发监听接入"));
    }

    #[test]
    fn phone_links_use_the_open_market_destination_or_incident_and_require_a_dashboard() {
        let mut conn = test_connection();
        init_alert_db(&conn).unwrap();
        let mut policy = no_delivery();
        let order = "a".repeat(48);
        let alert = AlertCondition {
            scope: "client".into(),
            kind: "market_voucher_dispute".into(),
            entity_kind: "voucher_order".into(),
            entity_id: Some(order.clone()),
            details: serde_json::json!({"orderId":order,"action":"late","faceMinor":5000,
                "quantity":1,"currency":"CNY","payMinor":18000,"buyer":"private@example.test","proof":"private-receipt"}),
            ..condition()
        };
        let tx = conn.transaction().unwrap();
        let mut event = create_incident_tx(&tx, &alert, Some("open"), 100, &policy).unwrap();
        let mut incident = load_incident_by_id_tx(&tx, &event.incident_id)
            .unwrap()
            .unwrap();
        let desk = format!(
            "{}/operations/?section=finance&view=vouchers&voucherOrder={order}",
            policy.dashboard_url
        );
        let metric = format!(
            "{}/metrics/?tab=alerts&incident={}",
            policy.dashboard_url, incident.id
        );
        for state in ["firing", "escalated", "reminder", "resolved"] {
            event.transition = state.into();
            event.details = if state == "resolved" {
                serde_json::json!({"trigger":alert.details,"durationSecs":300})
            } else {
                alert.details.clone()
            };
            let notice = compose_delivery_notice(&incident, &event, &policy);
            let href = if state == "resolved" { &metric } else { &desk };
            assert_eq!(&notice.href, href);
            for text in [
                notice.telegram_plain(),
                notice.telegram_markdown(),
                notice.bark_body_with_header(),
            ] {
                assert!(text.contains(href) && text.contains("¥180"));
                for field in [
                    "orderId",
                    "action:",
                    "faceMinor",
                    "payMinor",
                    "private",
                    "@",
                ] {
                    assert!(!text.contains(field), "{text}");
                }
            }
            let no_url = AlertDeliveryPolicy {
                dashboard_url: String::new(),
                ..policy.clone()
            };
            let notice = compose_delivery_notice(&incident, &event, &no_url);
            assert!(notice.href.is_empty());
            assert!(
                !notice.bark_body_with_header().contains("://")
                    && !notice.telegram_markdown().contains("查看详情")
            );
        }
        event.transition = "firing".into();
        policy.dashboard_url.push('/');
        for kind in [
            "market_share_daily_control_failed",
            "market_unknown",
            "host_cpu_pressure",
        ] {
            incident.kind = kind.into();
            assert_eq!(
                compose_delivery_notice(&incident, &event, &policy).href,
                metric
            );
        }
    }

    #[test]
    fn resolution_keeps_the_trigger_summary_and_nonnegative_duration_on_both_rows() {
        let mut conn = test_connection();
        init_alert_db(&conn).unwrap();
        let policy = no_delivery();
        let alert = AlertCondition {
            kind: "market_finance_critical_case".into(),
            scope: "client".into(),
            details: serde_json::json!({"summary":"Review order X."}),
            ..condition()
        };
        for (now, duration) in [(90, 0), (250, 150)] {
            let tx = conn.transaction().unwrap();
            let id = create_incident_tx(&tx, &alert, Some("open"), 100, &policy)
                .unwrap()
                .incident_id;
            let incident = load_incident_by_id_tx(&tx, &id).unwrap().unwrap();
            let resolution = resolve_incident_tx(
                &tx,
                &incident,
                Some("close"),
                "Closed",
                serde_json::json!({"summary":"Closed."}),
                now,
                &policy,
            )
            .unwrap()
            .unwrap();
            let stored: AlertIncident = load_incident_by_id_tx(&tx, &id).unwrap().unwrap().into();
            assert_eq!(resolution.details["durationSecs"], duration);
            assert_eq!(stored.details, resolution.details);
            assert_eq!(stored.details["summary"], "Closed.");
            assert!(
                stored
                    .copy
                    .summary_en
                    .starts_with("Original alert: Review order X. Handled.")
            );
        }
    }

    #[tokio::test]
    async fn metric_condition_opens_and_resolves_one_incident() {
        let store = test_store("reconcile");
        store
            .reconcile_conditions("metrics".into(), vec![condition()], 100, 300, no_delivery())
            .await
            .expect("open incident");
        store
            .reconcile_conditions("metrics".into(), Vec::new(), 110, 300, no_delivery())
            .await
            .expect("retain incident during recovery grace");
        assert_eq!(store.list_incidents(10, true).await.unwrap().len(), 1);
        let active = store.list_incidents(10, true).await.unwrap().remove(0);
        assert_eq!(active.details["recoveryMinutes"], 1);
        assert!(
            store
                .reconcile_conditions("metrics".into(), Vec::new(), 160, 300, no_delivery())
                .await
                .unwrap()
                .is_empty()
        );
        store
            .reconcile_conditions("metrics".into(), Vec::new(), 170, 300, no_delivery())
            .await
            .expect("resolve incident");
        let incidents = store
            .list_incidents(10, false)
            .await
            .expect("list incidents");
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].status, "resolved");
        assert_eq!(incidents[0].resolved_at, Some(170));
    }

    #[tokio::test]
    async fn recovery_resets_on_relapse_missing_data_and_sample_gaps() {
        let store = test_store("resource-recovery");
        let tick = |now, conditions: AlertConditions| {
            store.reconcile_conditions("metrics".into(), conditions, now, 3600, no_delivery())
        };
        let high = || vec![warning_condition()].into();
        assert!(tick(0, high()).await.unwrap().is_empty());
        let firing = tick(30, high()).await.unwrap().remove(0);
        let current = || store.incident(firing.incident_id.clone());
        for start in [60, 960, 1860, 2820] {
            for minute in 0..14 {
                assert!(
                    tick(start + minute * 60, AlertConditions::default())
                        .await
                        .unwrap()
                        .is_empty()
                );
            }
            let recovering = current().await.unwrap().unwrap();
            assert_eq!(recovering.details["evaluation"], "recovering");
            assert_eq!(recovering.details["recoveryMinutes"], 15);
            match start {
                60 => {
                    assert!(tick(900, high()).await.unwrap().is_empty());
                    let again = current().await.unwrap().unwrap();
                    assert!(again.details.get("evaluation").is_none());
                    assert!(again.details.get("recoveryMinutes").is_none());
                }
                960 => {
                    let mut missing = AlertConditions::default();
                    missing.unavailable.insert(recovering.fingerprint);
                    assert!(tick(1800, missing).await.unwrap().is_empty());
                    let held = current().await.unwrap().unwrap();
                    assert_eq!(held.details["evaluation"], "unavailable");
                    assert!(held.details.get("recoveryMinutes").is_none());
                    assert_eq!((held.last_seen_at, held.occurrence_count), (900, 2));
                }
                // No sample from 2640 to 2820. The timer must restart.
                _ => {}
            }
        }
        assert!(
            tick(3660, AlertConditions::default())
                .await
                .unwrap()
                .is_empty()
        );
        let resolved = tick(3720, AlertConditions::default())
            .await
            .unwrap()
            .remove(0);
        assert_eq!(resolved.transition, "resolved");
        assert_eq!(resolved.incident_id, firing.incident_id);
        assert!(tick(3730, high()).await.unwrap().is_empty());
        let next = tick(3760, high()).await.unwrap().remove(0);
        assert_eq!(next.transition, "firing");
        assert_ne!(next.incident_id, firing.incident_id);
    }

    #[tokio::test]
    async fn late_samples_still_fire_but_never_count_as_recovery() {
        let store = test_store("late-samples");
        let sample = |firing: Vec<AlertCondition>, now, snapshot| {
            store.reconcile_samples(
                "metrics".into(),
                firing.into(),
                now,
                3600,
                no_delivery(),
                Some(crate::alerting::models::MetricsSample {
                    snapshot,
                    interval: 5,
                    fd_usage_percent: Some(1.0),
                    has_previous_process_sample: true,
                    system_file_slots_available: Some(true),
                }),
            )
        };
        let critical = || {
            let mut condition = warning_condition();
            condition.severity = "critical".into();
            condition
        };
        let mut limited = condition();
        limited.fingerprint = "llm_rate_limit:router:router".into();
        limited.kind = "llm_rate_limit".into();
        assert!(
            sample(vec![critical()], 100, None)
                .await
                .unwrap()
                .is_empty()
        );
        // Memory exhaustion can delay a 5 second sample by a minute.
        let fired = sample(vec![critical(), limited.clone()], 160, None)
            .await
            .unwrap();
        assert_eq!(fired[0].severity, "critical");
        sample(vec![critical(), limited], 190, None).await.unwrap();
        for now in (250..=1450).step_by(60) {
            assert!(sample(Vec::new(), now, None).await.unwrap().is_empty());
        }
        let active = store.list_incidents(10, true).await.unwrap();
        assert_eq!(active.len(), 2);
        for incident in active {
            let expected = if incident.kind == "llm_rate_limit" {
                "unavailable"
            } else {
                "recovering"
            };
            assert_eq!(incident.details["evaluation"], expected);
        }
    }

    #[tokio::test]
    async fn clock_step_back_discards_timers_dated_in_the_future() {
        let store = test_store("clock-step-back");
        let tick = |conditions: Vec<AlertCondition>, now| {
            store.reconcile_conditions("metrics".into(), conditions, now, 3600, no_delivery())
        };
        tick(vec![warning_condition()], 5_000).await.unwrap();
        assert_eq!(
            tick(vec![warning_condition()], 5_030).await.unwrap().len(),
            1
        );
        for now in (5_040..5_900).step_by(60) {
            assert!(tick(Vec::new(), now).await.unwrap().is_empty());
        }
        // The clock steps back while the fault is present again.
        assert!(
            tick(vec![warning_condition()], 5_870)
                .await
                .unwrap()
                .is_empty()
        );
        for now in (5_930..6_830).step_by(60) {
            assert!(tick(Vec::new(), now).await.unwrap().is_empty());
        }
        assert_eq!(
            tick(Vec::new(), 6_830).await.unwrap()[0].transition,
            "resolved"
        );
    }

    #[tokio::test]
    async fn init_appends_only_missing_reopened_events_without_deliveries() {
        let store = test_store("repair-reopened");
        let conn = store.open().unwrap();
        conn.execute_batch(
            "INSERT INTO alert_incidents (id, fingerprint, scope, kind, entity_kind, severity,
                status, title, message, started_at, last_seen_at, last_transition_at, resolved_at)
             VALUES ('active','a','clock','router_clock_assurance_lost','router','warning',
                     'firing','a','a',10,60,50,NULL),
                    ('closed','b','metrics','host_cpu_pressure','router','warning',
                     'resolved','b','b',10,20,20,20),
                    ('correct','c','metrics','host_memory_pressure','router','critical',
                     'firing','c','c',10,30,30,NULL);
             INSERT INTO alert_transitions (id,incident_id,transition,severity,message,occurred_at,in_app_synced_at)
             VALUES ('1','active','firing','warning','a',100,101),
                    ('2','active','resolved','warning','a',20,21),
                    ('3','active','reminder','warning','a',60,NULL),
                    ('4','closed','resolved','warning','b',20,21),
                    ('5','correct','resolved','warning','c',100,101),
                    ('6','correct','escalated','critical','c',30,31);"
        ).unwrap();
        init_alert_db(&conn).unwrap();
        init_alert_db(&conn).unwrap();
        let pending = store.pending_in_app_events().await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].incident_id, "active");
        assert_eq!(pending[0].transition, "reopened");
        assert_eq!(pending[0].occurred_at, 50);
        assert!(store.list_deliveries(10).await.unwrap().is_empty());
        assert_eq!(
            store
                .incident("closed".into())
                .await
                .unwrap()
                .unwrap()
                .resolved_at,
            Some(20)
        );
    }

    #[tokio::test]
    async fn metrics_and_clock_reminders_only_add_duration_to_the_transition() {
        let dir = crate::test_support::TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("metrics.db"));
        for (scope, kind) in [
            ("metrics", "route_lifecycle"),
            ("clock", "router_clock_skew"),
        ] {
            let input = AlertCondition {
                scope: scope.into(),
                kind: kind.into(),
                fingerprint: kind.into(),
                ..condition()
            };
            let observe = |now| {
                store.reconcile_conditions(
                    scope.into(),
                    vec![input.clone()],
                    now,
                    300,
                    no_delivery(),
                )
            };
            let firing = observe(100).await.unwrap();
            let id = firing[0].incident_id.clone();
            assert!(
                store
                    .remind_signals(400, 300, no_delivery())
                    .await
                    .unwrap()
                    .is_empty()
            );
            for elapsed in [300, 900] {
                assert!(observe(100 + elapsed - 1).await.unwrap().is_empty());
                let due = observe(100 + elapsed).await.unwrap();
                assert_eq!(due.len(), 1);
                assert_eq!(due[0].transition, "reminder");
                let mut expected = input.details.clone();
                expected["durationSecs"] = elapsed.into();
                assert_eq!(due[0].details, expected);
            }
            assert_eq!(
                store.incident(id).await.unwrap().unwrap().details,
                input.details
            );
        }
    }

    #[tokio::test]
    async fn critical_reminders_back_off_and_warning_reminders_stay_quiet() {
        let store = test_store("reminder-backoff");
        store
            .reconcile_conditions("metrics".into(), vec![condition()], 100, 300, no_delivery())
            .await
            .unwrap();
        for now in [400, 699, 1_000] {
            store
                .reconcile_conditions("metrics".into(), vec![condition()], now, 300, no_delivery())
                .await
                .unwrap();
        }
        let conn = store.open().unwrap();
        let reminders = conn
            .query_row(
                "SELECT COUNT(*) FROM alert_transitions WHERE transition = 'reminder'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(reminders, 2);

        let warning_store = test_store("warning-no-reminders");
        let warning = warning_condition();
        for now in [2_000, 2_030, 10_000] {
            warning_store
                .reconcile_conditions(
                    "metrics".into(),
                    vec![warning.clone()],
                    now,
                    300,
                    no_delivery(),
                )
                .await
                .unwrap();
        }
        let warning_conn = warning_store.open().unwrap();
        let warning_reminders = warning_conn
            .query_row(
                "SELECT COUNT(*) FROM alert_transitions WHERE transition = 'reminder'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(warning_reminders, 0);
    }

    #[tokio::test]
    async fn source_event_is_idempotent() {
        let store = test_store("signal-dedupe");
        let signal = OperatorAlertSignal {
            source_event_id: "client_presence:offline:one:1".into(),
            fingerprint: "client_offline:client:one".into(),
            transition: "firing".into(),
            kind: "client_offline".into(),
            entity_kind: "client".into(),
            entity_id: Some("one".into()),
            severity: "critical".into(),
            title: "Client offline".into(),
            message: "Client one is offline".into(),
            details: serde_json::json!({}),
            occurred_at: 100,
            attempts: 1,
        };
        assert!(
            store
                .ingest_signal(signal.clone(), no_delivery())
                .await
                .expect("first signal")
                .is_some()
        );
        assert!(
            store
                .ingest_signal(signal, no_delivery())
                .await
                .expect("duplicate signal")
                .is_none()
        );
        assert_eq!(store.list_incidents(10, true).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn acknowledgement_and_silence_do_not_resolve_active_incident() {
        let store = test_store("operator-state");
        store
            .reconcile_conditions("metrics".into(), vec![condition()], 100, 300, no_delivery())
            .await
            .unwrap();
        let incident = store.list_incidents(1, true).await.unwrap().remove(0);
        let acknowledged = store
            .acknowledge(
                incident.id.clone(),
                "admin@example.com".into(),
                Some("checking".into()),
                110,
            )
            .await
            .unwrap();
        assert_eq!(acknowledged.status, "acknowledged");
        let silenced = store
            .silence(incident.id, "admin@example.com".into(), None, 120, 600)
            .await
            .unwrap();
        assert_eq!(silenced.status, "silenced");
        assert!(silenced.resolved_at.is_none());
    }

    #[tokio::test]
    async fn delivery_is_frozen_and_claimed_once() {
        let store = test_store("delivery");
        let policy = AlertDeliveryPolicy {
            enabled: true,
            dashboard_url: "https://router.example.com".into(),
            region: String::new(),
            channels: vec![AlertChannelPolicy {
                channel: "telegram".into(),
                min_severity: "warning".into(),
            }],
        };
        store
            .reconcile_conditions("metrics".into(), vec![condition()], 100, 300, policy)
            .await
            .unwrap();
        let claim = store
            .claim_delivery("worker".into(), 100, 30)
            .await
            .unwrap()
            .expect("claim delivery");
        assert_eq!(claim.channel, "telegram");
        assert!(
            claim.payload_text.contains("SSH 路由生命周期不一致"),
            "payload: {}",
            claim.payload_text
        );
        assert!(
            store
                .claim_delivery("worker".into(), 101, 30)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_tap_opens_the_order_while_the_alert_is_open_and_the_alert_once_resolved() {
        let store = test_store("delivery-path");
        let policy = AlertDeliveryPolicy {
            enabled: true,
            dashboard_url: "https://router.example.com/".into(),
            region: String::new(),
            channels: vec![AlertChannelPolicy {
                channel: "bark".into(),
                min_severity: "warning".into(),
            }],
        };
        let order = "c".repeat(48);
        let mut paths = Vec::new();
        for (transition, at) in [("firing", 100), ("resolved", 110)] {
            let signal = OperatorAlertSignal {
                source_event_id: format!("voucher:{transition}"),
                fingerprint: "market:voucher_dispute".into(),
                transition: transition.into(),
                kind: "market_voucher_dispute".into(),
                entity_kind: "voucher_order".into(),
                entity_id: Some(order.clone()),
                severity: "warning".into(),
                title: "Voucher dispute".into(),
                message: "Voucher dispute".into(),
                details: serde_json::json!({"orderId": order, "action": "late"}),
                occurred_at: at,
                attempts: 0,
            };
            store.ingest_signal(signal, policy.clone()).await.unwrap();
            let claim = store
                .claim_delivery("w".into(), at, 30)
                .await
                .unwrap()
                .expect(transition);
            let url = crate::alerting::alert_url(&policy.dashboard_url, &claim.path);
            assert!(claim.payload_text.contains(&url));
            assert!(crate::alerting::alert_url(" ", &claim.path).is_empty());
            paths.push((claim.path, claim.incident_id));
        }
        assert_eq!(
            paths[0].0,
            format!("/operations/?section=finance&view=vouchers&voucherOrder={order}")
        );
        assert_eq!(
            paths[1].0,
            format!("/metrics/?tab=alerts&incident={}", paths[1].1)
        );
    }

    #[tokio::test]
    async fn expired_claim_cannot_overwrite_reclaimed_delivery() {
        let store = test_store("delivery-reclaim");
        let policy = AlertDeliveryPolicy {
            enabled: true,
            dashboard_url: "https://router.example.com".into(),
            region: String::new(),
            channels: vec![AlertChannelPolicy {
                channel: "telegram".into(),
                min_severity: "warning".into(),
            }],
        };
        store
            .reconcile_conditions("metrics".into(), vec![condition()], 100, 300, policy)
            .await
            .unwrap();
        let stale = store
            .claim_delivery("worker-one".into(), 100, 10)
            .await
            .unwrap()
            .expect("first claim");
        let current = store
            .claim_delivery("worker-two".into(), 111, 10)
            .await
            .unwrap()
            .expect("reclaimed delivery");

        store
            .finish_delivery(
                stale,
                AlertDeliveryResult::Sent {
                    provider_message_id: Some("stale".into()),
                    http_status: Some(200),
                },
                112,
            )
            .await
            .unwrap();
        let claimed = store.list_deliveries(1).await.unwrap().remove(0);
        assert_eq!(claimed.status, "claimed");
        assert_eq!(claimed.attempts, 2);

        store
            .finish_delivery(
                current,
                AlertDeliveryResult::Retry {
                    error: "temporary".into(),
                    failure_code: Some("api_timeout".into()),
                    failure_hint: Some("retry later".into()),
                    failure_details: None,
                    next_attempt_at: 130,
                    http_status: Some(503),
                },
                113,
            )
            .await
            .unwrap();
        let retried = store.list_deliveries(1).await.unwrap().remove(0);
        assert_eq!(retried.status, "retry");
        assert_eq!(retried.next_attempt_at, Some(130));
    }

    #[tokio::test]
    async fn channel_tests_drive_latest_channel_state() {
        let store = test_store("channel-activity");
        store
            .record_channel_test(
                "secondary".into(),
                false,
                None,
                Some(409),
                Some("temporary provider failure".into()),
                Some("api_endpoint_unreachable".into()),
                Some("check DNS".into()),
                Some(serde_json::json!({"resolvedAddresses": ["192.0.2.1"]})),
                100,
            )
            .await
            .unwrap();
        let failed = store.channel_activity().await.unwrap();
        let failed_activity = failed.get("secondary").expect("failed activity");
        assert_eq!(failed_activity.last_attempt_at, Some(100));
        assert_eq!(failed_activity.last_success_at, None);
        assert_eq!(
            failed_activity.last_error.as_deref(),
            Some("temporary provider failure")
        );
        assert_eq!(
            failed_activity.failure_code.as_deref(),
            Some("api_endpoint_unreachable")
        );
        assert_eq!(failed_activity.failure_hint.as_deref(), Some("check DNS"));
        assert_eq!(
            failed_activity.failure_details,
            Some(serde_json::json!({"resolvedAddresses": ["192.0.2.1"]}))
        );

        store
            .record_channel_test(
                "secondary".into(),
                true,
                Some("message-one".into()),
                Some(200),
                None,
                None,
                None,
                None,
                110,
            )
            .await
            .unwrap();
        let recovered = store.channel_activity().await.unwrap();
        let recovered_activity = recovered.get("secondary").expect("recovered activity");
        assert_eq!(recovered_activity.last_attempt_at, Some(110));
        assert_eq!(recovered_activity.last_success_at, Some(110));
        assert_eq!(recovered_activity.last_error, None);
        assert_eq!(recovered_activity.failure_code, None);
    }

    #[tokio::test]
    async fn newer_transition_supersedes_stale_delivery_and_preserves_recovery_channel() {
        let store = test_store("delivery-superseded");
        let policy = AlertDeliveryPolicy {
            enabled: true,
            dashboard_url: "https://router.example.com".into(),
            region: String::new(),
            channels: vec![AlertChannelPolicy {
                channel: "telegram".into(),
                min_severity: "critical".into(),
            }],
        };
        let mut critical = condition();
        critical.severity = "critical".into();
        store
            .reconcile_conditions("metrics".into(), vec![critical], 100, 300, policy.clone())
            .await
            .unwrap();

        let mut warning = condition();
        warning.severity = "warning".into();
        store
            .reconcile_conditions("metrics".into(), vec![warning], 110, 300, policy.clone())
            .await
            .unwrap();
        store
            .reconcile_conditions("metrics".into(), Vec::new(), 120, 300, policy.clone())
            .await
            .unwrap();
        store
            .reconcile_conditions("metrics".into(), Vec::new(), 180, 300, policy)
            .await
            .unwrap();

        let deliveries = store.list_deliveries(10).await.unwrap();
        assert_eq!(deliveries.len(), 2);
        let stale = deliveries
            .iter()
            .find(|delivery| delivery.status == "superseded")
            .expect("stale firing delivery must be superseded");
        assert!(store.retry_delivery(stale.id.clone(), 181).await.is_err());
        let recovery = store
            .claim_delivery("worker".into(), 180, 30)
            .await
            .unwrap()
            .expect("recovery delivery must retain the previously targeted channel");
        assert!(
            recovery.payload_text.contains("已恢复"),
            "payload: {}",
            recovery.payload_text
        );

        let counts = store.overview_counts().await.unwrap();
        assert_eq!(counts.active, 0);
        assert_eq!(counts.critical, 0);
        assert_eq!(counts.resolved, 1);
        assert_eq!(counts.failed_deliveries, 0);
    }
}
