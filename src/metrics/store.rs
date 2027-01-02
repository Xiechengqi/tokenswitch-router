use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use super::pool::{Pool, Schema, run};
use rusqlite::{Connection, OptionalExtension, params};

use crate::clock_health::ClockHealthStatus;
use crate::error::AppError;

use super::models::{
    ClearMetricsResponse, ClientMetricsPoint, ClientMetricsSnapshot, ClockMetricsPoint,
    HostMetricsPoint, HostMetricsStatus, LlmMetricsPoint, LlmRequestMetric, LlmTopItem,
    LlmTopResponse, MetricEvent, MetricsSeriesResponse, RouterMetricsPoint, RouterMetricsStatus,
};

#[derive(Debug, Clone)]
pub struct MetricsStore {
    pub(super) pool: Pool,
    retention_days: u32,
    llm_cache: Arc<llm::cache::Cache>,
    pub(super) share_replies: super::market_routes::ShareRepliesCache,
}

pub(super) fn metrics_error(err: rusqlite::Error) -> AppError {
    AppError::Internal(format!("metrics database: {err}"))
}

impl MetricsStore {
    pub fn new(path: PathBuf, retention_days: u32) -> Self {
        Self {
            pool: Pool::new(path, Schema::Metrics),
            retention_days,
            llm_cache: Arc::new(llm::cache::Cache::new()),
            share_replies: Default::default(),
        }
    }

    pub fn path(&self) -> &PathBuf {
        self.pool.path()
    }

    #[cfg(test)]
    pub(super) fn open(&self) -> Result<super::pool::Guard, AppError> {
        self.pool.clone().open()
    }

    pub async fn init(&self) -> Result<(), AppError> {
        run(&self.pool, |_| Ok(()))
            .await
            .map_err(|err| AppError::Internal(format!("metrics init task failed: {err}")))?
    }

    pub async fn insert_sample(
        &self,
        host: HostMetricsStatus,
        router: RouterMetricsStatus,
        clients: Option<ClientMetricsSnapshot>,
        interval_secs: u64,
    ) -> Result<Option<f64>, AppError> {
        run(&self.pool, move |conn| {
            insert_metrics_sample(conn, &host, &router, clients.as_ref())?;
            // Read after commit on the same connection. A failed window query
            // must not invalidate the sample or block the other alerts.
            Ok(cpu_average(conn, host.timestamp, interval_secs)
                .inspect_err(|error| {
                    conn.discard();
                    tracing::warn!(%error, "CPU window unavailable");
                })
                .unwrap_or(None))
        })
        .await
        .map_err(|err| AppError::Internal(format!("metrics sample task failed: {err}")))?
    }

    pub async fn insert_clock_sample(&self, sample: ClockHealthStatus) -> Result<(), AppError> {
        let Some(timestamp) = sample.sampled_at else {
            return Ok(());
        };
        run(&self.pool, move |conn| {
            conn.execute(
                "INSERT INTO clock_metrics (
                    timestamp, offset_ms, uncertainty_ms, status, confidence,
                    valid_sources, total_sources, ntp_synchronized
                 ) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 WHERE ?1>(SELECT cleared_through FROM metrics_projection_state)",
                params![
                    timestamp,
                    sample.offset_ms,
                    sample.uncertainty_ms.map(|value| value as i64),
                    sample.status,
                    sample.confidence,
                    sample.valid_sources as i64,
                    sample.total_sources as i64,
                    sample.ntp_synchronized.map(i64::from),
                ],
            )
            .map_err(|error| AppError::Internal(format!("insert clock metrics failed: {error}")))?;
            Ok(())
        })
        .await
        .map_err(|error| AppError::Internal(format!("clock metrics task failed: {error}")))?
    }

    pub async fn prune(&self) -> Result<(), AppError> {
        let retention_days = self.retention_days;
        run(&self.pool, move |conn| {
            prune_old_metrics(conn, chrono::Utc::now().timestamp(), retention_days)
        })
        .await
        .map_err(|err| AppError::Internal(format!("metrics prune task failed: {err}")))?
    }

    pub(super) async fn projection_cursors(&self) -> Result<[i64; 2], AppError> {
        run(&self.pool, |conn| {
            conn.prepare_cached("SELECT share_cursor,gateway_cursor FROM metrics_projection_state")
                .map_err(metrics_error)?
                .query_row([], |r| Ok([r.get(0)?, r.get(1)?]))
                .map_err(metrics_error)
        })
        .await
        .map_err(|e| AppError::Internal(format!("projection cursors: {e}")))?
    }

    pub(super) async fn write_batch(
        &self,
        metrics: Vec<LlmRequestMetric>,
        cursors: [i64; 2],
    ) -> Result<[i64; 2], AppError> {
        let retention_days = self.retention_days;
        run(&self.pool, move |conn| {
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(metrics_error)?;
            let floor: i64 = tx
                .prepare_cached("SELECT cleared_through FROM metrics_projection_state")
                .map_err(metrics_error)?
                .query_row([], |r| r.get(0))
                .map_err(metrics_error)?;
            let cutoff = if retention_days == 0 {
                0
            } else {
                chrono::Utc::now().timestamp() - i64::from(retention_days) * 86400
            };
            for metric in metrics {
                if metric.timestamp > floor && metric.timestamp >= cutoff {
                    insert_llm_request_metric(&tx, &metric)?;
                }
            }
            // Clear can race a previously fetched page. Cursors may only move down.
            let next = tx
                .prepare_cached(
                    "UPDATE metrics_projection_state SET share_cursor=MIN(share_cursor,?1),
                gateway_cursor=MIN(gateway_cursor,?2) RETURNING share_cursor,gateway_cursor",
                )
                .map_err(metrics_error)?
                .query_row(cursors, |r| Ok([r.get(0)?, r.get(1)?]))
                .map_err(metrics_error)?;
            tx.commit().map_err(metrics_error)?;
            Ok(next)
        })
        .await
        .map_err(|e| AppError::Internal(format!("projection batch: {e}")))?
    }

    pub async fn insert_event(&self, event: MetricEvent) -> Result<(), AppError> {
        run(&self.pool, move |conn| {
            conn.execute(
                "INSERT INTO metric_events (timestamp, severity, kind, message, details_json)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    event.timestamp,
                    event.severity,
                    event.kind,
                    event.message,
                    event.details.to_string(),
                ],
            )
            .map_err(|err| AppError::Internal(format!("insert metric event failed: {err}")))?;
            Ok(())
        })
        .await
        .map_err(|err| AppError::Internal(format!("metric event task failed: {err}")))?
    }

    /// Persists an alert only when the same `(kind, severity)` pair has either
    /// never been seen or was last seen long enough ago to count as a new
    /// incident. This is how the live alerts returned from `build_alerts` flow
    /// into the persisted `metric_events` table without spamming on every
    /// sample tick.
    pub async fn insert_event_deduped(&self, event: MetricEvent) -> Result<(), AppError> {
        run(&self.pool, move |conn| {
            let cooldown_secs: i64 = 5 * 60;
            let recent: Option<i64> = conn
                .query_row(
                    "SELECT MAX(timestamp) FROM metric_events
                      WHERE kind = ?1 AND severity = ?2 AND timestamp >= ?3",
                    params![event.kind, event.severity, event.timestamp - cooldown_secs],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|err| AppError::Internal(format!("dedupe metric event failed: {err}")))?
                .flatten();
            if recent.is_some() {
                return Ok(());
            }
            conn.execute(
                "INSERT INTO metric_events (timestamp, severity, kind, message, details_json)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    event.timestamp,
                    event.severity,
                    event.kind,
                    event.message,
                    event.details.to_string(),
                ],
            )
            .map_err(|err| AppError::Internal(format!("insert metric event failed: {err}")))?;
            Ok(())
        })
        .await
        .map_err(|err| AppError::Internal(format!("metric event task failed: {err}")))?
    }

    pub async fn latest_sample_timestamps(&self) -> Result<(Option<i64>, Option<i64>), AppError> {
        run(&self.pool, |conn| conn.query_row(
            "SELECT (SELECT MAX(timestamp) FROM host_metrics),(SELECT MAX(timestamp) FROM client_metrics)",[],
            |r|Ok((r.get(0)?,r.get(1)?))).map_err(metrics_error)).await
            .map_err(|e|AppError::Internal(format!("load sample timestamps: {e}")))?
    }

    pub async fn latest_host_status(&self) -> Result<Option<HostMetricsStatus>, AppError> {
        run(&self.pool, move |conn| latest_host_status(conn))
            .await
            .map_err(|err| AppError::Internal(format!("latest metrics task failed: {err}")))?
    }

    pub async fn series(
        &self,
        range_label: String,
        step_label: String,
        domain: Option<String>,
        end: Option<i64>,
    ) -> Result<MetricsSeriesResponse, AppError> {
        let range_secs = parse_duration_to_secs(&range_label)
            .ok_or_else(|| AppError::BadRequest("invalid metrics range".into()))?;
        let step_secs = parse_duration_to_secs(&step_label)
            .ok_or_else(|| AppError::BadRequest("invalid metrics step".into()))?;
        if !matches!(
            domain.as_deref(),
            None | Some("clock" | "host" | "router" | "clients" | "llm" | "system")
        ) {
            return Err(AppError::BadRequest("invalid metrics domain".into()));
        }
        if step_secs > range_secs || (range_secs + step_secs - 1) / step_secs + 1 > 4096 {
            return Err(AppError::BadRequest("invalid metrics range or step".into()));
        }
        let window = if matches!(domain.as_deref(), None | Some("llm")) {
            Some(self.llm_window(range_secs, end, Some(step_secs)).await?)
        } else {
            None
        };
        let end_ts = match &window {
            Some(w) => w.snapshot.window_end,
            None => window_end(end)?,
        };
        let llm = window.map(|w| w.series.clone()).unwrap_or_default();
        if domain.as_deref() == Some("llm") {
            return Ok(MetricsSeriesResponse {
                range: range_label,
                step: step_label,
                llm,
                clock: vec![],
                host: vec![],
                router: vec![],
                clients: vec![],
            });
        }
        run(&self.pool, move |db| {
            let conn = db.unchecked_transaction().map_err(metrics_error)?;
            let include = |name: &str| domain.as_deref().is_none_or(|d| d == name || d == "system");
            let start_ts = end_ts - range_secs;
            Ok(MetricsSeriesResponse {
                range: range_label,
                step: step_label,
                clock: if include("clock") {
                    load_clock_series(&conn, start_ts, end_ts, step_secs)?
                } else {
                    vec![]
                },
                host: if include("host") {
                    load_host_series(&conn, start_ts, end_ts, step_secs)?
                } else {
                    vec![]
                },
                router: if include("router") {
                    load_router_series(&conn, start_ts, end_ts, step_secs)?
                } else {
                    vec![]
                },
                clients: if include("clients") {
                    load_client_series(&conn, start_ts, end_ts, step_secs)?
                } else {
                    vec![]
                },
                llm,
            })
        })
        .await
        .map_err(|err| AppError::Internal(format!("metrics series task failed: {err}")))?
    }

    pub async fn llm_snapshot(
        &self,
        range_secs: i64,
    ) -> Result<super::models::LlmMetricsSnapshot, AppError> {
        // The alert sampler must always read the latest observations.
        if !(1..=MAX_RANGE).contains(&range_secs) {
            return Err(AppError::BadRequest("invalid metrics range".into()));
        }
        Ok(self
            .read_llm(
                range_secs,
                window_end(None)?,
                range_secs,
                super::market_routes::PAGE_TIMEOUT,
            )
            .await?
            .snapshot)
    }

    pub async fn llm_snapshot_at(
        &self,
        range_secs: i64,
        end: Option<i64>,
    ) -> Result<super::models::LlmMetricsSnapshot, AppError> {
        self.llm_snapshot_filtered(range_secs, end, None, None)
            .await
    }

    pub async fn llm_snapshot_filtered(
        &self,
        range_secs: i64,
        end: Option<i64>,
        share: Option<String>,
        model: Option<String>,
    ) -> Result<super::models::LlmMetricsSnapshot, AppError> {
        if !(1..=MAX_RANGE).contains(&range_secs) {
            return Err(AppError::BadRequest("invalid metrics range".into()));
        }
        Ok(self
            .filtered_window(range_secs, end, None, llm::Filter { share, model })
            .await?
            .snapshot
            .clone())
    }

    pub async fn llm_top(
        &self,
        range_label: String,
        by: String,
        limit: usize,
        end: Option<i64>,
    ) -> Result<LlmTopResponse, AppError> {
        let range_secs = parse_duration_to_secs(&range_label)
            .ok_or_else(|| AppError::BadRequest("invalid metrics range".into()))?;
        let window = self.llm_window(range_secs, end, None).await?;
        Ok(LlmTopResponse {
            range: range_label,
            items: window.top(&by, limit),
            by,
        })
    }

    pub async fn events(&self, limit: usize, llm_only: bool) -> Result<Vec<MetricEvent>, AppError> {
        run(&self.pool, move |conn| load_events(conn, limit, llm_only))
            .await
            .map_err(|err| AppError::Internal(format!("metric events task failed: {err}")))?
    }

    pub async fn llm_reliability(
        &self,
        range_label: String,
        limit: usize,
        end: Option<i64>,
    ) -> Result<super::models::LlmReliabilityResponse, AppError> {
        let range_secs = parse_duration_to_secs(&range_label)
            .ok_or_else(|| AppError::BadRequest("invalid metrics range".into()))?;
        let window = self.llm_window(range_secs, end, None).await?;
        let r = &window.reliability;
        Ok(super::models::LlmReliabilityResponse {
            range: range_label,
            total_requests: r.total_requests,
            substituted_requests: r.substituted_requests,
            substitution_rate: r.substitution_rate,
            substitution_success_rate: r.substitution_success_rate,
            items: r.items.iter().take(limit).cloned().collect(),
        })
    }

    pub(crate) fn invalidate_llm_windows(&self) {
        self.llm_cache.clear();
    }

    pub async fn clear(&self) -> Result<ClearMetricsResponse, AppError> {
        let store = self.clone();
        run(&self.pool, move |db| {
            let conn=db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(metrics_error)?;
            conn.execute("UPDATE metrics_projection_state SET cleared_through=MAX(cleared_through,?1),share_cursor=0,gateway_cursor=0",[chrono::Utc::now().timestamp()]).map_err(metrics_error)?;
            let mut deleted_rows = HashMap::new();
            for table in [
                "clock_metrics",
                "host_metrics",
                "router_metrics",
                "client_metrics",
                "llm_request_metrics",
                "metric_events",
                "token_route_decisions",
                "gateway_requests",
            ] {
                let deleted = conn
                    .execute(&format!("DELETE FROM {table}"), [])
                    .map_err(|err| {
                        AppError::Internal(format!("clear metrics table {table} failed: {err}"))
                    })?;
                deleted_rows.insert(table.to_string(), deleted as u64);
            }
            conn.commit().map_err(metrics_error)?;
            store.invalidate_llm_windows();
            Ok(ClearMetricsResponse {
                ok: true,
                deleted_rows,
            })
        })
        .await
        .map_err(|err| AppError::Internal(format!("clear metrics task failed: {err}")))?
    }
}

const MAX_RANGE: i64 = 366 * 86400;
pub(super) fn window_end(value: Option<i64>) -> Result<i64, AppError> {
    let now = chrono::Utc::now().timestamp() + 1;
    match value {
        None => Ok(now),
        Some(t) if t > now - MAX_RANGE && t <= now + 60 => Ok(t.min(now)),
        _ => Err(AppError::BadRequest("invalid metrics window end".into())),
    }
}
pub fn parse_duration_to_secs(input: &str) -> Option<i64> {
    let input = input.trim();
    if !input.is_ascii() || input.len() < 2 {
        return None;
    }
    let (value, unit) = input.split_at(input.len() - 1);
    if !value.bytes().all(|v| v.is_ascii_digit()) {
        return None;
    }
    let multiplier = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return None,
    };
    let secs = value.parse::<i64>().ok()?.checked_mul(multiplier)?;
    (1..=MAX_RANGE).contains(&secs).then_some(secs)
}

pub fn default_step_label(range_secs: i64) -> String {
    if range_secs <= 15 * 60 {
        "15s".into()
    } else if range_secs <= 3600 {
        "30s".into()
    } else if range_secs <= 6 * 3600 {
        "1m".into()
    } else if range_secs <= 24 * 3600 {
        "5m".into()
    } else {
        "15m".into()
    }
}

