//! A successful request through a Share is health evidence. Any request that
//! reached upstream and completed counts: any App, model, bound account or
//! caller, including tests and probes. Local answers (model catalogs, health
//! endpoints, count_tokens) never reach this module.
//!
//! Two effects, both owned here:
//! - The first success inside a UTC half-hour slot closes that slot as a
//!   `request` observation, so the scheduled probe is skipped. A later success
//!   also overrides a failed probe in the same slot (the failed observation
//!   stays referenced as history). A later failure never reopens the slot.
//! - The latest successes feed the cold-start display (1–2 yellow, 3 green
//!   within 65 minutes) until the epoch has probe evidence or warms up.
use super::*;
use std::sync::{Mutex as StdMutex, OnceLock};

const SLOT_SECONDS: i64 = 30 * 60;
/// Same freshness window as the display (`model_health::FRESH_FOR_SECS`).
pub(crate) const REQUEST_EVIDENCE_FRESH_SECS: i64 = 65 * 60;
/// Successes needed before a cold epoch shows green.
pub(crate) const WARM_SUCCESS_COUNT: usize = 3;
/// Server-synced logs may arrive after their slot ended.
const LATE_EVIDENCE_SECS: i64 = 15 * 60;
/// Throttle for refreshing the evidence row once a slot is settled.
const SETTLED_REFRESH_SECS: i64 = 60;
const MAX_REQUEST_ID_LEN: usize = 160;
const MAX_LABEL_LEN: usize = 160;
const DEFAULT_PROBE_DEFER_SECS: i64 = 20 * 60;
/// A probe claimed at this offset still has the 7-minute batch budget before
/// the slot's 5-minute result grace ends.
const MAX_PROBE_DEFER_SECS: i64 = 23 * 60;
pub(crate) const REQUEST_VERIFIED_REASON: &str = "request_verified";
pub(crate) const REQUEST_WARMING_REASON: &str = "request_warming";
pub(crate) const REQUEST_SLOT_SOURCE_PREFIX: &str = "tokenswitch-router-request:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestHealthSource {
    RouterProxy,
    ServerLog,
}

impl RequestHealthSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::RouterProxy => "router_proxy",
            Self::ServerLog => "server_log",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RequestHealthEvidence {
    pub share_id: String,
    /// When the request completed (unix seconds).
    pub at: i64,
    pub request_id: String,
    pub app_type: Option<String>,
    pub model: Option<String>,
    pub source: RequestHealthSource,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RequestHealthSettings {
    /// `TOKENSWITCH_ROUTER_SHARE_HEALTH_REQUEST_EVIDENCE` (default on). Off
    /// restores probe-only slots and the slot-start probe schedule.
    pub slots_enabled: bool,
    /// `TOKENSWITCH_ROUTER_SHARE_HEALTH_PROBE_DEFER_SECS` (default 1200).
    pub probe_defer_secs: i64,
}

pub(crate) fn settings() -> RequestHealthSettings {
    static SETTINGS: OnceLock<RequestHealthSettings> = OnceLock::new();
    *SETTINGS.get_or_init(|| {
        let slots_enabled = std::env::var("TOKENSWITCH_ROUTER_SHARE_HEALTH_REQUEST_EVIDENCE")
            .ok()
            .and_then(|value| match value.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Some(true),
                "0" | "false" | "no" | "off" => Some(false),
                _ => None,
            })
            .unwrap_or(true);
        let probe_defer_secs = std::env::var("TOKENSWITCH_ROUTER_SHARE_HEALTH_PROBE_DEFER_SECS")
            .ok()
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(DEFAULT_PROBE_DEFER_SECS)
            .clamp(0, MAX_PROBE_DEFER_SECS);
        RequestHealthSettings {
            slots_enabled,
            probe_defer_secs,
        }
    })
}

/// Process-local throttle so a busy Share does not open a write transaction
/// per request. Losing it (restart) only costs one extra write.
#[derive(Debug, Default)]
pub(crate) struct RequestHealthCache {
    entries: StdMutex<HashMap<String, CacheEntry>>,
}

#[derive(Debug, Clone, Copy)]
struct CacheEntry {
    settled_slot: i64,
    saturated_until: i64,
    touched_at: i64,
}

