//! Time during which the Router could not observe Client heartbeats.
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{DateTime, TimeZone, Utc};

use super::{AppError, AppStore, Connection, params};
use crate::database_watch::Status;
use crate::metrics::MetricsRegistry;

#[cfg(test)]
mod tests;

const HOUR: i64 = 3600;

#[derive(Clone, Copy, Default)]
struct Evidence {
    entry_since: Option<i64>,
    main_site_since: Option<i64>,
    entry_end: i64,
    database_stuck: bool,
    database_end: i64,
}

#[derive(Clone, Copy, Default)]
struct State {
    presence_floor: i64,
    reason: Option<&'static str>,
}

impl State {
    /// `heard` of the `online` Clients sent a heartbeat after the entry failed.
    fn advance(self, now: i64, evidence: Evidence, online: i64, heard: i64) -> Self {
        // Most Clients getting through means only this Router cannot reach its
        // own address. After an hour one is enough, or a Client that stopped
        // just before a lasting failure would never be reported.
        let entry = evidence.entry_since.is_some_and(|since| {
            let enough = if now - since >= HOUR {
                1
            } else {
                online / 2 + 1
            };
            heard < enough
        });
        let reason = match (entry, evidence.database_stuck) {
            (true, true) => Some("entry+database"),
            (true, false) => Some("entry"),
            (false, true) => Some("database"),
            (false, false) => None,
        };
        Self {
            presence_floor: self
                .presence_floor
                .max(evidence.entry_end)
                .max(evidence.database_end)
                .max(if reason.is_some() { now } else { 0 }),
            reason,
        }
    }
}

pub(super) struct Presence {
    read: Box<dyn Fn() -> Evidence + Send + Sync>,
    state: Mutex<State>,
    notification_grace_until: OnceLock<DateTime<Utc>>,
}

impl Default for Presence {
    fn default() -> Self {
        Self {
            read: Box::new(Evidence::default),
            state: Mutex::default(),
            notification_grace_until: OnceLock::new(),
        }
    }
}

impl AppStore {
    pub(crate) fn begin_notification_observation(
        &self,
        now: DateTime<Utc>,
        grace: std::time::Duration,
    ) {
        self.presence
            .notification_grace_until
            .get_or_init(|| now + grace);
    }

    pub(crate) fn with_presence_checks(mut self, metrics: &MetricsRegistry) -> Self {
        let entries = metrics.entry_health.clone();
        let database = metrics.database.clone();
        self.presence = Arc::new(Presence {
            read: Box::new(move || {
                let (entry_since, entry_end) = entries
                    .as_ref()
                    .map(|entries| entries.heartbeat_outage())
                    .unwrap_or_default();
                Evidence {
                    entry_since,
                    main_site_since: entries.as_ref().and_then(|e| e.main_site_outage_since()),
                    entry_end,
                    database_stuck: matches!(database.snapshot(), Some(Status::Stuck { .. })),
                    database_end: database.last_pause_end(),
                }
            }),
            ..Default::default()
        });
        self
    }

    /// Clients normally send heartbeats to the main site. They can still get
    /// through when a wildcard outage affects the API and workspaces together.
    pub(crate) fn entry_heartbeats_tx(
        &self,
        conn: &Connection,
    ) -> Result<Option<(i64, i64)>, AppError> {
        heartbeats(conn, (self.presence.read)().main_site_since)
    }
}

fn heartbeats(conn: &Connection, since: Option<i64>) -> Result<Option<(i64, i64)>, AppError> {
    since
        .map(|since| {
            conn.query_row(
                "SELECT COUNT(*), COUNT(CASE WHEN ns.last_heartbeat_at > ?1 THEN 1 END)
                 FROM installation_notification_state ns
                 JOIN installations i ON i.id = ns.installation_id
                 WHERE ns.monitoring_enabled = 1 AND ns.presence_state = 'online'
                   AND i.client_activated_at IS NOT NULL",
                params![Utc.timestamp_opt(since, 0).unwrap().to_rfc3339()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|e| AppError::Internal(format!("count online Client heartbeats: {e}")))
        })
        .transpose()
}

impl Presence {
    /// Already confirmed outages need a fresh chance to reconnect too. The
    /// startup grace is fixed, while pauses use the current confirmation time.
    pub(super) fn offline_notifications_ready(
        &self,
        conn: &Connection,
        now: DateTime<Utc>,
        offline_alert_secs: i64,
    ) -> Result<bool, AppError> {
        let floor = self.floor(conn, now)?;
        Ok(self
            .notification_grace_until
            .get()
            .is_none_or(|until| now >= *until)
            && floor <= now - chrono::Duration::seconds(offline_alert_secs.max(1)))
    }

    /// Callers hold the application connection before sampling the probes.
    pub(super) fn floor(
        &self,
        conn: &Connection,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, AppError> {
        let evidence = (self.read)();
        let (online, heard) = heartbeats(conn, evidence.entry_since)?.unwrap_or_default();
        let mut state = self.state.lock().unwrap();
        let next = state.advance(now.timestamp(), evidence, online, heard);
        match (state.reason, next.reason) {
            (None, Some(reason)) => tracing::info!(reason, "pausing Client offline detection"),
            (Some(reason), None) => tracing::info!(reason, "resuming Client offline detection"),
            (None, None) if next.presence_floor > state.presence_floor => {
                let reason = if next.presence_floor == evidence.database_end {
                    "database"
                } else {
                    "entry"
                };
                tracing::info!(reason, "Client heartbeat interruption ended between checks");
            }
            _ => {}
        }
        *state = next;
        Ok(Utc.timestamp_opt(next.presence_floor, 0).unwrap())
    }
}