pub(crate) fn init_metrics_db(conn: &Connection) -> Result<(), AppError> {
    conn.execute_batch(super::gateway_requests::SCHEMA)
        .map_err(metrics_error)?;
    conn.execute_batch(super::market_routes::SCHEMA)
        .map_err(metrics_error)?;
    super::market_routes::upgrade(conn).map_err(metrics_error)?;
    conn.execute_batch(super::market_accounts::SCHEMA)
        .map_err(metrics_error)?;
    conn.execute_batch(super::market_suspects::SCHEMA)
        .map_err(metrics_error)?;
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS metrics_projection_state(
            id INTEGER PRIMARY KEY CHECK(id=1),share_cursor INTEGER NOT NULL,gateway_cursor INTEGER NOT NULL,cleared_through INTEGER NOT NULL
        );
        INSERT OR IGNORE INTO metrics_projection_state VALUES(1,9223372036854775807,9223372036854775807,-1);
        CREATE TABLE IF NOT EXISTS host_metrics (
            timestamp INTEGER NOT NULL,
            cpu_percent REAL,
            load_1 REAL,
            load_5 REAL,
            load_15 REAL,
            memory_used_bytes INTEGER,
            memory_total_bytes INTEGER,
            memory_available_bytes INTEGER,
            swap_used_bytes INTEGER,
            swap_total_bytes INTEGER,
            disk_used_bytes INTEGER,
            disk_total_bytes INTEGER,
            rx_bytes_per_sec REAL,
            tx_bytes_per_sec REAL,
            tcp_established INTEGER,
            tcp_time_wait INTEGER,
            process_open_fds INTEGER,
            process_max_fds INTEGER,
            process_fd_usage_percent REAL,
            process_threads INTEGER,
            process_rss_bytes INTEGER,
            process_cpu_percent REAL,
            uptime_secs INTEGER,
            process_uptime_secs INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_host_metrics_ts ON host_metrics(timestamp);

        CREATE TABLE IF NOT EXISTS clock_metrics (
            timestamp INTEGER NOT NULL,
            offset_ms INTEGER,
            uncertainty_ms INTEGER,
            status TEXT NOT NULL,
            confidence TEXT NOT NULL,
            valid_sources INTEGER NOT NULL,
            total_sources INTEGER NOT NULL,
            ntp_synchronized INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_clock_metrics_ts ON clock_metrics(timestamp);

        CREATE TABLE IF NOT EXISTS router_metrics (
            timestamp INTEGER NOT NULL,
            active_routes INTEGER NOT NULL,
            pending_routes INTEGER NOT NULL,
            health_probe_failure_cache INTEGER NOT NULL,
            ssh_active_sessions INTEGER NOT NULL,
            ssh_forward_listeners INTEGER NOT NULL,
            ssh_forward_listener_created_total INTEGER NOT NULL,
            ssh_forward_listener_shutdown_total INTEGER NOT NULL,
            ssh_forward_bind_errors_total INTEGER NOT NULL,
            ssh_forward_accept_errors_total INTEGER NOT NULL,
            ssh_forward_emfile_errors_total INTEGER NOT NULL,
            ssh_pending_channel_opens INTEGER NOT NULL,
            ssh_channel_open_started_total INTEGER NOT NULL,
            ssh_channel_open_succeeded_total INTEGER NOT NULL,
            ssh_channel_open_explicit_failures_total INTEGER NOT NULL,
            ssh_channel_open_timeout_total INTEGER NOT NULL,
            ssh_channel_open_session_errors_total INTEGER NOT NULL,
            ssh_channel_open_cancelled_total INTEGER NOT NULL,
            ssh_active_bridges INTEGER NOT NULL,
            ssh_bridge_created_total INTEGER NOT NULL,
            ssh_bridge_completed_total INTEGER NOT NULL,
            ssh_bridge_cancelled_total INTEGER NOT NULL,
            ssh_bridge_write_stall_total INTEGER NOT NULL,
            ssh_bridge_half_close_idle_total INTEGER NOT NULL,
            ssh_bridge_io_errors_total INTEGER NOT NULL,
            ssh_forward_capacity_rejected_total INTEGER NOT NULL,
            proxy_inflight INTEGER NOT NULL,
            proxy_requests_total INTEGER NOT NULL,
            proxy_upstream_errors_total INTEGER NOT NULL,
            proxy_5xx_total INTEGER NOT NULL,
            health_probe_failures_total INTEGER NOT NULL,
            health_probe_cached_failures_total INTEGER NOT NULL,
            db_errors_total INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_router_metrics_ts ON router_metrics(timestamp);

        CREATE TABLE IF NOT EXISTS client_metrics (
            timestamp INTEGER NOT NULL,
            total INTEGER NOT NULL,
            monitored INTEGER NOT NULL,
            online INTEGER NOT NULL,
            recovering INTEGER NOT NULL,
            offline INTEGER NOT NULL,
            unknown_count INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_client_metrics_ts ON client_metrics(timestamp);

        CREATE TABLE IF NOT EXISTS llm_request_metrics (
            timestamp INTEGER NOT NULL,
            request_id TEXT,
            route_type TEXT NOT NULL,
            gateway_id TEXT,
            share_id TEXT,
            subdomain TEXT,
            app_type TEXT,
            provider TEXT,
            requested_model TEXT,
            actual_model TEXT,
            status TEXT NOT NULL,
            error_kind TEXT,
            http_status INTEGER,
            latency_ms INTEGER,
            ttft_ms INTEGER,
            stream_started INTEGER NOT NULL DEFAULT 0,
            stream_completed INTEGER NOT NULL DEFAULT 0,
            usage_state TEXT,
            stream_status TEXT,
            usage_revision INTEGER NOT NULL DEFAULT 0,
            input_tokens INTEGER,
            output_tokens INTEGER,
            total_tokens INTEGER,
            cache_read_tokens INTEGER,
            cache_write_tokens INTEGER,
            reasoning_tokens INTEGER,
            estimated_cost_usd REAL
        );
        CREATE INDEX IF NOT EXISTS idx_llm_request_metrics_ts ON llm_request_metrics(timestamp);
        CREATE INDEX IF NOT EXISTS idx_llm_request_metrics_share_ts ON llm_request_metrics(share_id, timestamp);
        CREATE INDEX IF NOT EXISTS idx_llm_request_metrics_model_ts ON llm_request_metrics(actual_model, timestamp);
        CREATE TABLE IF NOT EXISTS metric_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            timestamp INTEGER NOT NULL,
            severity TEXT NOT NULL,
            kind TEXT NOT NULL,
            message TEXT NOT NULL,
            details_json TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_metric_events_ts ON metric_events(timestamp);
        ",
    )
    .map_err(|err| AppError::Internal(format!("init metrics db failed: {err}")))?;
    if !conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='idx_llm_request_metrics_request_id')",[],|r|r.get::<_,bool>(0)).map_err(metrics_error)?{
        conn.execute_batch("        DELETE FROM llm_request_metrics
        WHERE request_id IS NOT NULL
          AND rowid NOT IN (
            SELECT MAX(rowid) FROM llm_request_metrics
            WHERE request_id IS NOT NULL
            GROUP BY request_id
          );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_llm_request_metrics_request_id
            ON llm_request_metrics(request_id);").map_err(metrics_error)?;
    }
    if !conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('host_metrics') WHERE name='disks_json')",[],|r|r.get::<_,bool>(0)).map_err(metrics_error)? {
        conn.execute("ALTER TABLE host_metrics ADD COLUMN disks_json TEXT",[]).map_err(metrics_error)?;
    }
    for column in [
        "http_connections_json",
        "listener_fd_errors_json",
        "process_id",
    ] {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('router_metrics') WHERE name = ?1)",
                [column],
                |row| row.get(0),
            )
            .map_err(|err| {
                AppError::Internal(format!("inspect router metrics column {column}: {err}"))
            })?;
        if !exists {
            conn.execute(
                &format!("ALTER TABLE router_metrics ADD COLUMN {column} TEXT"),
                [],
            )
            .map_err(|err| {
                AppError::Internal(format!("add router metrics column {column}: {err}"))
            })?;
        }
    }
    // Metrics databases predate the Gateway principal. Add it before the
    // one-time table rebuild so retained direct rows survive old databases.
    let columns = conn
        .prepare("PRAGMA table_info(llm_request_metrics)")
        .map_err(|err| AppError::Internal(format!("inspect metrics columns failed: {err}")))?
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|err| AppError::Internal(format!("read metrics columns failed: {err}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| AppError::Internal(format!("collect metrics columns failed: {err}")))?;
    if !columns.iter().any(|name| name == "gateway_id") {
        conn.execute(
            "ALTER TABLE llm_request_metrics ADD COLUMN gateway_id TEXT",
            [],
        )
        .map_err(|err| AppError::Internal(format!("add gateway metrics column failed: {err}")))?;
    }
    if columns.iter().any(|name| name == "market_email") {
        retire_legacy_llm_request_metrics(conn)?;
    } else {
        conn.execute(
            "DELETE FROM llm_request_metrics WHERE route_type = 'legacy-token-market'",
            [],
        )
        .map_err(|err| AppError::Internal(format!("retire legacy metrics rows failed: {err}")))?;
    }
    // Additive diagnostics preserve the legacy status and request-start series.
    for (name, definition) in [
        ("terminal_outcome", "TEXT"),
        ("failure_code", "TEXT"),
        ("proxy_cause", "TEXT"),
        ("service_ended_at", "INTEGER"),
        ("evidence_rank", "INTEGER"),
        ("service_revision", "INTEGER"),
        ("usage_estimated", "INTEGER"),
        ("cache_usage_observed", "INTEGER"),
        ("request_kind", "TEXT"),
        ("attempt_group", "TEXT"),
        ("attempt_number", "INTEGER"),
        ("usage_source", "TEXT"),
    ] {
        if !columns.iter().any(|column| column == name) {
            conn.execute(
                &format!("ALTER TABLE llm_request_metrics ADD COLUMN {name} {definition}"),
                [],
            )
            .map_err(|err| AppError::Internal(format!("add LLM service evidence {name}: {err}")))?;
        }
    }
    // Take the write lock first: a read that upgrades later can fail with SQLITE_BUSY.
    let views =
        rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
            .map_err(metrics_error)?;
    views
        .execute_batch(include_str!("service_observations.sql"))
        .map_err(|err| AppError::Internal(format!("initialize LLM service observations: {err}")))?;
    views.commit().map_err(metrics_error)?;
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_llm_request_metrics_ts
             ON llm_request_metrics(timestamp);
         CREATE INDEX IF NOT EXISTS idx_llm_request_metrics_share_ts
             ON llm_request_metrics(share_id, timestamp);
         CREATE INDEX IF NOT EXISTS idx_llm_request_metrics_gateway_ts
             ON llm_request_metrics(gateway_id, timestamp);
         CREATE INDEX IF NOT EXISTS idx_llm_request_metrics_model_ts
             ON llm_request_metrics(actual_model, timestamp);
         CREATE UNIQUE INDEX IF NOT EXISTS idx_llm_request_metrics_request_id
             ON llm_request_metrics(request_id);",
    )
    .map_err(|err| AppError::Internal(format!("index canonical metrics table failed: {err}")))?;
    Ok(())
}

fn retire_legacy_llm_request_metrics(conn: &Connection) -> Result<(), AppError> {
    conn.execute_batch(
        "BEGIN IMMEDIATE;
         DROP TRIGGER IF EXISTS llm_request_metrics_legacy_market_email_read_only_insert;
         DROP TRIGGER IF EXISTS llm_request_metrics_legacy_market_email_read_only_update;
         DROP INDEX IF EXISTS idx_llm_request_metrics_market_ts;
         DROP TABLE IF EXISTS llm_request_metrics_without_legacy_market;
         CREATE TABLE llm_request_metrics_without_legacy_market (
             timestamp INTEGER NOT NULL,
             request_id TEXT,
             route_type TEXT NOT NULL,
             gateway_id TEXT,
             share_id TEXT,
             subdomain TEXT,
             app_type TEXT,
             provider TEXT,
             requested_model TEXT,
             actual_model TEXT,
             status TEXT NOT NULL,
             error_kind TEXT,
             http_status INTEGER,
             latency_ms INTEGER,
             ttft_ms INTEGER,
             stream_started INTEGER NOT NULL DEFAULT 0,
             stream_completed INTEGER NOT NULL DEFAULT 0,
             usage_state TEXT,
             stream_status TEXT,
             usage_revision INTEGER NOT NULL DEFAULT 0,
             input_tokens INTEGER,
             output_tokens INTEGER,
             total_tokens INTEGER,
             cache_read_tokens INTEGER,
             cache_write_tokens INTEGER,
             reasoning_tokens INTEGER,
             estimated_cost_usd REAL
         );
         INSERT INTO llm_request_metrics_without_legacy_market (
             timestamp, request_id, route_type, gateway_id, share_id, subdomain,
             app_type, provider, requested_model, actual_model, status, error_kind,
             http_status, latency_ms, ttft_ms, stream_started, stream_completed,
             usage_state, stream_status, usage_revision, input_tokens, output_tokens,
             total_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
             estimated_cost_usd
         )
         SELECT timestamp, request_id, route_type, gateway_id, share_id, subdomain,
                app_type, provider, requested_model, actual_model, status, error_kind,
                http_status, latency_ms, ttft_ms, stream_started, stream_completed,
                usage_state, stream_status, usage_revision, input_tokens, output_tokens,
                total_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
                estimated_cost_usd
           FROM llm_request_metrics
          WHERE market_email IS NULL
            AND route_type != 'legacy-token-market';
         DROP TABLE llm_request_metrics;
         ALTER TABLE llm_request_metrics_without_legacy_market
             RENAME TO llm_request_metrics;
         COMMIT;",
    )
    .map_err(|err| AppError::Internal(format!("physically retire legacy metrics failed: {err}")))?;
    Ok(())
}

fn cpu_average(conn: &Connection, now: i64, interval_secs: u64) -> rusqlite::Result<Option<f64>> {
    conn.prepare_cached(
        "SELECT CASE WHEN MAX(timestamp) = ?1 AND MAX(timestamp) - MIN(timestamp) >= 240
                          AND COUNT(DISTINCT timestamp) * ?3 >= 240
                     THEN AVG(cpu_percent) END
         FROM host_metrics WHERE timestamp BETWEEN ?1 - ?2 AND ?1 AND cpu_percent IS NOT NULL",
    )?
    .query_row(params![now, super::CPU_WINDOW_SECS, interval_secs], |row| {
        row.get(0)
    })
}

fn insert_host_metrics(conn: &Connection, host: &HostMetricsStatus) -> Result<(), AppError> {
    let primary_disk = host.busiest_disk();
    conn.prepare_cached(
        "INSERT INTO host_metrics (
            timestamp, cpu_percent, load_1, load_5, load_15,
            memory_used_bytes, memory_total_bytes, memory_available_bytes,
            swap_used_bytes, swap_total_bytes, disk_used_bytes, disk_total_bytes,
            rx_bytes_per_sec, tx_bytes_per_sec, tcp_established, tcp_time_wait,
            process_open_fds, process_max_fds, process_fd_usage_percent,
            process_threads, process_rss_bytes, process_cpu_percent,
            uptime_secs, process_uptime_secs,disks_json
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24,?25)",
    ).map_err(metrics_error)?.execute(params![
            host.timestamp,
            host.cpu_percent,
            host.load_1,
            host.load_5,
            host.load_15,
            host.memory_used_bytes.map(|v| v as i64),
            host.memory_total_bytes.map(|v| v as i64),
            host.memory_available_bytes.map(|v| v as i64),
            host.swap_used_bytes.map(|v| v as i64),
            host.swap_total_bytes.map(|v| v as i64),
            primary_disk.map(|d| d.used_bytes as i64),
            primary_disk.map(|d| d.total_bytes as i64),
            host.network.rx_bytes_per_sec,
            host.network.tx_bytes_per_sec,
            host.network.tcp_established.map(|v| v as i64),
            host.network.tcp_time_wait.map(|v| v as i64),
            host.process.open_fds.map(|v| v as i64),
            host.process.max_fds.map(|v| v as i64),
            host.process.fd_usage_percent,
            host.process.threads.map(|v| v as i64),
            host.process.rss_bytes.map(|v| v as i64),
            host.process.cpu_percent,
            host.uptime_secs.map(|v| v as i64),
            host.process.uptime_secs.map(|v| v as i64),
            serde_json::json!(host.disks).to_string(),
        ],
    )
    .map_err(|err| AppError::Internal(format!("insert host metrics failed: {err}")))?;
    Ok(())
}