impl RequestHealthCache {
    fn should_skip(&self, share_id: &str, slot: i64, now: i64) -> bool {
        let Ok(entries) = self.entries.lock() else {
            return false;
        };
        entries.get(share_id).is_some_and(|entry| {
            entry.settled_slot == slot
                && now < entry.saturated_until
                && now.saturating_sub(entry.touched_at) < SETTLED_REFRESH_SECS
        })
    }

    fn remember(&self, share_id: &str, outcome: &RecordOutcome, now: i64) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        if entries.len() > 50_000 {
            entries.retain(|_, entry| now.saturating_sub(entry.touched_at) < SLOT_SECONDS);
        }
        match outcome.settled_slot {
            Some(slot) => {
                entries.insert(
                    share_id.to_owned(),
                    CacheEntry {
                        settled_slot: slot,
                        saturated_until: outcome.saturated_until,
                        touched_at: now,
                    },
                );
            }
            None => {
                entries.remove(share_id);
            }
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RecordOutcome {
    /// The evidence slot is closed (or has nothing to close).
    pub settled_slot: Option<i64>,
    /// Until when the latest three successes are all still fresh.
    pub saturated_until: i64,
    /// This call wrote or overrode the slot.
    pub slot_written: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SuccessMark {
    at: i64,
    id: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RequestEvidenceRow {
    pub fresh_count: usize,
    pub last_success_at: i64,
    pub last_app_type: Option<String>,
    pub last_model: Option<String>,
}

fn floor_slot(timestamp: i64) -> i64 {
    timestamp.div_euclid(SLOT_SECONDS) * SLOT_SECONDS
}

fn bounded_label(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(MAX_LABEL_LEN).collect())
}

/// The open probe epoch, or the Share config revision when the Share has no
/// executable probe. A new scope resets the cold-start counter.
pub(crate) fn evidence_scope_key(
    conn: &Connection,
    share_id: &str,
) -> Result<Option<String>, AppError> {
    if let Some(epoch) = read_open_share_model_probe_epoch(conn, share_id)? {
        return Ok(Some(epoch.epoch_id));
    }
    conn.query_row(
        "SELECT config_revision FROM shares INDEXED BY shares_request_meta WHERE share_id = ?1",
        params![share_id],
        |row| row.get::<_, i64>(0),
    )
    .optional()
    .map(|revision| revision.map(|revision| format!("rev:{revision}")))
    .map_err(|error| AppError::Internal(format!("read Share evidence scope failed: {error}")))
}

/// An epoch is warm once it has any probe observation (including a failed
/// probe later overridden) or once request evidence reached green.
pub(crate) fn epoch_has_probe_observation(
    conn: &Connection,
    share_id: &str,
    epoch_id: &str,
) -> Result<bool, AppError> {
    conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM share_model_health_slots s
             JOIN share_model_probe_observations o
               ON o.observation_id = s.observation_id
               OR o.observation_id = s.superseded_observation_id
             WHERE s.share_id = ?1 AND s.probe_epoch_id = ?2
               AND o.evidence_kind = 'probe'
         )",
        params![share_id, epoch_id],
        |row| row.get::<_, bool>(0),
    )
    .map_err(|error| AppError::Internal(format!("read probe evidence for epoch failed: {error}")))
}

pub(crate) fn epoch_is_warm(
    conn: &Connection,
    share_id: &str,
    epoch_id: &str,
) -> Result<bool, AppError> {
    if epoch_has_probe_observation(conn, share_id, epoch_id)? {
        return Ok(true);
    }
    let warmed: Option<i64> = conn
        .query_row(
            "SELECT warmed_at FROM share_request_health_evidence
             WHERE share_id = ?1 AND scope_key = ?2",
            params![share_id, epoch_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| AppError::Internal(format!("read warmed epoch failed: {error}")))?
        .flatten();
    Ok(warmed.is_some())
}

pub(crate) fn read_evidence(
    conn: &Connection,
    share_id: &str,
    scope_key: &str,
    now: i64,
) -> Result<Option<RequestEvidenceRow>, AppError> {
    let row = conn
        .query_row(
            "SELECT success_times_json, last_success_at, last_app_type, last_model
             FROM share_request_health_evidence
             WHERE share_id = ?1 AND scope_key = ?2",
            params![share_id, scope_key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|error| {
            AppError::Internal(format!("read request health evidence failed: {error}"))
        })?;
    let Some((times, last_success_at, last_app_type, last_model)) = row else {
        return Ok(None);
    };
    let marks = parse_marks(&times);
    Ok(Some(RequestEvidenceRow {
        fresh_count: fresh_marks(&marks, now).count(),
        last_success_at,
        last_app_type,
        last_model,
    }))
}

fn parse_marks(json: &str) -> Vec<SuccessMark> {
    serde_json::from_str::<Vec<SuccessMark>>(json).unwrap_or_default()
}

fn fresh_marks(marks: &[SuccessMark], now: i64) -> impl Iterator<Item = &SuccessMark> {
    marks
        .iter()
        .filter(move |mark| mark.at > now - REQUEST_EVIDENCE_FRESH_SECS && mark.at <= now)
}

/// Keep the latest `WARM_SUCCESS_COUNT` distinct requests, newest first.
fn merge_mark(mut marks: Vec<SuccessMark>, mark: SuccessMark) -> Vec<SuccessMark> {
    if !marks.iter().any(|existing| existing.id == mark.id) {
        marks.push(mark);
    }
    marks.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
    marks.truncate(WARM_SUCCESS_COUNT);
    marks
}

fn saturated_until(marks: &[SuccessMark], now: i64) -> i64 {
    let fresh = fresh_marks(marks, now).collect::<Vec<_>>();
    if fresh.len() < WARM_SUCCESS_COUNT {
        return 0;
    }
    fresh
        .iter()
        .map(|mark| mark.at)
        .min()
        .unwrap_or(0)
        .saturating_add(REQUEST_EVIDENCE_FRESH_SECS)
}

struct SlotEpoch {
    epoch_id: String,
    input: ShareModelProbeEpochInput,
}

fn epoch_covering_slot(
    conn: &Connection,
    share_id: &str,
    slot: i64,
) -> Result<Option<SlotEpoch>, AppError> {
    conn.query_row(
        "SELECT epoch_id, app_type, api_type, provider_id, provider_name, capacity_pool_id,
                requested_model, wire_model, policy_mode, health_fingerprint
         FROM share_model_probe_epochs
         WHERE share_id = ?1 AND evidence_version = 2
           AND starts_at_slot <= ?2 AND (ends_at_slot IS NULL OR ends_at_slot > ?2)
         ORDER BY starts_at_slot DESC LIMIT 1",
        params![share_id, slot],
        |row| {
            Ok(SlotEpoch {
                epoch_id: row.get(0)?,
                input: ShareModelProbeEpochInput {
                    app_type: row.get(1)?,
                    api_type: row.get(2)?,
                    provider_id: row.get(3)?,
                    provider_name: row.get(4)?,
                    capacity_pool_id: row.get(5)?,
                    requested_model: row.get(6)?,
                    wire_model: row.get(7)?,
                    policy_mode: row.get(8)?,
                    health_fingerprint: row.get(9)?,
                },
            })
        },
    )
    .optional()
    .map_err(|error| AppError::Internal(format!("read epoch for request evidence failed: {error}")))
}

/// Shared per capacity pool and slot, like a probe observation, so Shares on
/// one upstream account are counted once by provider rank.
fn request_observation_id(capacity_pool_id: &str, slot: i64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"tokenswitch-share-request-health-v1\n");
    hasher.update(capacity_pool_id.as_bytes());
    hasher.update(b"\n");
    hasher.update(slot.to_string().as_bytes());
    hex::encode(hasher.finalize())
}

/// Slots this evidence may still settle: the current slot, or the previous
/// one while late Server logs are accepted.
fn slot_accepts_evidence(slot: i64, now: i64) -> bool {
    let current = floor_slot(now);
    slot == current
        || (slot == current - SLOT_SECONDS && now < slot + SLOT_SECONDS + LATE_EVIDENCE_SECS)
}

pub(crate) fn record_request_health_tx(
    conn: &Connection,
    evidence: &RequestHealthEvidence,
    now: i64,
    slots_enabled: bool,
) -> Result<RecordOutcome, AppError> {
    let request_id = evidence.request_id.trim();
    if request_id.is_empty()
        || request_id.len() > MAX_REQUEST_ID_LEN
        || evidence.at <= now - REQUEST_EVIDENCE_FRESH_SECS
        || evidence.at > now + 5
    {
        return Ok(RecordOutcome::default());
    }
    let at = evidence.at.min(now);
    let share = conn
        .query_row(
            "SELECT installation_id, share_status FROM shares INDEXED BY shares_request_meta WHERE share_id = ?1",
            params![evidence.share_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(|error| AppError::Internal(format!("read Share for request evidence: {error}")))?;
    let Some((installation_id, share_status)) = share else {
        return Ok(RecordOutcome::default());
    };
    if share_status != "active" {
        return Ok(RecordOutcome::default());
    }
    let Some(scope_key) = evidence_scope_key(conn, &evidence.share_id)? else {
        return Ok(RecordOutcome::default());
    };
    let app_type = bounded_label(evidence.app_type.clone());
    let model = bounded_label(evidence.model.clone());

    // 1. Cold-start evidence row.
    let existing = conn
        .query_row(
            "SELECT scope_key, success_times_json, last_success_at, warmed_at
             FROM share_request_health_evidence WHERE share_id = ?1",
            params![evidence.share_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|error| AppError::Internal(format!("read request health evidence: {error}")))?;
    let (marks, last_success_at, warmed_at) = match existing {
        Some((existing_scope, times, last, warmed)) if existing_scope == scope_key => {
            (parse_marks(&times), last, warmed)
        }
        _ => (Vec::new(), 0, None),
    };
    let marks = merge_mark(
        marks,
        SuccessMark {
            at,
            id: request_id.to_owned(),
        },
    );
    let is_epoch_scope = !scope_key.starts_with("rev:");
    let warmed_at = warmed_at.or_else(|| {
        (is_epoch_scope && fresh_marks(&marks, now).count() >= WARM_SUCCESS_COUNT).then_some(now)
    });
    let newest = at >= last_success_at;
    conn.execute(
        "INSERT INTO share_request_health_evidence (
            share_id, scope_key, success_times_json, last_success_at, last_request_id,
            last_app_type, last_model, last_source, warmed_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(share_id) DO UPDATE SET
            scope_key = excluded.scope_key,
            success_times_json = excluded.success_times_json,
            last_success_at = excluded.last_success_at,
            last_request_id = CASE WHEN ?11 THEN excluded.last_request_id
                                   ELSE share_request_health_evidence.last_request_id END,
            last_app_type = CASE WHEN ?11 THEN excluded.last_app_type
                                 ELSE share_request_health_evidence.last_app_type END,
            last_model = CASE WHEN ?11 THEN excluded.last_model
                              ELSE share_request_health_evidence.last_model END,
            last_source = CASE WHEN ?11 THEN excluded.last_source
                               ELSE share_request_health_evidence.last_source END,
            warmed_at = excluded.warmed_at,
            updated_at = excluded.updated_at",
        params![
            evidence.share_id,
            scope_key,
            serde_json::to_string(&marks).unwrap_or_else(|_| "[]".into()),
            last_success_at.max(at),
            request_id,
            app_type,
            model,
            evidence.source.as_str(),
            warmed_at,
            now,
            newest,
        ],
    )
    .map_err(|error| AppError::Internal(format!("write request health evidence: {error}")))?;

    let mut outcome = RecordOutcome {
        settled_slot: None,
        saturated_until: saturated_until(&marks, now),
        slot_written: false,
    };

    // 2. Slot evidence.
    let slot = floor_slot(at);
    if !slots_enabled || !slot_accepts_evidence(slot, now) {
        // Disabled: nothing to close. Too old: let a later success retry.
        outcome.settled_slot = (!slots_enabled).then_some(slot);
        return Ok(outcome);
    }
    let Some(epoch) = epoch_covering_slot(conn, &evidence.share_id, slot)? else {
        // No executable probe: nothing to close, only the display counter.
        outcome.settled_slot = Some(slot);
        return Ok(outcome);
    };
    let current = conn
        .query_row(
            "SELECT status, outcome, observation_id FROM share_model_health_slots
             WHERE share_id = ?1 AND slot_start = ?2",
            params![evidence.share_id, slot],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|error| AppError::Internal(format!("read slot for request evidence: {error}")))?;
    if current
        .as_ref()
        .is_some_and(|(status, slot_outcome, _)| status != "pending" && slot_outcome == "success")
    {
        outcome.settled_slot = Some(slot);
        return Ok(outcome);
    }
    let superseded = current
        .as_ref()
        .filter(|(_, slot_outcome, _)| slot_outcome == "failure")
        .and_then(|(_, _, observation_id)| observation_id.clone());
    let input = &epoch.input;
    let observation_id = request_observation_id(&input.capacity_pool_id, slot);
    conn.execute(
        "INSERT INTO share_model_probe_observations (
            observation_id, installation_id, cycle_id, slot_start, capacity_pool_id,
            app_type, api_type, provider_id, provider_name, health_fingerprint,
            requested_model, actual_model, status, outcome, failure_domain,
            reason_code, status_code, latency_ms, checked_at, evidence_scope,
            evidence_version, created_at, evidence_kind, evidence_source,
            evidence_request_id, evidence_app_type, evidence_model
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'success', 'success', NULL,
            ?13, NULL, 0, ?14, 'provider_runtime', 2, ?15, 'request', ?16, ?17, ?18, ?19
         )
         ON CONFLICT(observation_id) DO NOTHING",
        params![
            observation_id,
            installation_id,
            format!("utc-{slot}"),
            slot,
            input.capacity_pool_id,
            input.app_type,
            input.api_type,
            input.provider_id,
            input.provider_name,
            input.health_fingerprint,
            input.requested_model,
            input.wire_model,
            REQUEST_VERIFIED_REASON,
            at,
            now,
            evidence.source.as_str(),
            request_id,
            app_type,
            model,
        ],
    )
    .map_err(|error| AppError::Internal(format!("record request health observation: {error}")))?;
    let source = format!("{REQUEST_SLOT_SOURCE_PREFIX}{}", evidence.source.as_str());
    conn.execute(
        "INSERT INTO share_model_health_slots (
            share_id, slot_start, claim_token, claimed_at, app_type, api_type,
            requested_model, actual_model, status, status_code, latency_ms,
            provider_id, provider_name, policy_mode, health_fingerprint,
            error_category, error_message, checked_at, source, updated_at,
            observation_id, probe_epoch_id, outcome, failure_domain, reason_code,
            evidence_scope, evidence_version, superseded_observation_id
         ) VALUES (
            ?1, ?2, 'request-evidence', ?3, ?4, ?5, ?6, ?7, 'success', NULL, 0,
            ?8, ?9, ?10, ?11, NULL, NULL, ?12, ?13, ?3, ?14, ?15, 'success', NULL, ?16,
            'provider_runtime', 2, ?17
         )
         ON CONFLICT(share_id, slot_start) DO UPDATE SET
            -- Keep the in-flight probe's claim token: its late result is
            -- then kept as history (`finish_share_model_health_slot`).
            app_type = excluded.app_type,
            api_type = excluded.api_type,
            requested_model = excluded.requested_model,
            actual_model = excluded.actual_model,
            status = 'success',
            status_code = NULL,
            latency_ms = 0,
            provider_id = excluded.provider_id,
            provider_name = excluded.provider_name,
            policy_mode = excluded.policy_mode,
            health_fingerprint = excluded.health_fingerprint,
            error_category = NULL,
            error_message = NULL,
            checked_at = excluded.checked_at,
            source = excluded.source,
            updated_at = excluded.updated_at,
            observation_id = excluded.observation_id,
            probe_epoch_id = excluded.probe_epoch_id,
            outcome = 'success',
            failure_domain = NULL,
            reason_code = excluded.reason_code,
            evidence_scope = 'provider_runtime',
            evidence_version = 2,
            superseded_observation_id = COALESCE(
                excluded.superseded_observation_id,
                share_model_health_slots.superseded_observation_id
            )
         WHERE NOT (share_model_health_slots.status != 'pending'
                    AND share_model_health_slots.outcome = 'success')",
        params![
            evidence.share_id,
            slot,
            now,
            input.app_type,
            input.api_type,
            input.requested_model,
            input.wire_model,
            input.provider_id,
            input.provider_name,
            input.policy_mode,
            input.health_fingerprint,
            at,
            source,
            observation_id,
            epoch.epoch_id,
            REQUEST_VERIFIED_REASON,
            superseded,
        ],
    )
    .map_err(|error| AppError::Internal(format!("record request health slot: {error}")))?;
    outcome.settled_slot = Some(slot);
    outcome.slot_written = true;
    Ok(outcome)
}

impl AppStore {
    /// Record one successful request. Never fails the caller's request path.
    pub(crate) async fn record_share_request_health(&self, evidence: RequestHealthEvidence) {
        let now = Utc::now().timestamp();
        let slot = floor_slot(evidence.at.min(now));
        if self
            .request_health
            .should_skip(&evidence.share_id, slot, now)
        {
            return;
        }
        let conn = self.conn.lock().await;
        let result = crate::db::blocking(|| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| {
                    AppError::Internal(format!("begin request health evidence: {error}"))
                })?;
            let outcome = record_request_health_tx(&tx, &evidence, now, settings().slots_enabled)?;
            tx.commit().map_err(|error| {
                AppError::Internal(format!("commit request health evidence: {error}"))
            })?;
            Ok::<_, AppError>(outcome)
        });
        drop(conn);
        match result {
            Ok(outcome) => self
                .request_health
                .remember(&evidence.share_id, &outcome, now),
            Err(error) => tracing::warn!(
                share_id = %evidence.share_id,
                %error,
                "record Share request health evidence failed"
            ),
        }
    }

    pub(crate) async fn record_share_request_health_batch(
        &self,
        evidence: Vec<RequestHealthEvidence>,
    ) {
        for item in thin_batch(evidence) {
            self.record_share_request_health(item).await;
        }
    }

    /// Whether the newest finished check of this epoch ended at an upstream limit.
    pub(crate) async fn share_model_probe_was_limited(
        &self,
        share_id: &str,
        epoch_id: &str,
    ) -> Result<bool, AppError> {
        let conn = self.conn.lock().await;
        conn.query_row(
            "SELECT outcome IS 'failure' AND (status_code IS 429 OR status IS 'quota_blocked')
             FROM share_model_health_slots WHERE share_id=?1 AND probe_epoch_id=?2 AND checked_at IS NOT NULL
             ORDER BY slot_start DESC LIMIT 1",
            params![share_id, epoch_id],
            |row| row.get(0),
        )
        .optional()
        .map(|limited| limited.unwrap_or(false))
        .map_err(|e| AppError::Internal(format!("read last model probe limit: {e}")))
    }

    /// The scheduler defers warm epochs to `slot_start + probe_defer_secs`, so
    /// a successful request in the meantime makes the probe unnecessary.
    pub(crate) async fn share_model_probe_epoch_is_warm(
        &self,
        share_id: &str,
        epoch_id: &str,
    ) -> Result<bool, AppError> {
        let conn = self.conn.lock().await;
        epoch_is_warm(&conn, share_id, epoch_id)
    }
}

/// A sync batch holds up to 500 logs. Only the newest few per Share matter:
/// the newest per slot settles that slot, and three distinct requests fill the
/// cold-start counter. Each kept item is one short write transaction.
fn thin_batch(mut evidence: Vec<RequestHealthEvidence>) -> Vec<RequestHealthEvidence> {
    evidence.sort_by(|a, b| {
        a.share_id
            .cmp(&b.share_id)
            .then_with(|| b.at.cmp(&a.at))
            .then_with(|| a.request_id.cmp(&b.request_id))
    });
    let mut kept = Vec::new();
    let mut per_share = HashMap::<String, (usize, HashSet<i64>, HashSet<String>)>::new();
    for item in evidence {
        let (count, slots, ids) = per_share.entry(item.share_id.clone()).or_default();
        if !ids.insert(item.request_id.clone()) {
            continue;
        }
        let new_slot = slots.insert(floor_slot(item.at));
        if *count < WARM_SUCCESS_COUNT || new_slot {
            *count += 1;
            kept.push(item);
        }
    }
    kept
}

/// Server-synced log: success means 2xx, not interrupted, not pending, and a
/// stream that reached its terminal event. Mirrors `metrics::share_metric`.
pub(crate) fn server_log_evidence(log: &ShareRequestLogEntry) -> Option<RequestHealthEvidence> {
    if !(200..300).contains(&log.status_code) {
        return None;
    }
    let usage_state = log.usage_state.trim().to_ascii_lowercase();
    if matches!(usage_state.as_str(), "pending" | "interrupted") {
        return None;
    }
    let stream_status = log
        .stream_status
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let stream_ok = match stream_status.as_str() {
        "" => !log.is_streaming,
        "completed" | "success" | "response.completed" => true,
        _ => false,
    };
    if !stream_ok {
        return None;
    }
    if log
        .service_terminal
        .as_ref()
        .is_some_and(|terminal| terminal.outcome != "success")
    {
        return None;
    }
    let completed_at = log
        .service_terminal
        .as_ref()
        .map(|terminal| terminal.completed_at_ms / 1000)
        .filter(|end| *end >= log.created_at)
        .unwrap_or_else(|| {
            log.created_at
                .saturating_add(i64::try_from(log.latency_ms / 1000).unwrap_or(0))
        });
    let model = [&log.actual_model, &log.model, &log.requested_model]
        .into_iter()
        .find(|value| !value.trim().is_empty())
        .cloned();
    Some(RequestHealthEvidence {
        share_id: log.share_id.trim().to_owned(),
        at: completed_at,
        request_id: log.request_id.clone(),
        app_type: Some(log.app_type.clone()),
        model,
        source: RequestHealthSource::ServerLog,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_keeps_three_newest_per_share_plus_one_per_slot() {
        let item = |share: &str, at: i64, id: &str| RequestHealthEvidence {
            share_id: share.into(),
            at,
            request_id: id.into(),
            app_type: None,
            model: None,
            source: RequestHealthSource::ServerLog,
        };
        let slot = 1_800 * 10;
        let kept = thin_batch(vec![
            item("a", slot + 10, "a1"),
            item("a", slot + 20, "a2"),
            item("a", slot + 30, "a3"),
            item("a", slot + 40, "a4"),
            item("a", slot + 40, "a4"),
            item("a", slot - 100, "a-prev"),
            item("b", slot + 5, "b1"),
        ]);
        let ids = kept
            .iter()
            .map(|e| e.request_id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["a4", "a3", "a2", "a-prev", "b1"]);
    }

    #[test]
    fn marks_keep_three_newest_distinct_requests() {
        let mut marks = Vec::new();
        for (at, id) in [(10, "a"), (30, "b"), (20, "c"), (30, "b"), (40, "d")] {
            marks = merge_mark(marks, SuccessMark { at, id: id.into() });
        }
        assert_eq!(
            marks.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["d", "b", "c"]
        );
    }

    #[test]
    fn saturation_requires_three_fresh_successes() {
        let now = 10_000;
        let two = vec![
            SuccessMark {
                at: now - 10,
                id: "a".into(),
            },
            SuccessMark {
                at: now - 20,
                id: "b".into(),
            },
        ];
        assert_eq!(saturated_until(&two, now), 0);
        let mut three = two.clone();
        three.push(SuccessMark {
            at: now - 30,
            id: "c".into(),
        });
        assert_eq!(
            saturated_until(&three, now),
            now - 30 + REQUEST_EVIDENCE_FRESH_SECS
        );
        let mut stale = two;
        stale.push(SuccessMark {
            at: now - REQUEST_EVIDENCE_FRESH_SECS,
            id: "c".into(),
        });
        assert_eq!(saturated_until(&stale, now), 0);
    }

    #[test]
    fn late_evidence_only_settles_the_previous_slot_within_grace() {
        let slot = 1_800 * 1_000;
        assert!(slot_accepts_evidence(slot, slot + 10));
        assert!(slot_accepts_evidence(
            slot,
            slot + SLOT_SECONDS + LATE_EVIDENCE_SECS - 1
        ));
        assert!(!slot_accepts_evidence(
            slot,
            slot + SLOT_SECONDS + LATE_EVIDENCE_SECS
        ));
        assert!(!slot_accepts_evidence(
            slot - SLOT_SECONDS,
            slot + SLOT_SECONDS
        ));
    }

    #[test]
    fn observation_id_is_stable_hex_per_pool_and_slot() {
        let id = request_observation_id("pool-a", 1_800);
        assert_eq!(id.len(), 64);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(id, request_observation_id("pool-a", 1_800));
        assert_ne!(id, request_observation_id("pool-a", 3_600));
        assert_ne!(id, request_observation_id("pool-b", 1_800));
    }
}