fn insert_router_metrics(
    conn: &Connection,
    timestamp: i64,
    router: &RouterMetricsStatus,
) -> Result<(), AppError> {
    conn.prepare_cached(
        "INSERT INTO router_metrics (
            timestamp, active_routes, pending_routes, health_probe_failure_cache,
            ssh_active_sessions, ssh_forward_listeners, ssh_forward_listener_created_total,
            ssh_forward_listener_shutdown_total, ssh_forward_bind_errors_total,
            ssh_forward_accept_errors_total, ssh_forward_emfile_errors_total,
            ssh_pending_channel_opens, ssh_channel_open_started_total,
            ssh_channel_open_succeeded_total, ssh_channel_open_explicit_failures_total,
            ssh_channel_open_timeout_total, ssh_channel_open_session_errors_total,
            ssh_channel_open_cancelled_total,
            ssh_active_bridges, ssh_bridge_created_total, ssh_bridge_completed_total,
            ssh_bridge_cancelled_total, ssh_bridge_write_stall_total,
            ssh_bridge_half_close_idle_total, ssh_bridge_io_errors_total,
            ssh_forward_capacity_rejected_total,
            proxy_inflight, proxy_requests_total, proxy_upstream_errors_total, proxy_5xx_total,
            health_probe_failures_total, health_probe_cached_failures_total, db_errors_total,
            http_connections_json, listener_fd_errors_json, process_id
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35,?36)",
    ).map_err(metrics_error)?.execute(params![
            timestamp,
            router.active_routes as i64,
            router.pending_routes as i64,
            router.health_probe_failure_cache as i64,
            router.ssh_active_sessions as i64,
            router.ssh_forward_listeners as i64,
            router.ssh_forward_listener_created_total as i64,
            router.ssh_forward_listener_shutdown_total as i64,
            router.ssh_forward_bind_errors_total as i64,
            router.ssh_forward_accept_errors_total as i64,
            router.ssh_forward_emfile_errors_total as i64,
            router.ssh_pending_channel_opens as i64,
            router.ssh_channel_open_started_total as i64,
            router.ssh_channel_open_succeeded_total as i64,
            router.ssh_channel_open_explicit_failures_total as i64,
            router.ssh_channel_open_timeout_total as i64,
            router.ssh_channel_open_session_errors_total as i64,
            router.ssh_channel_open_cancelled_total as i64,
            router.ssh_active_bridges as i64,
            router.ssh_bridge_created_total as i64,
            router.ssh_bridge_completed_total as i64,
            router.ssh_bridge_cancelled_total as i64,
            router.ssh_bridge_write_stall_total as i64,
            router.ssh_bridge_half_close_idle_total as i64,
            router.ssh_bridge_io_errors_total as i64,
            router.ssh_forward_capacity_rejected_total as i64,
            router.proxy_inflight as i64,
            router.proxy_requests_total as i64,
            router.proxy_upstream_errors_total as i64,
            router.proxy_5xx_total as i64,
            router.health_probe_failures_total as i64,
            router.health_probe_cached_failures_total as i64,
            router.db_errors_total as i64,
            serde_json::json!(router.http_connections).to_string(),
            serde_json::json!(router.listener_fd_errors).to_string(),
            {static PROCESS:std::sync::LazyLock<String>=std::sync::LazyLock::new(||uuid::Uuid::new_v4().simple().to_string()); PROCESS.as_str()},
        ],
    )
    .map_err(|err| AppError::Internal(format!("insert router metrics failed: {err}")))?;
    Ok(())
}

fn insert_metrics_sample(
    conn: &mut Connection,
    host: &HostMetricsStatus,
    router: &RouterMetricsStatus,
    clients: Option<&ClientMetricsSnapshot>,
) -> Result<(), AppError> {
    let transaction = conn.transaction().map_err(|error| {
        AppError::Internal(format!("begin metrics sample transaction failed: {error}"))
    })?;
    insert_host_metrics(&transaction, host)?;
    insert_router_metrics(&transaction, host.timestamp, router)?;
    if let Some(clients) = clients {
        insert_client_metrics(&transaction, clients)?;
    }
    transaction.commit().map_err(|error| {
        AppError::Internal(format!("commit metrics sample transaction failed: {error}"))
    })?;
    Ok(())
}

fn insert_client_metrics(
    conn: &Connection,
    clients: &ClientMetricsSnapshot,
) -> Result<(), AppError> {
    conn.prepare_cached(
        "INSERT INTO client_metrics (
            timestamp, total, monitored, online, recovering, offline, unknown_count
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .map_err(metrics_error)?
    .execute(params![
        clients.timestamp,
        clients.total as i64,
        clients.monitored as i64,
        clients.online as i64,
        clients.recovering as i64,
        clients.offline as i64,
        clients.unknown as i64,
    ])
    .map_err(|error| AppError::Internal(format!("insert Client metrics failed: {error}")))?;
    Ok(())
}

fn insert_llm_request_metric(conn: &Connection, metric: &LlmRequestMetric) -> Result<(), AppError> {
    // A final observation wins over a provisional one, then revision and specificity
    // break ties. This also works for rows written before evidence_rank was added.
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let wins = "(SELECT incoming_wins FROM precedence)";
        let usage = "(SELECT usage_wins FROM precedence)";
        format!("WITH prior AS MATERIALIZED (
            SELECT usage_revision,COALESCE(service_revision,usage_revision) AS service_revision,
                CASE WHEN usage_state='observed' AND usage_estimated=0 AND total_tokens IS NOT NULL THEN 3
                     WHEN usage_estimated=1 OR usage_state='estimated' THEN 2
                     WHEN usage_state IS NOT NULL AND usage_state!='pending' THEN 1 ELSE 0 END AS quality,
                COALESCE(usage_source='direct',0) AS direct,
                COALESCE(evidence_rank, CASE
                WHEN service_reason = 'pending' THEN 0 WHEN service_reason = 'unknown' THEN 1
                WHEN usage_state IS NOT NULL AND route_type = 'direct' THEN 3 ELSE 2 END) AS rank
            FROM llm_service_observations_v4 WHERE request_id = ?2
        ), precedence AS MATERIALIZED (
            SELECT ((?32 >= 2), (?32 > 0), ?20, ?32) >=
                   ((rank >= 2), (rank > 0), service_revision, rank) AS incoming_wins,
                   (?18 IS NOT NULL AND (?38,?20,?3='direct') >= (quality,usage_revision,direct)) AS usage_wins FROM prior
        )
        INSERT INTO llm_request_metrics (
            timestamp, request_id, route_type, gateway_id, share_id, subdomain,
            app_type, provider, requested_model, actual_model, status, error_kind,
            http_status, latency_ms, ttft_ms, stream_started, stream_completed,
            usage_state, stream_status, usage_revision,
            input_tokens, output_tokens, total_tokens, cache_read_tokens, cache_write_tokens,
            reasoning_tokens, estimated_cost_usd, terminal_outcome, failure_code, proxy_cause, service_ended_at, evidence_rank,
            service_revision,usage_estimated,cache_usage_observed,request_kind,attempt_group,attempt_number,usage_source
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?20, ?33, ?34, ?35, ?36, ?37, ?3)
        ON CONFLICT(request_id) DO UPDATE SET
            timestamp = CASE WHEN {wins} THEN excluded.timestamp ELSE llm_request_metrics.timestamp END,
            route_type = CASE WHEN {wins} THEN excluded.route_type ELSE llm_request_metrics.route_type END,
            gateway_id = COALESCE(llm_request_metrics.gateway_id, excluded.gateway_id),
            share_id = COALESCE(llm_request_metrics.share_id, excluded.share_id),
            subdomain = COALESCE(llm_request_metrics.subdomain, excluded.subdomain),
            app_type = CASE WHEN {wins} THEN COALESCE(excluded.app_type, llm_request_metrics.app_type) ELSE COALESCE(llm_request_metrics.app_type,excluded.app_type) END,
            provider = CASE WHEN {wins} THEN COALESCE(excluded.provider, llm_request_metrics.provider) ELSE COALESCE(llm_request_metrics.provider,excluded.provider) END,
            requested_model = CASE WHEN {wins} THEN COALESCE(excluded.requested_model, llm_request_metrics.requested_model) ELSE COALESCE(llm_request_metrics.requested_model,excluded.requested_model) END,
            actual_model = CASE WHEN {wins} THEN COALESCE(excluded.actual_model, llm_request_metrics.actual_model) ELSE COALESCE(llm_request_metrics.actual_model,excluded.actual_model) END,
            status = CASE WHEN {wins} THEN excluded.status ELSE llm_request_metrics.status END,
            error_kind = CASE
                WHEN excluded.error_kind = 'concurrency_limited'
                    THEN excluded.error_kind
                WHEN llm_request_metrics.error_kind = 'concurrency_limited' OR NOT ({wins})
                    THEN llm_request_metrics.error_kind
                ELSE COALESCE(excluded.error_kind, llm_request_metrics.error_kind)
            END,
            http_status = CASE WHEN {wins} THEN COALESCE(excluded.http_status, llm_request_metrics.http_status) ELSE llm_request_metrics.http_status END,
            latency_ms = CASE WHEN {wins} THEN COALESCE(excluded.latency_ms, llm_request_metrics.latency_ms) ELSE llm_request_metrics.latency_ms END,
            ttft_ms = CASE WHEN {wins} THEN COALESCE(excluded.ttft_ms, llm_request_metrics.ttft_ms) ELSE llm_request_metrics.ttft_ms END,
            stream_started = CASE WHEN {wins} THEN excluded.stream_started ELSE llm_request_metrics.stream_started END,
            stream_completed = CASE WHEN {wins} THEN excluded.stream_completed ELSE llm_request_metrics.stream_completed END,
            service_revision = CASE WHEN {wins} THEN excluded.service_revision ELSE COALESCE(llm_request_metrics.service_revision,llm_request_metrics.usage_revision) END,
            attempt_group=COALESCE(llm_request_metrics.attempt_group,excluded.attempt_group),
            attempt_number=COALESCE(llm_request_metrics.attempt_number,excluded.attempt_number),
            request_kind=CASE WHEN excluded.route_type='direct' AND excluded.request_kind IS NOT NULL THEN excluded.request_kind ELSE COALESCE(llm_request_metrics.request_kind,excluded.request_kind) END,
            stream_status = CASE
                WHEN {wins} AND (excluded.http_status IS NOT llm_request_metrics.http_status
                     OR (excluded.terminal_outcome IS NOT NULL AND excluded.stream_started = 0)) THEN excluded.stream_status
                WHEN {wins} THEN COALESCE(excluded.stream_status, llm_request_metrics.stream_status)
                ELSE llm_request_metrics.stream_status END,
            terminal_outcome = CASE WHEN llm_request_metrics.terminal_outcome='not_inference' THEN 'not_inference'
                WHEN {wins} THEN excluded.terminal_outcome ELSE llm_request_metrics.terminal_outcome END,
            failure_code = CASE
                WHEN excluded.http_status = llm_request_metrics.http_status AND excluded.http_status >= 400 THEN
                    CASE WHEN {wins} THEN COALESCE(excluded.failure_code, llm_request_metrics.failure_code)
                         ELSE COALESCE(llm_request_metrics.failure_code, excluded.failure_code) END
                WHEN {wins} THEN excluded.failure_code ELSE llm_request_metrics.failure_code END,
            service_ended_at = CASE
                WHEN llm_request_metrics.proxy_cause IS NOT NULL AND (llm_request_metrics.proxy_cause != 'client_cancelled' OR COALESCE(excluded.proxy_cause, 'client_cancelled') = 'client_cancelled') THEN llm_request_metrics.service_ended_at
                WHEN excluded.proxy_cause IS NOT NULL THEN excluded.service_ended_at
                WHEN excluded.terminal_outcome = llm_request_metrics.terminal_outcome
                     AND excluded.stream_status IS llm_request_metrics.stream_status THEN COALESCE(llm_request_metrics.service_ended_at, excluded.service_ended_at)
                WHEN {wins} THEN excluded.service_ended_at ELSE llm_request_metrics.service_ended_at END,
            evidence_rank = CASE WHEN {wins} THEN excluded.evidence_rank ELSE llm_request_metrics.evidence_rank END,
            proxy_cause = CASE WHEN llm_request_metrics.proxy_cause = 'client_cancelled' THEN COALESCE(excluded.proxy_cause, llm_request_metrics.proxy_cause)
                               ELSE COALESCE(llm_request_metrics.proxy_cause, excluded.proxy_cause) END,
            usage_state = CASE WHEN {usage} THEN excluded.usage_state ELSE llm_request_metrics.usage_state END,
            usage_revision = CASE WHEN {usage} THEN excluded.usage_revision ELSE llm_request_metrics.usage_revision END,
            usage_source = CASE WHEN {usage} THEN excluded.usage_source ELSE llm_request_metrics.usage_source END,
            usage_estimated = CASE WHEN {usage} THEN excluded.usage_estimated ELSE llm_request_metrics.usage_estimated END,
            cache_usage_observed = CASE WHEN {usage} THEN excluded.cache_usage_observed ELSE llm_request_metrics.cache_usage_observed END,
            input_tokens = CASE WHEN {usage} THEN excluded.input_tokens ELSE llm_request_metrics.input_tokens END,
            output_tokens = CASE WHEN {usage} THEN excluded.output_tokens ELSE llm_request_metrics.output_tokens END,
            total_tokens = CASE WHEN {usage} THEN excluded.total_tokens ELSE llm_request_metrics.total_tokens END,
            cache_read_tokens = CASE WHEN {usage} THEN excluded.cache_read_tokens ELSE llm_request_metrics.cache_read_tokens END,
            cache_write_tokens = CASE WHEN {usage} THEN excluded.cache_write_tokens ELSE llm_request_metrics.cache_write_tokens END,
            reasoning_tokens = CASE WHEN {usage} THEN excluded.reasoning_tokens ELSE llm_request_metrics.reasoning_tokens END,
            estimated_cost_usd = CASE WHEN {usage} THEN excluded.estimated_cost_usd ELSE llm_request_metrics.estimated_cost_usd END
        WHERE (excluded.share_id IS NULL OR llm_request_metrics.share_id IS NULL OR llm_request_metrics.share_id=excluded.share_id)
          AND (excluded.gateway_id IS NULL OR llm_request_metrics.gateway_id IS NULL OR llm_request_metrics.gateway_id=excluded.gateway_id)")
    });
    // The outbox can still contain observations serialized before the fix.
    let (latency, ended_at) = metric.timing();
    let rank = metric.evidence_rank();
    let quality = match metric.usage_state.as_deref() {
        Some("observed") if !metric.evidence.usage_estimated && metric.total_tokens.is_some() => 3,
        Some("pending") | None => 0,
        Some("estimated") => 2,
        Some(_) if metric.evidence.usage_estimated => 2,
        _ => 1,
    };
    conn.prepare_cached(&SQL)
        .map_err(metrics_error)?
        .execute(params![
            metric.timestamp,
            metric.request_id,
            metric.route_type,
            metric.gateway_id,
            metric.share_id,
            metric.subdomain,
            metric.app_type,
            metric.provider,
            metric.requested_model,
            metric.actual_model,
            metric.status,
            metric.error_kind,
            metric.http_status.map(i64::from),
            latency.map(|v| v.min(i64::MAX as u64) as i64),
            metric.ttft_ms.map(|v| v.min(i64::MAX as u64) as i64),
            i64::from(metric.stream_started as u8),
            i64::from(metric.stream_completed as u8),
            metric.usage_state,
            metric.stream_status,
            metric.usage_revision.min(i64::MAX as u64) as i64,
            metric.input_tokens.map(|v| v as i64),
            metric.output_tokens.map(|v| v as i64),
            metric.total_tokens.map(|v| v as i64),
            metric.cache_read_tokens.map(|v| v as i64),
            metric.cache_write_tokens.map(|v| v as i64),
            metric.reasoning_tokens.map(|v| v as i64),
            metric.estimated_cost_usd,
            metric.evidence.outcome,
            metric.evidence.failure_reason(),
            metric.evidence.proxy_cause,
            ended_at,
            rank,
            metric.evidence.usage_estimated,
            metric.evidence.cache_usage_observed,
            metric.evidence.request_kind,
            metric.evidence.attempt_group,
            metric.evidence.attempt_number,
            quality,
        ])
        .map_err(|err| AppError::Internal(format!("insert llm request metric failed: {err}")))?;
    Ok(())
}

fn prune_old_metrics(conn: &Connection, now_ts: i64, retention_days: u32) -> Result<(), AppError> {
    if retention_days == 0 {
        return Ok(());
    }
    let cutoff = now_ts - retention_days as i64 * 86_400;
    for (table, column) in [
        ("clock_metrics", "timestamp"),
        ("host_metrics", "timestamp"),
        ("router_metrics", "timestamp"),
        ("client_metrics", "timestamp"),
        ("llm_request_metrics", "timestamp"),
        ("metric_events", "timestamp"),
    ] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE {column} < ?1"),
            params![cutoff],
        )
        .map_err(|err| AppError::Internal(format!("prune {table} failed: {err}")))?;
    }
    Ok(())
}

fn latest_host_status(conn: &Connection) -> Result<Option<HostMetricsStatus>, AppError> {
    conn.query_row(
        "SELECT timestamp, cpu_percent, load_1, load_5, load_15,
                memory_used_bytes, memory_total_bytes, memory_available_bytes,
                swap_used_bytes, swap_total_bytes, disk_used_bytes, disk_total_bytes,
                rx_bytes_per_sec, tx_bytes_per_sec, tcp_established, tcp_time_wait,
                process_open_fds, process_max_fds, process_fd_usage_percent,
                process_threads, process_rss_bytes, process_cpu_percent,
                uptime_secs, process_uptime_secs,disks_json
           FROM host_metrics ORDER BY timestamp DESC LIMIT 1",
        [],
        |row| {
            let disk_used = row.get::<_, Option<i64>>(10)?.unwrap_or_default() as u64;
            let disk_total = row.get::<_, Option<i64>>(11)?.unwrap_or_default() as u64;
            Ok(HostMetricsStatus {
                timestamp: row.get(0)?,
                uptime_secs: opt_i64_to_u64(row.get(22)?),
                cpu_percent: row.get(1)?,
                load_1: row.get(2)?,
                load_5: row.get(3)?,
                load_15: row.get(4)?,
                memory_used_bytes: opt_i64_to_u64(row.get(5)?),
                memory_total_bytes: opt_i64_to_u64(row.get(6)?),
                memory_available_bytes: opt_i64_to_u64(row.get(7)?),
                swap_used_bytes: opt_i64_to_u64(row.get(8)?),
                swap_total_bytes: opt_i64_to_u64(row.get(9)?),
                disks: read_optional_sample(row, 24)?.unwrap_or_else(|| {
                    vec![super::models::DiskUsage {
                        label: "root".into(),
                        mount_point: "/".into(),
                        used_bytes: disk_used,
                        total_bytes: disk_total,
                    }]
                }),
                network: super::models::NetworkMetricsStatus {
                    rx_bytes_per_sec: row.get(12)?,
                    tx_bytes_per_sec: row.get(13)?,
                    tcp_established: opt_i64_to_u64(row.get(14)?),
                    tcp_time_wait: opt_i64_to_u64(row.get(15)?),
                },
                process: super::models::ProcessMetricsStatus {
                    open_fds: opt_i64_to_u64(row.get(16)?),
                    max_fds: opt_i64_to_u64(row.get(17)?),
                    fd_usage_percent: row.get(18)?,
                    threads: opt_i64_to_u64(row.get(19)?),
                    rss_bytes: opt_i64_to_u64(row.get(20)?),
                    cpu_percent: row.get(21)?,
                    uptime_secs: opt_i64_to_u64(row.get(23)?),
                },
            })
        },
    )
    .optional()
    .map_err(|err| AppError::Internal(format!("load latest host metrics failed: {err}")))
}

fn opt_i64_to_u64(value: Option<i64>) -> Option<u64> {
    value.and_then(|v| u64::try_from(v).ok())
}

fn opt_f64_to_u64(value: Option<f64>) -> Option<u64> {
    let value = value?;
    if !value.is_finite() || value < 0.0 || value > u64::MAX as f64 {
        return None;
    }
    Some(value.round() as u64)
}

fn load_clock_series(
    conn: &Connection,
    start_ts: i64,
    end_ts: i64,
    step_secs: i64,
) -> Result<Vec<ClockMetricsPoint>, AppError> {
    let mut statement = conn
        .prepare(
            "SELECT
                (timestamp / ?1) * ?1 AS bucket_ts,
                AVG(offset_ms),
                AVG(uncertainty_ms),
                AVG(valid_sources)
             FROM clock_metrics
             WHERE timestamp >= ?2 AND timestamp < ?3
             GROUP BY bucket_ts
             ORDER BY bucket_ts ASC",
        )
        .map_err(|error| {
            AppError::Internal(format!("prepare clock metrics series failed: {error}"))
        })?;
    let rows = statement
        .query_map(params![step_secs, start_ts, end_ts], |row| {
            Ok(ClockMetricsPoint {
                timestamp: row.get(0)?,
                offset_ms: row.get(1)?,
                uncertainty_ms: row.get(2)?,
                valid_sources: row.get(3)?,
            })
        })
        .map_err(|error| {
            AppError::Internal(format!("query clock metrics series failed: {error}"))
        })?;
    let buckets = collect_rows(rows, "clock metrics series")?;
    Ok(fill_time_axis(
        start_ts,
        end_ts,
        step_secs,
        buckets,
        |point| point.timestamp,
        |timestamp| ClockMetricsPoint {
            timestamp,
            offset_ms: None,
            uncertainty_ms: None,
            valid_sources: None,
        },
    ))
}

fn load_host_series(
    conn: &Connection,
    start_ts: i64,
    end_ts: i64,
    step_secs: i64,
) -> Result<Vec<HostMetricsPoint>, AppError> {
    let mut stmt = conn.prepare(
        "SELECT
            (timestamp / ?1) * ?1 AS bucket_ts,
            AVG(cpu_percent),
            AVG(CASE WHEN memory_total_bytes > 0 THEN memory_used_bytes * 100.0 / memory_total_bytes END),
            AVG(CASE WHEN disk_total_bytes > 0 THEN disk_used_bytes * 100.0 / disk_total_bytes END),
            AVG(process_fd_usage_percent),
            AVG(rx_bytes_per_sec),
            AVG(tx_bytes_per_sec),
            AVG(process_rss_bytes),AVG(process_cpu_percent),disks_json,MAX(timestamp)
         FROM host_metrics
         WHERE timestamp >= ?2 AND timestamp < ?3
         GROUP BY bucket_ts
         ORDER BY bucket_ts ASC",
    ).map_err(|err| AppError::Internal(format!("prepare host metrics series failed: {err}")))?;
    let rows = stmt
        .query_map(params![step_secs, start_ts, end_ts], |row| {
            Ok(HostMetricsPoint {
                timestamp: row.get(0)?,
                cpu_percent: row.get(1)?,
                memory_usage_percent: row.get(2)?,
                disk_usage_percent: row.get(3)?,
                fd_usage_percent: row.get(4)?,
                rx_bytes_per_sec: row.get(5)?,
                tx_bytes_per_sec: row.get(6)?,
                process_rss_bytes: opt_f64_to_u64(row.get(7)?),
                process_cpu_percent: row.get(8)?,
                disks: read_optional_sample(row, 9)?,
            })
        })
        .map_err(|err| AppError::Internal(format!("query host metrics series failed: {err}")))?;
    let buckets = collect_rows(rows, "host metrics series")?;
    Ok(fill_time_axis(
        start_ts,
        end_ts,
        step_secs,
        buckets,
        |p| p.timestamp,
        |ts| HostMetricsPoint {
            timestamp: ts,
            cpu_percent: None,
            memory_usage_percent: None,
            disk_usage_percent: None,
            fd_usage_percent: None,
            rx_bytes_per_sec: None,
            tx_bytes_per_sec: None,
            process_rss_bytes: None,
            process_cpu_percent: None,
            disks: None,
        },
    ))
}

fn load_router_series(
    conn: &Connection,
    start_ts: i64,
    end_ts: i64,
    step_secs: i64,
) -> Result<Vec<RouterMetricsPoint>, AppError> {
    let mut stmt = conn
        .prepare(
            "WITH bucketed AS (
            SELECT *, (timestamp / ?1) * ?1 AS bucket_ts
              FROM router_metrics
             WHERE timestamp >= ?2 AND timestamp < ?3
        ), latest AS (
            SELECT bucket_ts, MAX(timestamp) AS latest_ts FROM bucketed GROUP BY bucket_ts
        )
        SELECT b.bucket_ts, b.active_routes, b.ssh_forward_listeners, b.proxy_inflight,
               b.proxy_upstream_errors_total, b.health_probe_failures_total, b.db_errors_total,
               b.http_connections_json, b.listener_fd_errors_json,b.process_id
          FROM bucketed b
          JOIN latest l ON l.bucket_ts = b.bucket_ts AND l.latest_ts = b.timestamp
         ORDER BY b.bucket_ts ASC",
        )
        .map_err(|err| {
            AppError::Internal(format!("prepare router metrics series failed: {err}"))
        })?;
    let rows = stmt
        .query_map(params![step_secs, start_ts, end_ts], |row| {
            Ok(RouterMetricsPoint {
                timestamp: row.get(0)?,
                active_routes: row.get(1)?,
                forward_listeners: row.get(2)?,
                proxy_inflight: row.get(3)?,
                proxy_upstream_errors_total: row.get(4)?,
                health_probe_failures_total: row.get(5)?,
                db_errors_total: row.get(6)?,
                http_connections: read_optional_sample(row, 7)?,
                listener_fd_errors: read_optional_sample(row, 8)?,
                process_id: row.get(9)?,
            })
        })
        .map_err(|err| AppError::Internal(format!("query router metrics series failed: {err}")))?;
    let buckets = collect_rows(rows, "router metrics series")?;
    Ok(fill_time_axis(
        start_ts,
        end_ts,
        step_secs,
        buckets,
        |p| p.timestamp,
        |ts| RouterMetricsPoint {
            timestamp: ts,
            active_routes: None,
            forward_listeners: None,
            proxy_inflight: None,
            proxy_upstream_errors_total: None,
            health_probe_failures_total: None,
            db_errors_total: None,
            http_connections: None,
            listener_fd_errors: None,
            process_id: None,
        },
    ))
}

fn read_optional_sample<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<T>> {
    row.get::<_, Option<String>>(index)?
        .map(|raw| {
            serde_json::from_str(&raw).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })
        .transpose()
}

fn load_client_series(
    conn: &Connection,
    start_ts: i64,
    end_ts: i64,
    step_secs: i64,
) -> Result<Vec<ClientMetricsPoint>, AppError> {
    let mut statement = conn
        .prepare(
            "WITH bucketed AS (
                SELECT *, (timestamp / ?1) * ?1 AS bucket_ts
                FROM client_metrics
                WHERE timestamp >= ?2 AND timestamp < ?3
             ), latest AS (
                SELECT bucket_ts, MAX(timestamp) AS latest_ts
                FROM bucketed GROUP BY bucket_ts
             )
             SELECT b.bucket_ts, b.total, b.online, b.recovering,
                    b.offline, b.unknown_count
             FROM bucketed b
             JOIN latest l ON l.bucket_ts = b.bucket_ts AND l.latest_ts = b.timestamp
             ORDER BY b.bucket_ts ASC",
        )
        .map_err(|error| {
            AppError::Internal(format!("prepare Client metrics series failed: {error}"))
        })?;
    let rows = statement
        .query_map(params![step_secs, start_ts, end_ts], |row| {
            Ok(ClientMetricsPoint {
                timestamp: row.get(0)?,
                total: row.get(1)?,
                online: row.get(2)?,
                recovering: row.get(3)?,
                offline: row.get(4)?,
                unknown: row.get(5)?,
            })
        })
        .map_err(|error| {
            AppError::Internal(format!("query Client metrics series failed: {error}"))
        })?;
    let buckets = collect_rows(rows, "Client metrics series")?;
    Ok(fill_time_axis(
        start_ts,
        end_ts,
        step_secs,
        buckets,
        |point| point.timestamp,
        |timestamp| ClientMetricsPoint {
            timestamp,
            total: None,
            online: None,
            recovering: None,
            offline: None,
            unknown: None,
        },
    ))
}

/// One aggregation for the alert snapshot, the time series and each top dimension.
pub(super) mod llm;
#[cfg(test)]
use llm::*;

fn fill_time_axis<T, K, F>(
    start_ts: i64,
    end_ts: i64,
    step_secs: i64,
    buckets: Vec<T>,
    key: K,
    blank: F,
) -> Vec<T>
where
    K: Fn(&T) -> i64,
    F: Fn(i64) -> T,
{
    if step_secs <= 0 {
        return buckets;
    }
    let first_bucket = (start_ts / step_secs) * step_secs;
    let last_bucket = ((end_ts - 1) / step_secs) * step_secs;
    let mut existing: HashMap<i64, T> =
        buckets.into_iter().map(|item| (key(&item), item)).collect();
    let mut out = Vec::new();
    let mut ts = first_bucket;
    while ts <= last_bucket {
        match existing.remove(&ts) {
            Some(item) => out.push(item),
            None => out.push(blank(ts)),
        }
        ts += step_secs;
    }
    out
}

fn load_events(
    conn: &Connection,
    limit: usize,
    llm_only: bool,
) -> Result<Vec<MetricEvent>, AppError> {
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='alert_transitions')",
        [], |r| r.get::<_, bool>(0),
    ).map_err(metrics_error)? {
        let mut stmt = conn.prepare(
            "SELECT t.id, t.incident_id, t.transition, t.occurred_at, t.severity, i.kind,
                    t.message, i.entity_kind, i.entity_id, i.title, t.details_json
             FROM alert_transitions t JOIN alert_incidents i ON i.id = t.incident_id
             WHERE t.transition <> 'observed' AND (NOT ?2 OR i.kind GLOB 'llm_*')
             ORDER BY t.occurred_at DESC, t.rowid DESC LIMIT ?1",
        ).map_err(metrics_error)?;
        let rows = stmt.query_map(params![limit as i64, llm_only], |r| {
            let transition: String = r.get(2)?;
            let kind: String = r.get(5)?;
            let title: String = r.get(9)?;
            let facts: serde_json::Value = serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default();
            let mut details = serde_json::json!({
                "transitionId": r.get::<_, String>(0)?, "incidentId": r.get::<_, String>(1)?,
                "transition": transition, "entityKind": r.get::<_, String>(7)?,
                "entityId": r.get::<_, Option<String>>(8)?
            });
            if kind == crate::client_clock::KIND && facts["reason"] == "watch_removed" {
                details["reason"] = "watch_removed".into();
            }
            if (kind == super::llm_held::KIND && facts["reason"] == "no_long_replies")
                || (kind == "llm_target_failing" && facts["reason"] == "no_requests") {
                details["reason"] = facts["reason"].clone();
            }
            Ok(MetricEvent {
                id: None,
                timestamp: r.get(3)?,
                severity: r.get(4)?,
                copy: Some(crate::notification_compose::alert_copy(&kind, &title, &transition, &facts)),
                kind,
                message: r.get(6)?,
                details,
            })
        }).map_err(metrics_error)?;
        return collect_rows(rows, "alert transitions");
    }
    let mut stmt = conn
        .prepare(
            "SELECT id, timestamp, severity, kind, message, details_json
               FROM metric_events WHERE NOT ?2 OR kind GLOB 'llm_*'
              ORDER BY timestamp DESC, id DESC
              LIMIT ?1",
        )
        .map_err(|err| AppError::Internal(format!("prepare metric events failed: {err}")))?;
    let rows = stmt
        .query_map(params![limit as i64, llm_only], |row| {
            let details_raw = row
                .get::<_, Option<String>>(5)?
                .unwrap_or_else(|| "{}".into());
            Ok(MetricEvent {
                id: row.get(0)?,
                timestamp: row.get(1)?,
                severity: row.get(2)?,
                kind: row.get(3)?,
                message: row.get(4)?,
                copy: None,
                details: serde_json::from_str(&details_raw)
                    .unwrap_or_else(|_| serde_json::json!({})),
            })
        })
        .map_err(|err| AppError::Internal(format!("query metric events failed: {err}")))?;
    collect_rows(rows, "metric events")
}

#[cfg(test)]
mod tests {
    mod held_alerts;
    mod legacy;
    mod llm_equivalence;
    mod target_alerts;
    mod unserved;

    use super::*;
    use crate::alerting::{
        models::{AlertChannelPolicy, AlertConditions, AlertDeliveryPolicy},
        store::AlertStore,
    };
    use crate::metrics::models::{
        ClientMetricsSnapshot, DiskUsage, LlmMetricsSnapshot, NetworkMetricsStatus,
        ProcessMetricsStatus,
    };
    use crate::run_health::{RunHealth, RunRecord, RunStatus};
    use crate::test_support::TestDirectory;

    fn test_connection() -> Connection {
        crate::db::initialize_sqlite_runtime().expect("initialize SQLite test runtime");
        Connection::open_in_memory().expect("open in-memory metrics db")
    }

    fn host_alerts(host: &HostMetricsStatus, average: Option<f64>) -> AlertConditions {
        let mut email = crate::email_health::EmailHealth::default();
        email.observe(crate::email_health::Outcome::Accepted, chrono::Utc::now());
        crate::metrics::build_alert_conditions(
            host,
            average,
            &Default::default(),
            None,
            &LlmMetricsSnapshot {
                targets: Some(Default::default()),
                ..Default::default()
            },
            Some(&[]),
            None,
            &Default::default(),
            email,
            (Ok(None), None),
        )
    }

    async fn observe_run(
        store: &AlertStore,
        now: i64,
        run: &RunStatus,
    ) -> Vec<crate::alerting::models::AlertTransition> {
        let conditions = crate::metrics::build_alert_conditions(
            &host_sample(now, 0),
            None,
            &Default::default(),
            None,
            &Default::default(),
            Some(&[]),
            None,
            run,
            Default::default(),
            (Ok(None), None),
        );
        store
            .reconcile_conditions("metrics".into(), conditions, now, 3600, Default::default())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn backup_read_errors_preserve_an_open_warning_until_a_success() {
        use crate::database_backup::{KIND, Reason, Warning};
        let dir = TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("backups.db"));
        let tick = |now, backup| {
            let conditions = crate::metrics::build_alert_conditions(
                &host_sample(now, 0),
                None,
                &Default::default(),
                None,
                &Default::default(),
                Some(&[]),
                None,
                &Default::default(),
                Default::default(),
                (backup, None),
            );
            store.reconcile_conditions("metrics".into(), conditions, now, 3600, Default::default())
        };
        let failed = || {
            Ok(Some(Warning {
                reason: Some(Reason::NoSpace),
                before_failed: true,
            }))
        };
        assert!(tick(100, failed()).await.unwrap().is_empty());
        let warning = tick(130, failed()).await.unwrap();
        assert_eq!(warning.len(), 1);
        assert_eq!(store.list_incidents(10, true).await.unwrap()[0].kind, KIND);
        assert_eq!(warning[0].severity, "warning");
        assert_eq!(warning[0].details["reason"], "no_space");
        let copy = crate::notification_compose::alert_copy(KIND, "", "firing", &warning[0].details);
        assert!(copy.summary_zh.contains("磁盘空间不足") && copy.summary_en.contains("disk space"));
        for t in [140, 200] {
            assert!(
                tick(t, Err(anyhow::anyhow!("unavailable")))
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(tick(210, Ok(None)).await.unwrap().is_empty());
        let closed = tick(270, Ok(None)).await.unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].transition, "resolved");
        assert_eq!(closed[0].incident_id, warning[0].incident_id);
    }

    #[tokio::test]
    async fn offsite_alert_has_only_a_fixed_reason_and_recovers() {
        use crate::database_backup::offsite::{KIND, Reason, Warning};
        let dir = TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("offsite.db"));
        let tick = |now, reason: Option<Reason>| {
            let conditions = crate::metrics::build_alert_conditions(
                &host_sample(now, 0),
                None,
                &Default::default(),
                None,
                &Default::default(),
                Some(&[]),
                None,
                &Default::default(),
                Default::default(),
                (
                    Ok(None),
                    reason.map(|reason| Warning {
                        reason: Some(reason),
                    }),
                ),
            );
            store.reconcile_conditions("metrics".into(), conditions, now, 3600, Default::default())
        };
        let changed = Some(Reason::FingerprintChanged);
        assert!(tick(100, changed).await.unwrap().is_empty());
        let warning = tick(130, changed).await.unwrap();
        assert_eq!(warning.len(), 1);
        assert_eq!(warning[0].severity, "warning");
        assert_eq!(
            warning[0].details,
            serde_json::json!({"reason":"fingerprint_changed"})
        );
        assert_eq!(store.list_incidents(10, true).await.unwrap()[0].kind, KIND);
        let copy = crate::notification_compose::alert_copy(KIND, "", "firing", &warning[0].details);
        assert!(copy.summary_zh.contains("指纹") && copy.summary_en.contains("fingerprint"));
        assert!(tick(140, None).await.unwrap().is_empty());
        let closed = tick(200, None).await.unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].transition, "resolved");
        assert_eq!(closed[0].incident_id, warning[0].incident_id);
    }

    #[tokio::test]
    async fn unexpected_exit_warns_escalates_and_recovers_once() {
        let dir = TestDirectory::new().unwrap();
        let open = || AlertStore::new(dir.path().join("restart.db"));
        let (first, clean) = RunRecord::next(None, 90, None, None);
        assert!(observe_run(&open(), 90, &clean).await.is_empty());
        let (record, one) = RunRecord::next(Some(first), 100, None, Some(93));
        assert!(observe_run(&open(), 100, &one).await.is_empty());
        // Reopening the database retains the 30-second warning candidate.
        let warning = observe_run(&open(), 130, &one).await;
        assert_eq!(warning.len(), 1);
        assert_eq!(warning[0].severity, "warning");
        assert_eq!(warning[0].details["downtimeSecs"], 7);
        let (record, two) = RunRecord::next(Some(record), 140, None, None);
        assert!(observe_run(&open(), 140, &two).await.is_empty());
        let (_, three) = RunRecord::next(Some(record), 150, None, None);
        let store = open();
        let critical = observe_run(&store, 150, &three).await;
        assert_eq!(critical.len(), 1);
        assert_eq!(critical[0].incident_id, warning[0].incident_id);
        assert_eq!(critical[0].transition, "escalated");
        assert_eq!(critical[0].severity, "critical");
        assert_eq!(critical[0].details["count"], 3);
        assert!(three.unexpected_exit(749).is_some());
        assert!(three.unexpected_exit(750).is_none());
        for now in [749, 750, 809] {
            assert!(observe_run(&store, now, &three).await.is_empty());
        }
        let recovered = observe_run(&store, 810, &three).await;
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].transition, "resolved");
        assert!(observe_run(&store, 870, &three).await.is_empty());
        assert!(store.list_incidents(10, true).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn short_clean_restarts_keep_the_original_exit_until_a_stable_run() {
        for restarts in [1, 2] {
            let dir = TestDirectory::new().unwrap();
            let store = AlertStore::new(dir.path().join("restarts.db"));
            let (first, _) = RunRecord::next(None, 90, None, None);
            let (mut record, mut run) = RunRecord::next(Some(first), 100, None, Some(93));
            assert!(observe_run(&store, 100, &run).await.is_empty());
            let warning = observe_run(&store, 130, &run).await.remove(0);
            let mut start = 100;
            for _ in 0..restarts {
                record.stop(dir.path(), start + 120);
                start += 125;
                (record, run) =
                    RunRecord::next(RunRecord::read(dir.path()).unwrap(), start, None, None);
                for t in [start, start + 65] {
                    assert!(observe_run(&store, t, &run).await.is_empty());
                }
                let active = store.list_incidents(5, true).await.unwrap();
                assert_eq!(active.len(), 1);
                assert_eq!(active[0].id, warning.incident_id);
                assert_eq!(active[0].details, warning.details);
            }
            assert!(run.unexpected_exit(start + 599).is_some());
            assert!(run.unexpected_exit(start + 600).is_none());
            for t in [599, 600, 659] {
                assert!(observe_run(&store, start + t, &run).await.is_empty());
            }
            let closed = observe_run(&store, start + 660, &run).await;
            assert_eq!(closed.len(), 1);
            assert_eq!(closed[0].transition, "resolved");
            assert_eq!(closed[0].incident_id, warning.incident_id);
            record.stop(dir.path(), start + 660);
            let (_, clean) = RunRecord::next(
                RunRecord::read(dir.path()).unwrap(),
                start + 665,
                None,
                None,
            );
            assert!(clean.unexpected_exit(start + 665).is_none());
        }
    }

    #[tokio::test]
    async fn ten_eight_second_runs_share_one_incident() {
        let dir = TestDirectory::new().unwrap();
        let path = dir.path().join("short-runs.db");
        let (mut record, _) = RunRecord::next(None, 100, None, None);
        let mut transitions = Vec::new();
        for n in 1..=10 {
            let now = 100 + n * 8;
            let (next, run) = RunRecord::next(Some(record), now, None, None);
            record = next;
            transitions.extend(observe_run(&AlertStore::new(path.clone()), now, &run).await);
        }
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].severity, "critical");
        let incidents = AlertStore::new(path)
            .list_incidents(10, false)
            .await
            .unwrap();
        assert_eq!(incidents.len(), 1);
        assert_eq!(
            incidents[0].fingerprint,
            "router_unexpected_exit:router:router"
        );
        assert_eq!(incidents[0].details["count"], 10);
    }

    #[tokio::test]
    async fn task_failures_are_isolated_redacted_and_resolve_after_restart() {
        use std::sync::Arc;
        let health = Arc::new(RunHealth::default());
        let panic = crate::spawn_background_task("cleanup", health.clone(), async {
            panic!("private /path")
        });
        let other = crate::spawn_background_task("disabled", health.clone(), async { Ok(()) });
        assert!(panic.await.unwrap().is_err());
        other.await.unwrap().unwrap();
        let err = health.clone().spawn("Market payments", async {
            anyhow::bail!("private address")
        });
        assert!(err.await.unwrap().is_err());
        health.shutdown.send_replace(true);
        let late = health
            .clone()
            .spawn("late", async { anyhow::bail!("after shutdown") });
        assert!(late.await.unwrap().is_err());
        let run = health.status();
        assert_eq!(run.tasks.len(), 2);
        let dir = TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("tasks.db"));
        let mut first = run.clone();
        first.tasks.truncate(1);
        assert_eq!(observe_run(&store, 90, &first).await.len(), 1);
        // The second stop is reported while the first is still open.
        let fired = observe_run(&store, 100, &run).await;
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].severity, "critical");
        assert_eq!(
            fired[0].details,
            serde_json::json!({"name":"Market payments","reason":"error",
                "stoppedAt":run.tasks[1].stopped_at})
        );
        let mut incidents = store.list_incidents(10, true).await.unwrap();
        incidents.sort_by_key(|i| i.started_at);
        assert_eq!(
            incidents
                .iter()
                .map(|i| i.fingerprint.as_str())
                .collect::<Vec<_>>(),
            [
                "router_task_stopped:task:cleanup",
                "router_task_stopped:task:Market payments"
            ]
        );
        assert_eq!(incidents[0].details["reason"], "panic");
        assert!(
            !serde_json::to_string(&incidents)
                .unwrap()
                .contains("private")
        );
        let fresh = RunHealth::default().status();
        assert!(observe_run(&store, 120, &fresh).await.is_empty());
        let recovered = observe_run(&store, 180, &fresh).await;
        assert_eq!(recovered.len(), 2);
        for item in recovered {
            assert_eq!(item.transition, "resolved");
            assert!(item.details["name"].is_string());
        }
    }

    #[test]
    fn absent_host_readings_cannot_clear_pressure() {
        let mut host = host_sample(100, 0);
        host.cpu_percent = None;
        host.memory_total_bytes = Some(0);
        host.disks.clear();
        let alerts = host_alerts(&host, Some(90.0));
        assert!(alerts.firing.is_empty());
        for resource in ["cpu", "memory", "disk"] {
            assert!(
                alerts
                    .unavailable
                    .contains(&format!("host_{resource}_pressure:router:router"))
            );
        }
    }

    #[tokio::test]
    async fn platform_email_stays_open_across_idle_time_and_restart_until_acceptance() {
        use crate::email_health::{EmailHealth, Outcome, Reason};
        let dir = TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("email.db"));
        let tick = |now, email| {
            let conditions = crate::metrics::build_alert_conditions(
                &host_sample(now, 0),
                Some(25.0),
                &Default::default(),
                None,
                &Default::default(),
                Some(&[]),
                None,
                &Default::default(),
                email,
                (Ok(None), None),
            );
            store.reconcile_conditions("metrics".into(), conditions, now, 3600, Default::default())
        };
        let at = |t| chrono::DateTime::from_timestamp(t, 0).unwrap();
        let mut email = EmailHealth::default();
        email.observe(Outcome::rejected(401, "validation_error"), at(90));
        assert!(tick(90, email).await.unwrap().is_empty());
        email.observe(Outcome::rejected(403, "suspended_api_key"), at(100));
        let opened = tick(100, email).await.unwrap();
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].transition, "firing");
        assert_eq!(opened[0].details["since"], 90);
        assert_eq!(opened[0].details["count"], 2);
        let current = || store.incident(opened[0].incident_id.clone());
        assert!(tick(700, email).await.unwrap().is_empty());
        let active = current().await.unwrap().unwrap();
        assert_eq!(active.fingerprint, "platform_email_failing:router:router");
        assert_eq!(active.severity, "critical");
        assert_eq!(active.status, "firing");
        assert_eq!(active.details["reason"], "credentials");
        assert!(active.details["evaluation"].is_null());

        let mut restarted = EmailHealth::default();
        for now in [710, 720, 780] {
            if now > 710 {
                restarted.observe(Outcome::Failed(Reason::Unreachable), at(now));
            }
            assert!(tick(now, restarted).await.unwrap().is_empty());
            let active = current().await.unwrap().unwrap();
            assert_eq!(active.status, "firing");
            assert_eq!(active.details["evaluation"], "unavailable");
        }
        restarted.observe(Outcome::Failed(Reason::Unreachable), at(1020));
        assert!(tick(1020, restarted).await.unwrap().is_empty());
        let active = current().await.unwrap().unwrap();
        assert_eq!(active.details["reason"], "unreachable");
        assert_eq!(active.details["count"], 3);
        assert!(active.details["evaluation"].is_null());
        restarted.observe(Outcome::Accepted, at(1021));
        let closed = tick(1030, restarted).await.unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].transition, "resolved");
        assert_eq!(closed[0].incident_id, opened[0].incident_id);
    }

    #[tokio::test]
    async fn a_restart_continues_the_open_email_alert_with_its_start_and_count() {
        use crate::email_health::{Outcome, PlatformEmail, Reason};
        let dir = TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("email.db"));
        let base = chrono::Utc::now().timestamp();
        let tick = |offset, email: &PlatformEmail| {
            let conditions = crate::metrics::build_alert_conditions(
                &host_sample(base + offset, 0),
                Some(25.0),
                &Default::default(),
                None,
                &Default::default(),
                Some(&[]),
                None,
                &Default::default(),
                email.snapshot(),
                (Ok(None), None),
            );
            store.reconcile_conditions(
                "metrics".into(),
                conditions,
                base + offset,
                3600,
                Default::default(),
            )
        };
        let restart = || async {
            let email = PlatformEmail::default();
            if let Some(details) = store.open_email_failure().await.unwrap() {
                email.resume(&details);
            }
            email
        };
        let fail = |email: &PlatformEmail| email.record(Outcome::Failed(Reason::Credentials));

        // Nothing is open: start from zero.
        let first = restart().await;
        assert!(first.snapshot().failing_since.is_none());
        for _ in 0..5 {
            fail(&first);
        }
        let opened = tick(0, &first).await.unwrap();
        assert_eq!(opened.len(), 1);
        let since = opened[0].details["since"].clone();
        assert_eq!(opened[0].details["count"], 5);
        let current = || async {
            let id = opened[0].incident_id.clone();
            store.incident(id).await.unwrap().unwrap()
        };

        // No mail since the restart: still open and not judged, facts kept.
        let second = restart().await;
        assert!(!second.snapshot().firing);
        assert_eq!(second.snapshot().consecutive_failures, 5);
        assert!(tick(600, &second).await.unwrap().is_empty());
        let held = current().await;
        assert_eq!(held.status, "firing");
        assert_eq!(held.details["evaluation"], "unavailable");
        assert_eq!(held.details["count"], 5);

        // The next failure continues the same incident, also after another restart.
        fail(&second);
        assert!(tick(610, &second).await.unwrap().is_empty());
        let third = restart().await;
        fail(&third);
        assert!(tick(620, &third).await.unwrap().is_empty());
        let active = current().await;
        assert_eq!(active.details["since"], since);
        assert_eq!(active.details["count"], 7);
        assert!(active.details["evaluation"].is_null());

        // The first accepted email after a restart closes it once.
        let fourth = restart().await;
        fourth.record(Outcome::Accepted);
        let closed = tick(630, &fourth).await.unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].transition, "resolved");
        assert!(restart().await.snapshot().failing_since.is_none());

        // Evidence from this process wins, and incomplete facts are ignored.
        fourth.resume(&serde_json::json!({"since":1,"count":9,"reason":"quota"}));
        assert_eq!(fourth.snapshot().consecutive_failures, 0);
        let empty = PlatformEmail::default();
        empty.resume(&serde_json::json!({"since":1,"count":9}));
        assert!(empty.snapshot().failing_since.is_none());
    }

    fn supply_alerts(
        now: i64,
        rows: Option<&[crate::metrics::market_routes::ModelRefusal]>,
    ) -> AlertConditions {
        crate::metrics::build_alert_conditions(
            &host_sample(now, 0),
            Some(25.0),
            &Default::default(),
            None,
            &Default::default(),
            rows,
            None,
            &Default::default(),
            Default::default(),
            (Ok(None), None),
        )
    }

    #[tokio::test]
    async fn unlisted_models_share_one_slot_and_listed_models_compete_by_refusals() {
        use crate::metrics::market_routes::tests::decision;
        let dir = TestDirectory::new().unwrap();
        let metrics = MetricsStore::new(dir.path().join("routes.db"), 7);
        let store = AlertStore::new(dir.path().join("alerts.db"));
        let mut items = Vec::new();
        for t in [0, 60_000] {
            for n in 1..=20 {
                let mut d = decision(t, None);
                d.model = format!("fake-{n}");
                d.requests = 2;
                d.candidates = serde_json::json!([]);
                items.push(d);
            }
            for n in 1..=6 {
                let mut d = decision(t, None);
                d.model = format!("m{n}");
                d.requests = n + 1;
                items.push(d);
            }
            for name in ["sk-private", "private@email.test"] {
                let mut d = decision(t, None);
                d.model = name.into();
                d.requests = 100;
                items.push(d);
            }
        }
        metrics.insert_routes(items).await.unwrap();
        let rows = metrics.supply_window(90).await.unwrap();
        let conditions = supply_alerts(90, Some(&rows));
        assert_eq!(conditions.firing.len(), 7);
        assert!(!format!("{conditions:?}").contains("private"));
        let tick = |now, rows| {
            store.reconcile_conditions(
                "metrics".into(),
                supply_alerts(now, rows),
                now,
                300,
                Default::default(),
            )
        };
        assert!(tick(90, Some(&rows)).await.unwrap().is_empty());
        let opened = tick(120, Some(&rows)).await.unwrap();
        assert_eq!(opened.len(), 5);
        assert_eq!(opened[0].details["modelCount"], 20);
        assert_eq!(opened[0].details["models"].as_array().unwrap().len(), 5);
        assert_eq!(opened[0].details["refused"], 80);
        let active = store.list_incidents(10, true).await.unwrap();
        assert_eq!(
            active
                .iter()
                .filter(|i| i.fingerprint == "token_model_unavailable:router:router")
                .count(),
            1
        );
        for n in 3..=6 {
            assert!(
                active
                    .iter()
                    .any(|i| i.fingerprint == format!("token_model_unavailable:model:m{n}"))
            );
        }
        assert!(tick(150, None).await.unwrap().is_empty());
        let held = store.list_incidents(10, true).await.unwrap();
        assert_eq!(held.len(), 5);
        assert!(
            held.iter()
                .all(|i| i.details["evaluation"] == "unavailable")
        );
    }

    #[tokio::test]
    async fn unlisted_supply_has_one_warning_and_requires_five_observed_minutes_to_resolve() {
        use crate::metrics::market_routes::tests::decision;
        let dir = TestDirectory::new().unwrap();
        let metrics = MetricsStore::new(dir.path().join("routes.db"), 7);
        let store = AlertStore::new(dir.path().join("alerts.db"));
        let mut items = Vec::new();
        for (model, start) in [("a", 0), ("b", 0), ("c", 120_000)] {
            for t in [start, start + 60_000] {
                let mut d = decision(t, None);
                d.model = model.into();
                d.candidates = serde_json::json!([]);
                d.requests = 10_000;
                items.push(d);
            }
        }
        metrics.insert_routes(items).await.unwrap();
        let tick = |now, rows| {
            store.reconcile_conditions(
                "metrics".into(),
                supply_alerts(now, rows),
                now,
                300,
                Default::default(),
            )
        };
        let two = metrics.supply_window(90).await.unwrap();
        let three = metrics.supply_window(210).await.unwrap();
        let one = metrics.supply_window(675).await.unwrap();
        assert!(tick(90, Some(&two)).await.unwrap().is_empty());
        let opened = tick(120, Some(&two)).await.unwrap();
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].transition, "firing");
        assert_eq!(opened[0].details["modelCount"], 2);
        let current = || store.incident(opened[0].incident_id.clone());
        for (t, rows, n) in [(210, &three, 3), (675, &one, 1)] {
            assert!(tick(t, Some(rows)).await.unwrap().is_empty());
            let active = current().await.unwrap().unwrap();
            assert_eq!(active.fingerprint, "token_model_unavailable:router:router");
            assert_eq!(active.severity, "warning");
            assert_eq!(active.details["modelCount"], n);
        }
        assert_eq!(
            current().await.unwrap().unwrap().details["models"][0]["model"],
            "c"
        );
        let broken = MetricsStore::new(dir.path().to_owned(), 7);
        let failed = broken.supply_window(1035).await;
        assert!(failed.is_err());
        for start in [735, 1050, 1365] {
            for t in (start..start + 300).step_by(15) {
                assert!(tick(t, Some(&[])).await.unwrap().is_empty());
            }
            let recovering = current().await.unwrap().unwrap();
            assert_eq!(recovering.details["recoveryMinutes"], 5);
            if start == 735 {
                assert!(tick(1035, failed.as_deref().ok()).await.unwrap().is_empty());
                assert_eq!(
                    current().await.unwrap().unwrap().details["evaluation"],
                    "unavailable"
                );
            } else if start == 1050 {
                assert!(tick(1350, Some(&one)).await.unwrap().is_empty());
            }
        }
        let closed = tick(1665, Some(&[])).await.unwrap();
        assert_eq!(closed[0].transition, "resolved");
        assert_eq!(closed[0].incident_id, opened[0].incident_id);
        assert_eq!(closed[0].details["trigger"], opened[0].details);
        assert_eq!(store.list_incidents(10, false).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn cpu_uses_five_minute_average_and_holds_on_incomplete_windows() {
        let dir = TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("cpu.db"));
        let conn = test_connection();
        init_metrics_db(&conn).unwrap();
        let sample = |now, cpu| {
            let mut host = host_sample(now, 0);
            host.cpu_percent = Some(cpu);
            insert_host_metrics(&conn, &host).unwrap();
            host_alerts(&host, cpu_average(&conn, now, 5).unwrap())
        };
        let tick = |now, conditions: AlertConditions| {
            store.reconcile_conditions("metrics".into(), conditions, now, 3600, Default::default())
        };
        for now in (0..=300).step_by(5) {
            let alerts = sample(now, if now == 300 { 100.0 } else { 20.0 });
            assert!(alerts.firing.is_empty());
            if now == 300 {
                assert!(alerts.unavailable.is_empty());
            }
        }
        for now in (900..1140).step_by(5) {
            let alerts = sample(now, 75.0);
            assert!(alerts.firing.is_empty());
            assert!(
                alerts
                    .unavailable
                    .contains("host_cpu_pressure:router:router")
            );
        }
        for now in (1140..1170).step_by(5) {
            let alerts = sample(now, if now == 1165 { 100.0 } else { 75.0 });
            assert!(tick(now, alerts).await.unwrap().is_empty());
        }
        let firing = tick(1170, sample(1170, 50.0)).await.unwrap().remove(0);
        assert_eq!(firing.severity, "warning");
        assert_eq!(
            firing.details,
            serde_json::json!({"cpuPercent":75.0, "windowSeconds":300})
        );
        // A few isolated samples can span 5 minutes without covering 4.
        for now in (1800..=2820).step_by(60) {
            assert!(tick(now, sample(now, 0.0)).await.unwrap().is_empty());
        }
        let held = store.incident(firing.incident_id).await.unwrap().unwrap();
        assert_eq!(held.status, "firing");
        assert_eq!(held.last_seen_at, 1170);
        assert_eq!(held.details["evaluation"], "unavailable");
        assert_eq!(held.copy.summary_zh, "最近 5 分钟主机 CPU 平均使用率 75%。");
        assert_eq!(
            held.copy.summary_en,
            "Host CPU averaged 75% over the last 5 minutes."
        );
    }

    #[tokio::test]
    async fn disk_and_memory_need_thirty_seconds_even_when_critical_at_first_reading() {
        let dir = TestDirectory::new().unwrap();
        let store = AlertStore::new(dir.path().join("direct.db"));
        let tick = |now, high| {
            let mut host = host_sample(now, 0);
            if high {
                host.disks[0].used_bytes = 3800; // 95%
                host.memory_used_bytes = Some(1980); // 99%
            }
            store.reconcile_conditions(
                "metrics".into(),
                host_alerts(&host, None),
                now,
                3600,
                Default::default(),
            )
        };
        for (now, high) in [(0, true), (10, false), (20, true), (49, true)] {
            assert!(tick(now, high).await.unwrap().is_empty());
        }
        let events = tick(50, true).await.unwrap();
        assert_eq!(events.len(), 2);
        assert!(
            events
                .iter()
                .all(|e| e.transition == "firing" && e.severity == "critical")
        );
    }

    #[tokio::test]
    async fn resource_escalation_pages_once_and_downgrade_needs_fifteen_minutes() {
        let dir = TestDirectory::new().unwrap();
        let policy = AlertDeliveryPolicy {
            enabled: true,
            channels: vec![AlertChannelPolicy {
                channel: "telegram".into(),
                min_severity: "action".into(),
            }],
            ..Default::default()
        };
        for (resource, high, below, above) in [
            ("disk", 95, 89, 91),
            ("memory", 99, 91, 93),
            ("fd", 85, 84, 86),
        ] {
            let store = AlertStore::new(dir.path().join(resource));
            let tick = |now, percent: u64| {
                let mut host = host_sample(now, 0);
                match resource {
                    "disk" => host.disks[0].used_bytes = percent * 40,
                    "memory" => host.memory_used_bytes = Some(percent * 20),
                    _ => host.process.fd_usage_percent = Some(percent as f64),
                }
                store.reconcile_conditions(
                    "metrics".into(),
                    host_alerts(&host, None),
                    now,
                    3600,
                    policy.clone(),
                )
            };
            assert!(tick(0, 82).await.unwrap().is_empty());
            let warning = tick(30, 82).await.unwrap().remove(0);
            assert_eq!(warning.severity, "warning");
            assert!(store.list_deliveries(10).await.unwrap().is_empty());
            if resource != "fd" {
                for now in [40, 69] {
                    assert!(tick(now, high).await.unwrap().is_empty());
                }
            }
            let escalation = tick(70, high).await.unwrap().remove(0);
            assert_eq!(escalation.transition, "escalated");
            assert_eq!(escalation.severity, "critical");
            assert_eq!(escalation.incident_id, warning.incident_id);
            for (now, value) in [(80, below), (100, above), (120, below), (140, above)] {
                assert!(tick(now, value).await.unwrap().is_empty());
            }
            for now in (180..1080).step_by(60) {
                assert!(tick(now, below).await.unwrap().is_empty());
            }
            let current = || store.incident(warning.incident_id.clone());
            assert_eq!(current().await.unwrap().unwrap().severity, "critical");
            assert!(tick(1080, below).await.unwrap().is_empty());
            assert_eq!(current().await.unwrap().unwrap().severity, "warning");
            let deliveries = store.list_deliveries(10).await.unwrap();
            assert_eq!(deliveries.len(), 1);
            assert_eq!(deliveries[0].transition_id, escalation.id);
        }
    }

    #[test]
    fn host_series_reads_avg_rss_as_real() {
        let conn = test_connection();
        init_metrics_db(&conn).expect("init metrics db");

        insert_host_metrics(&conn, &host_sample(900, 100)).expect("insert first host sample");
        insert_host_metrics(&conn, &host_sample(910, 102)).expect("insert second host sample");

        let series = load_host_series(&conn, 900, 929, 30).expect("load host series");

        assert_eq!(series.len(), 1);
        assert_eq!(series[0].timestamp, 900);
        assert_eq!(series[0].process_rss_bytes, Some(101));
    }

    #[test]
    fn client_series_uses_latest_sample_in_each_bucket() {
        let conn = test_connection();
        init_metrics_db(&conn).expect("init metrics db");
        insert_client_metrics(
            &conn,
            &ClientMetricsSnapshot {
                timestamp: 900,
                total: 4,
                monitored: 4,
                online: 3,
                recovering: 0,
                offline: 1,
                unknown: 0,
                items: Vec::new(),
            },
        )
        .expect("insert first Client sample");
        insert_client_metrics(
            &conn,
            &ClientMetricsSnapshot {
                timestamp: 910,
                total: 4,
                monitored: 4,
                online: 2,
                recovering: 1,
                offline: 1,
                unknown: 0,
                items: Vec::new(),
            },
        )
        .expect("insert latest Client sample");

        let series = load_client_series(&conn, 900, 929, 30).expect("load Client series");
        assert_eq!(series.len(), 1);
        assert_eq!(series[0].timestamp, 900);
        assert_eq!(series[0].online, Some(2));
        assert_eq!(series[0].recovering, Some(1));
        assert_eq!(series[0].offline, Some(1));
    }

    #[test]
    fn legacy_market_email_metrics_identity_is_physically_removed() {
        let conn = test_connection();
        init_metrics_db(&conn).expect("init metrics db");

        let columns = conn
            .prepare("PRAGMA table_info(llm_request_metrics)")
            .expect("inspect canonical metrics columns")
            .query_map([], |row| row.get::<_, String>(1))
            .expect("query canonical metrics columns")
            .collect::<Result<Vec<_>, _>>()
            .expect("read canonical metrics columns");
        assert!(!columns.iter().any(|column| column == "market_email"));

        let error = conn
            .execute(
                "INSERT INTO llm_request_metrics (
                    timestamp, request_id, route_type, market_email, status
                 ) VALUES (900, 'legacy-write', 'legacy-token-market',
                           'market@example.com', 'success')",
                [],
            )
            .expect_err("retired Market identity column must not exist");
        assert!(error.to_string().contains("market_email"));

        insert_llm_request_metric(&conn, &llm_metric("gateway-write", ""))
            .expect("active metrics writer should remain available");
        let active_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM llm_request_metrics WHERE request_id = 'gateway-write'",
                [],
                |row| row.get(0),
            )
            .expect("read active metric");
        assert_eq!(active_rows, 1);
    }

    #[test]
    fn connection_samples_round_trip_and_legacy_rows_stay_unknown() {
        let conn = test_connection();
        init_metrics_db(&conn).unwrap();
        let mut router = RouterMetricsStatus::default();
        router.http_connections.idle = 604;
        router.listener_fd_errors.forward_accept.emfile = 3;
        insert_router_metrics(&conn, 900, &router).unwrap();
        conn.execute("UPDATE router_metrics SET http_connections_json = NULL, listener_fd_errors_json = NULL", []).unwrap();
        init_metrics_db(&conn).unwrap();
        insert_router_metrics(&conn, 960, &router).unwrap();
        let points = load_router_series(&conn, 900, 1080, 60).unwrap();
        assert!(points[0].http_connections.is_none());
        assert_eq!(points[1].http_connections.unwrap().idle, 604);
        assert_eq!(
            points[1].listener_fd_errors.unwrap().forward_accept.emfile,
            3
        );
        assert!(points[2].listener_fd_errors.is_none());
    }

    #[test]
    fn router_metrics_persist_all_ssh_forwarding_counters() {
        let conn = test_connection();
        init_metrics_db(&conn).expect("init metrics db");
        let router = RouterMetricsStatus {
            ssh_pending_channel_opens: 11,
            ssh_channel_open_started_total: 12,
            ssh_channel_open_succeeded_total: 13,
            ssh_channel_open_explicit_failures_total: 14,
            ssh_channel_open_timeout_total: 15,
            ssh_channel_open_session_errors_total: 16,
            ssh_channel_open_cancelled_total: 17,
            ssh_active_bridges: 18,
            ssh_bridge_created_total: 19,
            ssh_bridge_completed_total: 20,
            ssh_bridge_cancelled_total: 21,
            ssh_bridge_write_stall_total: 22,
            ssh_bridge_half_close_idle_total: 23,
            ssh_bridge_io_errors_total: 24,
            ssh_forward_capacity_rejected_total: 25,
            ..Default::default()
        };
        insert_router_metrics(&conn, 900, &router).expect("insert router metrics");

        let stored: Vec<i64> = conn
            .query_row(
                "SELECT ssh_pending_channel_opens, ssh_channel_open_started_total,
                        ssh_channel_open_succeeded_total,
                        ssh_channel_open_explicit_failures_total,
                        ssh_channel_open_timeout_total,
                        ssh_channel_open_session_errors_total,
                        ssh_channel_open_cancelled_total,
                        ssh_active_bridges, ssh_bridge_created_total,
                        ssh_bridge_completed_total, ssh_bridge_cancelled_total,
                        ssh_bridge_write_stall_total, ssh_bridge_half_close_idle_total,
                        ssh_bridge_io_errors_total, ssh_forward_capacity_rejected_total
                   FROM router_metrics WHERE timestamp = 900",
                [],
                |row| (0..15).map(|index| row.get(index)).collect(),
            )
            .expect("read SSH forwarding metrics");
        assert_eq!(stored, (11..=25).collect::<Vec<_>>());
    }

    #[test]
    fn metrics_sample_transaction_rolls_back_partial_history() {
        let mut conn = test_connection();
        init_metrics_db(&conn).expect("init metrics db");
        conn.execute("DROP TABLE router_metrics", [])
            .expect("remove router metrics table");
        let host = host_sample(900, 512);
        let router = RouterMetricsStatus::default();
        let clients = ClientMetricsSnapshot {
            timestamp: 900,
            ..Default::default()
        };

        assert!(insert_metrics_sample(&mut conn, &host, &router, Some(&clients)).is_err());
        let host_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM host_metrics", [], |row| row.get(0))
            .unwrap();
        let client_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM client_metrics", [], |row| row.get(0))
            .unwrap();
        assert_eq!(host_rows, 0);
        assert_eq!(client_rows, 0);
    }

    #[test]
    fn service_windows_require_evidence_and_group_by_terminal_time() {
        let conn = test_connection();
        init_metrics_db(&conn).unwrap();
        for (id, http, stream, code, expected) in [
            ("ok", 200, "completed", None, "success"),
            ("lost", 200, "client_cancelled", None, "cancelled"),
            ("sse", 200, "upstream_error", None, "upstream_error"),
            ("backend", 503, "failed", None, "service_error"),
            ("slow", 504, "", None, "timeout"),
            (
                "policy",
                429,
                "",
                Some("value_quota_exhausted"),
                "quota_used",
            ),
            (
                "auth",
                401,
                "",
                Some("upstream_auth_rejected"),
                "upstream_auth",
            ),
            (
                "limit",
                429,
                "",
                Some("upstream_rate_limited"),
                "upstream_limit",
            ),
            ("caller", 400, "", None, "client_error"),
            ("no-origin", 429, "", None, "unknown"),
            ("unlabelled-disconnect", 499, "", None, "unknown"),
            ("ambiguous-gateway", 200, "unexpected", None, "unknown"),
            ("pending", 200, "pending", None, "pending"),
        ] {
            let mut m = llm_metric(id, "");
            m.route_type = "gateway".into();
            m.status = if http < 400 { "success" } else { "error" }.into();
            m.http_status = Some(http);
            m.usage_state = Some(
                if stream == "pending" {
                    "pending"
                } else {
                    "observed"
                }
                .into(),
            );
            m.stream_status = Some(stream.into());
            m.evidence.failure_kind = code.map(str::to_owned);
            m.evidence.ended_at = Some(1005);
            insert_llm_request_metric(&conn, &m).unwrap();
            let reason: String = conn
                .query_row(
                    "SELECT service_reason FROM llm_service_observations_v4 WHERE request_id=?1",
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(reason, expected, "{id}");
        }
        let mut models_list = llm_metric("catalog", "");
        models_list.evidence.outcome = Some("not_inference".into());
        models_list.evidence.ended_at = Some(1005);
        models_list.http_status = Some(503);
        insert_llm_request_metric(&conn, &models_list).unwrap();
        let w = load_llm_snapshot(&conn, 10, 1010).unwrap().service;
        assert_eq!(
            (
                w.succeeded,
                w.failed,
                w.cancelled,
                w.rejected,
                w.pending,
                w.unknown
            ),
            (1, 5, 1, 2, 1, 3)
        );
        assert_eq!(w.error_rate, Some(5.0 / 6.0));
        let items = load_llm_top(&conn, 1000, 1010, "requests", 10).unwrap();
        assert_eq!(items[0].requests, 0);
        assert_eq!(items[0].service.failed, 5);
        assert_eq!(
            load_llm_series(&conn, 1000, 1010, 10).unwrap()[0]
                .service
                .failed,
            5
        );
    }

    #[test]
    fn causal_proxy_timeout_survives_late_reports_in_both_orders() {
        for proxy_first in [true, false] {
            let conn = test_connection();
            init_metrics_db(&conn).unwrap();
            let mut proxy = llm_metric("slow", "");
            proxy.http_status = Some(200);
            proxy.evidence.proxy_cause = Some("timeout".into());
            proxy.evidence.ended_at = Some(970);
            let mut signed = llm_metric("slow", "");
            signed.stream_started = true;
            signed.http_status = Some(200);
            signed.stream_status = Some("client_cancelled".into());
            signed.usage_state = Some("interrupted".into());
            signed.usage_revision = 4;
            signed.evidence.outcome = Some("interrupted".into());
            signed.evidence.ended_at = Some(975);
            for m in if proxy_first {
                [&proxy, &signed]
            } else {
                [&signed, &proxy]
            } {
                insert_llm_request_metric(&conn, m).unwrap();
            }
            let mut pending = signed.clone();
            pending.usage_revision = 5;
            pending.status = "pending".into();
            pending.stream_status = Some("pending".into());
            pending.usage_state = Some("pending".into());
            pending.evidence = Default::default();
            insert_llm_request_metric(&conn, &pending).unwrap();
            let w = load_llm_snapshot(&conn, 2, 971).unwrap().service;
            assert_eq!(
                (w.failed, w.cancelled, w.reasons.get("timeout")),
                (1, 0, Some(&1))
            );
            assert_eq!(load_llm_snapshot(&conn, 9, 980).unwrap().service.failed, 0);
        }
    }

    #[test]
    fn concurrency_classification_survives_metric_enrichment_in_any_order() {
        let conn = test_connection();
        init_metrics_db(&conn).expect("init metrics db");

        for (request_id, first_kind, second_kind) in [
            (
                "generic-then-concurrency",
                "upstream_error",
                "concurrency_limited",
            ),
            (
                "concurrency-then-generic",
                "concurrency_limited",
                "upstream_error",
            ),
        ] {
            insert_llm_request_metric(&conn, &llm_metric(request_id, first_kind))
                .expect("insert first metric");
            insert_llm_request_metric(&conn, &llm_metric(request_id, second_kind))
                .expect("enrich metric");

            let stored: String = conn
                .query_row(
                    "SELECT error_kind FROM llm_request_metrics WHERE request_id = ?1",
                    params![request_id],
                    |row| row.get(0),
                )
                .expect("read merged classification");
            assert_eq!(stored, "concurrency_limited");
        }
    }

    #[test]
    fn restart_does_not_change_latency_samples_or_move_completions() {
        let conn = test_connection();
        init_metrics_db(&conn).unwrap();
        let snapshot = || load_llm_snapshot(&conn, 80_000, 80_000).unwrap();
        let mut m = llm_metric("long", "");
        m.http_status = Some(200);
        m.status = "success".into();
        m.usage_state = Some("observed".into());
        m.latency_ms = Some(7_200_000);
        m.gateway_id = Some("gw".into());
        m.actual_model = Some("model".into());
        insert_llm_request_metric(&conn, &m).unwrap();
        assert_eq!(snapshot().p95_latency_ms, Some(7_200_000));

        m.status = "error".into();
        m.http_status = Some(0);
        m.error_kind = Some("interrupted".into());
        m.usage_state = Some("interrupted".into());
        m.latency_ms = Some(77_484_756);
        for id in ["old", "queued", "new", "explicit"] {
            m.request_id = Some(id.into());
            if id == "new" {
                m.latency_ms = Some(0);
            }
            if id == "explicit" {
                m.http_status = Some(502);
                m.latency_ms = Some(77_484_756);
                m.evidence.failure_kind = Some("server_restarted".into());
                m.evidence.ended_at = Some(79_000);
            }
            insert_llm_request_metric(&conn, &m).unwrap();
        }
        // A pre-fix row without failure details. Keep the original service_time expression.
        conn.execute(
            "UPDATE llm_request_metrics SET latency_ms=77484756, service_ended_at=NULL
                      WHERE request_id='old'",
            [],
        )
        .unwrap();
        let s = snapshot();
        assert_eq!(s.p95_latency_ms, Some(7_200_000));
        assert_eq!(
            (s.service.succeeded, s.service.unknown, s.service.failed),
            (1, 3, 1)
        );
        assert_eq!(s.service.last_failure_at, Some(79_000));
        assert_eq!(s.tps_sample_count, 0);
        for by in ["model", "share", "gateway"] {
            let top = load_llm_top(&conn, 0, 80_000, by, 10).unwrap();
            assert_eq!(top[0].requests, 5);
            assert_eq!(top[0].p95_latency_ms, Some(7_200_000));
        }
        let late = load_llm_snapshot(&conn, 1, 78_385).unwrap();
        assert_eq!(late.service.unknown, 2);
        assert_eq!(late.p95_latency_ms, None);
        assert!(
            load_llm_top(&conn, 78_384, 78_385, "latency", 10)
                .unwrap()
                .is_empty()
        );
        let stored = |id| {
            conn.query_row(
                "SELECT latency_ms FROM llm_request_metrics WHERE request_id=?1",
                [id],
                |r| r.get::<_, Option<i64>>(0),
            )
            .unwrap()
            .unwrap_or(0)
        };
        assert_eq!(stored("old"), 77_484_756);
        assert_eq!(stored("queued"), 0);
        assert_eq!(stored("explicit"), 0);
        // Legacy gateways used the status string as the failure code.
        conn.execute(
            "UPDATE llm_request_metrics SET stream_status='server_restarted',latency_ms=77484756
                      WHERE request_id='explicit'",
            [],
        )
        .unwrap();
        assert_eq!(snapshot().p95_latency_ms, Some(7_200_000));
    }

    #[test]
    fn llm_performance_uses_completed_streams_and_output_tokens_only() {
        let conn = test_connection();
        init_metrics_db(&conn).expect("init metrics db");

        let mut observed = llm_metric("observed", "");
        observed.timestamp = chrono::Utc::now().timestamp() - 10;
        observed.status = "success".into();
        observed.error_kind = None;
        observed.http_status = Some(200);
        observed.latency_ms = Some(5_000);
        observed.ttft_ms = Some(1_000);
        observed.stream_started = true;
        observed.stream_completed = true;
        observed.usage_state = Some("observed".into());
        observed.stream_status = Some("completed".into());
        observed.usage_revision = 2;
        observed.input_tokens = Some(9_000);
        observed.output_tokens = Some(40);
        observed.total_tokens = Some(9_040);
        insert_llm_request_metric(&conn, &observed).expect("insert observed stream");

        let mut missing = observed.clone();
        missing.request_id = Some("missing".into());
        missing.ttft_ms = Some(2_000);
        missing.usage_state = Some("missing".into());
        missing.output_tokens = Some(500);
        insert_llm_request_metric(&conn, &missing).expect("insert missing usage stream");

        let mut interrupted = observed.clone();
        interrupted.request_id = Some("interrupted".into());
        interrupted.status = "error".into();
        interrupted.stream_completed = false;
        interrupted.usage_state = Some("interrupted".into());
        interrupted.stream_status = Some("interrupted".into());
        insert_llm_request_metric(&conn, &interrupted).expect("insert interrupted stream");

        let snapshot = load_llm_snapshot(&conn, 300, chrono::Utc::now().timestamp())
            .expect("load llm snapshot");
        assert_eq!(snapshot.ttft_sample_count, 2);
        assert_eq!(snapshot.tps_sample_count, 1);
        assert_eq!(snapshot.average_ttft_ms, Some(1_500.0));
        assert_eq!(snapshot.average_tps, Some(8.0));

        let top = load_llm_top(
            &conn,
            chrono::Utc::now().timestamp() - 300,
            chrono::Utc::now().timestamp(),
            "share-performance",
            10,
        )
        .expect("load share performance");
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].ttft_sample_count, 2);
        assert_eq!(top[0].tps_sample_count, 1);
        assert_eq!(top[0].average_tps, Some(8.0));
    }

    #[test]
    fn older_usage_revision_cannot_replace_completed_metric() {
        let conn = test_connection();
        init_metrics_db(&conn).expect("init metrics db");

        let mut completed = llm_metric("revisioned", "");
        completed.status = "success".into();
        completed.error_kind = None;
        completed.http_status = Some(200);
        completed.latency_ms = Some(4_000);
        completed.ttft_ms = Some(500);
        completed.stream_started = true;
        completed.stream_completed = true;
        completed.usage_state = Some("observed".into());
        completed.stream_status = Some("completed".into());
        completed.usage_revision = 2;
        completed.output_tokens = Some(35);
        insert_llm_request_metric(&conn, &completed).expect("insert completed metric");

        let mut stale = completed.clone();
        stale.status = "pending".into();
        stale.ttft_ms = None;
        stale.stream_completed = false;
        stale.usage_state = Some("pending".into());
        stale.stream_status = Some("pending".into());
        stale.usage_revision = 1;
        stale.output_tokens = Some(0);
        insert_llm_request_metric(&conn, &stale).expect("attempt stale metric update");

        let stored: (String, i64, String, String, i64, i64) = conn
            .query_row(
                "SELECT status, stream_completed, usage_state, stream_status, usage_revision, output_tokens
                   FROM llm_request_metrics WHERE request_id = 'revisioned'",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .expect("read revisioned metric");
        assert_eq!(
            stored,
            (
                "success".into(),
                1,
                "observed".into(),
                "completed".into(),
                2,
                35
            )
        );
    }

    #[test]
    fn client_503_enriches_the_proxy_models_in_either_order() {
        let c = test_connection();
        init_metrics_db(&c).unwrap();
        for client_first in [false, true] {
            for (name, actual) in [
                (None, None),
                (None, Some("provider")),
                (Some("client"), Some("provider")),
            ] {
                let id = format!("client-{client_first}-{name:?}-{actual:?}");
                let mut proxy = llm_metric(&id, "upstream_error");
                proxy.http_status = Some(503);
                proxy.requested_model = Some("router".into());
                let mut client = proxy.clone();
                client.usage_state = Some("missing".into());
                client.requested_model = name.map(str::to_owned);
                client.actual_model = actual.map(str::to_owned);
                let order = if client_first {
                    [&client, &proxy]
                } else {
                    [&proxy, &client]
                };
                for row in order {
                    insert_llm_request_metric(&c, row).unwrap();
                }
                let stored: (String, Option<String>) = c.query_row(
                    "SELECT requested_model,actual_model FROM llm_request_metrics WHERE request_id=?1",
                    [&id], |r| Ok((r.get(0)?, r.get(1)?)),
                ).unwrap();
                assert_eq!(
                    stored,
                    (name.unwrap_or("router").into(), client.actual_model)
                );
            }
        }
    }

    #[test]
    fn share_terminal_and_gateway_context_merge_independently_of_arrival_order() {
        for gateway_first in [true, false] {
            let conn = test_connection();
            init_metrics_db(&conn).expect("init metrics db");

            let mut terminal = llm_metric("cross-source", "");
            terminal.timestamp = 902;
            terminal.subdomain = None;
            terminal.status = "success".into();
            terminal.error_kind = None;
            terminal.http_status = Some(200);
            terminal.latency_ms = Some(5_000);
            terminal.ttft_ms = Some(1_000);
            terminal.stream_started = true;
            terminal.stream_completed = true;
            terminal.usage_state = Some("observed".into());
            terminal.stream_status = Some("completed".into());
            terminal.usage_revision = 2;
            terminal.requested_model = Some("requested-model".into());
            terminal.actual_model = Some("actual-model".into());
            terminal.output_tokens = Some(40);

            let mut gateway = terminal.clone();
            gateway.timestamp = 901;
            gateway.route_type = "gateway".into();
            gateway.gateway_id = Some("gateway-fixture".into());
            gateway.subdomain = Some("share-subdomain".into());
            gateway.stream_started = false;
            gateway.stream_completed = true;
            gateway.ttft_ms = None;
            gateway.stream_status = Some("success".into());
            gateway.usage_revision = 0;

            let ordered = if gateway_first {
                [&gateway, &terminal]
            } else {
                [&terminal, &gateway]
            };
            for metric in ordered {
                insert_llm_request_metric(&conn, metric).expect("merge cross-source metric");
            }

            let stored: (
                String,
                String,
                String,
                String,
                i64,
                String,
                String,
                i64,
                i64,
            ) = conn
                .query_row(
                    "SELECT route_type, gateway_id, subdomain, status, stream_completed,
                            usage_state, stream_status, usage_revision, output_tokens
                       FROM llm_request_metrics WHERE request_id = 'cross-source'",
                    [],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                            row.get(7)?,
                            row.get(8)?,
                        ))
                    },
                )
                .expect("read cross-source metric");
            assert_eq!(
                stored,
                (
                    "direct".into(),
                    "gateway-fixture".into(),
                    "share-subdomain".into(),
                    "success".into(),
                    1,
                    "observed".into(),
                    "completed".into(),
                    2,
                    40,
                ),
                "gateway_first={gateway_first}"
            );
        }
    }

    #[test]
    fn substitution_success_rate_ignores_pending_requests() {
        let conn = test_connection();
        init_metrics_db(&conn).expect("init metrics db");

        for (request_id, status) in [
            ("substitution-success", "success"),
            ("substitution-error", "error"),
            ("substitution-pending", "pending"),
        ] {
            let mut metric = llm_metric(request_id, "upstream_error");
            metric.status = status.into();
            metric.http_status = Some(if status == "error" { 503 } else { 200 });
            metric.stream_status = Some(
                if status == "success" {
                    "completed"
                } else {
                    status
                }
                .into(),
            );
            metric.usage_state = Some(
                if status == "pending" {
                    "pending"
                } else {
                    "observed"
                }
                .into(),
            );
            metric.requested_model = Some("requested-model".into());
            metric.actual_model = Some("actual-model".into());
            insert_llm_request_metric(&conn, &metric).expect("insert substitution metric");
        }

        assert_eq!(
            load_substitution_success_rate(&conn, 0, 1_000)
                .expect("load substitution success rate"),
            Some(0.5)
        );
    }

    #[tokio::test]
    async fn clear_is_atomic_preserves_incidents_and_rejects_stale_writes() {
        let path = std::env::temp_dir().join(format!("clear-{}.db", uuid::Uuid::new_v4()));
        let store = MetricsStore::new(path.clone(), 7);
        store.init().await.unwrap();
        assert!(
            store
                .series("7d".into(), "1s".into(), None, None)
                .await
                .is_err()
        );
        let conn = store.open().unwrap();
        let now = chrono::Utc::now().timestamp();
        insert_host_metrics(&conn, &host_sample(now - 5, 1024)).unwrap();
        let mut metric = llm_metric("clear-test", "");
        metric.timestamp = now - 5;
        insert_llm_request_metric(&conn, &metric).unwrap();
        conn.execute_batch("CREATE TABLE alert_incidents(id TEXT);
            INSERT INTO alert_incidents VALUES ('retained');
            CREATE TRIGGER refuse_clear BEFORE DELETE ON llm_request_metrics BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
        assert!(store.clear().await.is_err());
        assert_eq!(
            store.latest_sample_timestamps().await.unwrap().0,
            Some(now - 5)
        );
        conn.execute_batch("DROP TRIGGER refuse_clear").unwrap();
        store.clear().await.unwrap();
        assert_eq!(
            store
                .write_batch(vec![metric], [i64::MAX; 2])
                .await
                .unwrap(),
            [0, 0]
        );
        assert_eq!(store.llm_snapshot(300).await.unwrap().rpm, 0.);
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM alert_incidents", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        drop(conn);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn duration_and_point_budgets_are_checked() {
        for label in [
            "0m",
            "-1m",
            "+5s",
            "🍎",
            "9223372036854775807d",
            "367d",
            "30",
        ] {
            assert_eq!(parse_duration_to_secs(label), None);
        }
        assert_eq!(parse_duration_to_secs("7d"), Some(604800));
    }

    #[test]
    fn late_usage_and_causal_error_are_independent_in_both_orders() {
        for proxy_first in [true, false] {
            let conn = test_connection();
            init_metrics_db(&conn).unwrap();
            let mut proxy = llm_metric("slow", "");
            proxy.status = "success".into();
            proxy.http_status = Some(200);
            proxy.evidence.proxy_cause = Some("timeout".into());
            proxy.evidence.ended_at = Some(950);
            let mut usage = llm_metric("slow", "");
            usage.http_status = Some(200);
            usage.stream_status = Some("incomplete".into());
            usage.stream_started = true;
            usage.usage_state = Some("observed".into());
            usage.total_tokens = Some(3000);
            usage.usage_revision = 2;
            usage.evidence.ended_at = Some(960);
            for m in if proxy_first {
                [&proxy, &usage]
            } else {
                [&usage, &proxy]
            } {
                insert_llm_request_metric(&conn, m).unwrap();
            }
            let mut missing = usage.clone();
            missing.usage_state = Some("missing".into());
            missing.total_tokens = Some(0);
            missing.usage_revision = 3;
            insert_llm_request_metric(&conn, &missing).unwrap();
            let s = load_llm_snapshot(&conn, 300, 1000).unwrap();
            assert_eq!(
                (
                    s.tpm,
                    s.error_rate,
                    s.service.failed,
                    s.service.last_failure_at
                ),
                (Some(600.), Some(1.), 1, Some(950))
            );
            assert_eq!(s.input_tpm, None);
        }
    }

    #[test]
    fn usage_coverage_edges_and_retries_are_consistent_across_queries() {
        let conn = test_connection();
        init_metrics_db(&conn).unwrap();
        let mut m = llm_metric("long", "");
        m.timestamp = 500;
        m.http_status = Some(200);
        m.status = "success".into();
        m.evidence.ended_at = Some(994);
        m.usage_state = Some("observed".into());
        m.total_tokens = Some(3000);
        m.requested_model = Some("same".into());
        m.actual_model = m.requested_model.clone();
        m.evidence.attempt_group = Some("group".into());
        m.evidence.attempt_number = Some(2);
        insert_llm_request_metric(&conn, &m).unwrap();
        let snapshot = load_llm_snapshot(&conn, 300, 995).unwrap();
        assert_eq!(
            (
                snapshot.rpm,
                snapshot.tpm,
                snapshot.retried_requests,
                snapshot.failover_success_rate,
                snapshot.substitution_success_rate
            ),
            (0., Some(600.), 1, Some(1.), None)
        );
        let buckets = load_llm_series(&conn, 695, 995, 30).unwrap();
        assert_eq!(buckets.first().unwrap().bucket_secs, 25);
        assert_eq!(buckets.last().unwrap().bucket_secs, 5);
        assert_eq!(buckets.last().unwrap().tpm, Some(36000.));
        assert_eq!(load_llm_snapshot(&conn, 300, 994).unwrap().tpm, None);
        assert_eq!(load_llm_snapshot(&conn, 3600, 4000).unwrap().tpm, Some(50.));
        m.timestamp = 910;
        m.evidence.attempt_group = None;
        m.evidence.attempt_number = None;
        for state in [
            "pending",
            "missing",
            "estimated",
            "observed",
            "image",
            "catalog",
        ] {
            m.request_id = Some(state.into());
            m.evidence.ended_at = Some(930);
            m.usage_state = Some(state.into());
            m.total_tokens = Some(if state == "observed" { 0 } else { 100 });
            m.evidence.request_kind = (state == "image").then(|| "image".into());
            m.evidence.outcome = (state == "catalog").then(|| "not_inference".into());
            insert_llm_request_metric(&conn, &m).unwrap();
        }
        let s = load_llm_snapshot(&conn, 300, 994).unwrap();
        assert_eq!(
            (
                s.rpm,
                s.tpm,
                s.usage.confirmed,
                s.usage.estimated,
                s.usage.pending,
                s.usage.missing
            ),
            (0.8, Some(0.), 1, 1, 1, 1)
        );
        let top = load_llm_top(&conn, 695, 995, "tokens", 10).unwrap();
        assert_eq!((top[0].requests, top[0].total_tokens), (4, Some(3000)));
        let mut blocked = llm_metric("blocked", "concurrency_limited");
        blocked.http_status = Some(429);
        insert_llm_request_metric(&conn, &blocked).unwrap();
        let p = load_llm_series(&conn, 900, 930, 30).unwrap().remove(0);
        assert_eq!(
            (p.rate_limit_per_minute, p.concurrency_per_minute),
            (0., 2.)
        );
    }

    #[test]
    fn history_preserves_sampling_gaps_and_all_mounts() {
        let mut conn = test_connection();
        init_metrics_db(&conn).unwrap();
        let mut host = host_sample(900, 100);
        host.disks = vec![
            super::super::models::DiskUsage {
                label: "root".into(),
                mount_point: "/".into(),
                used_bytes: 1,
                total_bytes: 10,
            },
            super::super::models::DiskUsage {
                label: "data".into(),
                mount_point: "/data".into(),
                used_bytes: 95,
                total_bytes: 100,
            },
        ];
        insert_metrics_sample(&mut conn, &host, &Default::default(), None).unwrap();
        let host_points = load_host_series(&conn, 900, 960, 30).unwrap();
        assert_eq!(host_points[0].disk_usage_percent, Some(95.));
        assert_eq!(host_points[0].disks.as_ref().unwrap().len(), 2);
        assert_eq!(
            latest_host_status(&conn)
                .unwrap()
                .unwrap()
                .busiest_disk()
                .unwrap()
                .mount_point,
            "/data"
        );
        let router = load_router_series(&conn, 900, 960, 30).unwrap();
        assert_eq!(
            (router[0].db_errors_total, router[1].db_errors_total),
            (Some(0), None)
        );
        assert!(
            load_client_series(&conn, 900, 960, 30)
                .unwrap()
                .iter()
                .all(|p| p.online.is_none())
        );
    }

    #[test]
    fn client_removal_event_carries_the_closure_reason_without_private_details() {
        let conn = test_connection();
        conn.execute_batch(r#"CREATE TABLE alert_incidents(id TEXT,kind TEXT,entity_kind TEXT,entity_id TEXT,title TEXT);
            CREATE TABLE alert_transitions(id TEXT,incident_id TEXT,transition TEXT,severity TEXT,message TEXT,occurred_at INTEGER,details_json TEXT);
            INSERT INTO alert_incidents VALUES('a','client_entry_failing','client','one','Client');
            INSERT INTO alert_transitions VALUES('1','a','resolved','warning','closed',901,'{"reason":"watch_removed","name":"alpha","error":"private"}');"#).unwrap();
        let row = load_events(&conn, 1, false).unwrap().remove(0);
        assert_eq!(row.details["reason"], "watch_removed");
        assert!(row.details.get("error").is_none());
        assert!(row.copy.unwrap().summary_zh.contains("不再跟踪"));
    }

    #[test]
    fn events_follow_incident_transitions_including_resolution() {
        let conn = test_connection();
        init_metrics_db(&conn).unwrap();
        conn.execute_batch(r#"CREATE TABLE alert_incidents(id TEXT,kind TEXT,entity_kind TEXT,entity_id TEXT,title TEXT);
            CREATE TABLE alert_transitions(id TEXT,incident_id TEXT,transition TEXT,severity TEXT,message TEXT,occurred_at INTEGER,details_json TEXT);
            INSERT INTO alert_incidents VALUES('a','llm_error_rate','router','router','LLM'),('b','client_offline','client','client','Offline');
            INSERT INTO alert_transitions VALUES
              ('1','a','firing','warning','slow',900,'{}'),('2','a','resolved','info','ok',901,'{}'),
              ('3','b','firing','warning','offline',901,'{"clientLabel":"X"}'),
              ('4','b','observed','warning','repeat',902,'{}'),
              ('5','b','resolved','info','online',961,'{"clientLabel":"X","durationSecs":60}');"#).unwrap();
        let events = load_events(&conn, 4, false).unwrap();
        assert_eq!(events.len(), 4);
        assert!(events.iter().all(|e| e.details["transition"] != "observed"));
        let recovered = events[0].copy.as_ref().unwrap();
        assert_eq!(recovered.title_zh, "Client 已恢复");
        assert_eq!(
            recovered.summary_en,
            "Client X is back online. The alert lasted 1 minute."
        );
        let firing = events[1].copy.as_ref().unwrap();
        assert_eq!(firing.title_en, "Client offline");
        assert_eq!(firing.summary_zh, "Client X 已确认离线。");
        let llm = load_events(&conn, 10, true).unwrap();
        assert_eq!(llm.len(), 2);
        assert_eq!(llm[0].details["transitionId"], "2");
    }

    fn llm_metric(request_id: &str, error_kind: &str) -> LlmRequestMetric {
        LlmRequestMetric {
            evidence: Default::default(),
            timestamp: 900,
            request_id: Some(request_id.to_string()),
            route_type: "direct".into(),
            gateway_id: None,
            share_id: Some("share-1".into()),
            subdomain: Some("share-1".into()),
            app_type: Some("codex".into()),
            provider: None,
            requested_model: None,
            actual_model: None,
            status: "error".into(),
            error_kind: Some(error_kind.to_string()),
            http_status: Some(409),
            latency_ms: Some(0),
            ttft_ms: None,
            stream_started: false,
            stream_completed: false,
            usage_state: None,
            stream_status: None,
            usage_revision: 0,
            input_tokens: None,
            output_tokens: None,
            total_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            estimated_cost_usd: None,
        }
    }

    fn host_sample(timestamp: i64, rss_bytes: u64) -> HostMetricsStatus {
        HostMetricsStatus {
            timestamp,
            uptime_secs: Some(120),
            cpu_percent: Some(25.0),
            load_1: Some(0.2),
            load_5: Some(0.3),
            load_15: Some(0.4),
            memory_used_bytes: Some(1_000),
            memory_total_bytes: Some(2_000),
            memory_available_bytes: Some(1_000),
            swap_used_bytes: Some(0),
            swap_total_bytes: Some(0),
            disks: vec![DiskUsage {
                label: "root".into(),
                mount_point: "/".into(),
                used_bytes: 2_000,
                total_bytes: 4_000,
            }],
            network: NetworkMetricsStatus {
                rx_bytes_per_sec: Some(10.0),
                tx_bytes_per_sec: Some(20.0),
                tcp_established: Some(1),
                tcp_time_wait: Some(0),
            },
            process: ProcessMetricsStatus {
                open_fds: Some(10),
                max_fds: Some(100),
                fd_usage_percent: Some(10.0),
                threads: Some(4),
                rss_bytes: Some(rss_bytes),
                cpu_percent: Some(1.0),
                uptime_secs: Some(60),
            },
        }
    }
}

fn collect_rows<T, F>(rows: rusqlite::MappedRows<'_, F>, label: &str) -> Result<Vec<T>, AppError>
where
    F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
{
    let mut values = Vec::new();
    for row in rows {
        values.push(row.map_err(|err| AppError::Internal(format!("read {label} failed: {err}")))?);
    }
    Ok(values)
}
