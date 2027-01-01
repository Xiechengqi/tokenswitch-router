pub mod collector;
pub(crate) mod gateway_requests;
pub(crate) mod llm_held;
mod llm_targets;
pub(crate) use llm_targets::label as alert_label;
pub mod llm_unserved;
pub mod market_accounts;
pub mod market_routes;
pub mod market_suspects;
pub mod models;
pub(crate) mod pool;
pub mod store;
mod writer;

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::Mutex;
use tracing::{debug, warn};

use crate::alerting::{
    AlertingService,
    models::{AlertCondition, AlertConditions, AlertIncident},
};
use crate::clock_health::{ClockHealthService, ClockHealthStatus};
use crate::config::{Config, MetricsConfig};
use crate::error::AppError;
use crate::fd::{ListenerFdErrors, ListenerOperation};
use crate::http_listener::HttpConnectionMetrics;
use crate::models::{GatewayRequestObservation, ShareRequestLogEntry};
use crate::proxy::ProxyRegistry;
use crate::store::AppStore;

use self::collector::{HostSampler, host_info};
use self::models::{
    HostMetricsInfo, HostMetricsStatus, LlmMetricsSnapshot, LlmRequestMetric, MetricEvent,
    MetricsHealth, MetricsSnapshot, RouterMetricsStatus,
};
use self::store::MetricsStore;

const CPU_WINDOW_SECS: i64 = 300;

// A lock timeout leaves the Client state unknown. Preserve actual query
// errors for the existing alert and bound the same read on the dashboard.
async fn read_clients(store: &AppStore) -> Result<Option<models::ClientMetricsSnapshot>, AppError> {
    tokio::time::timeout(
        Duration::from_secs(3),
        store.client_metrics_snapshot(chrono::Utc::now()),
    )
    .await
    .ok()
    .transpose()
}

pub(crate) fn metrics_health(incidents: &[AlertIncident], unavailable: bool) -> MetricsHealth {
    // The list is limited only after firing incidents and their highest severity come first.
    match incidents
        .iter()
        .find(|i| i.status == "firing")
        .map(|i| i.severity.as_str())
    {
        Some("critical") => MetricsHealth::Critical,
        Some("warning") => MetricsHealth::Warning,
        _ if unavailable => MetricsHealth::Unavailable,
        _ => MetricsHealth::Healthy,
    }
}

/// A bounded, one-second resolution window of actual retry forwards after
/// failures. It does not establish fallback success and is never persisted.
#[derive(Debug)]
struct RouteFailoverWindow {
    origin: Instant,
    buckets: [(u64, u64); 600],
    last_total: u64,
    last_second: u64,
}
impl Default for RouteFailoverWindow {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
            buckets: [(0, 0); 600],
            last_total: 0,
            last_second: 0,
        }
    }
}
impl RouteFailoverWindow {
    fn prepare(&mut self, second: u64, total: u64) {
        if total < self.last_total
            || second < self.last_second
            || second.saturating_sub(self.last_second) >= 600
        {
            self.buckets.fill((0, 0));
        }
        self.last_total = total;
        self.last_second = second;
    }
    fn record_at(&mut self, second: u64, total: u64) {
        self.prepare(second, total);
        let bucket = &mut self.buckets[(second % 600) as usize];
        if bucket.0 != second {
            *bucket = (second, 0);
        }
        bucket.1 = bucket.1.saturating_add(1);
    }
    fn count_at(&mut self, second: u64, total: u64) -> u64 {
        self.prepare(second, total);
        self.buckets
            .iter()
            .filter(|(stamp, _)| *stamp <= second && second - *stamp < 600)
            .fold(0u64, |sum, (_, count)| sum.saturating_add(*count))
    }
}

#[derive(Debug, Default)]
struct AlertRouterBaselineState {
    committed: Option<RouterMetricsStatus>,
    origin: Option<RouterMetricsStatus>,
}

impl AlertRouterBaselineState {
    fn previous_for(&mut self, current: &RouterMetricsStatus) -> Option<RouterMetricsStatus> {
        if let Some(committed) = &self.committed {
            return Some(committed.clone());
        }
        if let Some(origin) = &self.origin {
            return Some(origin.clone());
        }
        let mut origin = current.clone();
        // These counters start at zero in this process, including errors before the first sample.
        origin.listener_fd_errors = ListenerFdErrors::default();
        self.origin = Some(origin);
        None
    }

    fn commit(&mut self, current: RouterMetricsStatus) {
        self.committed = Some(current);
        self.origin = None;
    }
}

#[derive(Debug)]
pub struct MetricsRegistry {
    pub(crate) run_health: Arc<crate::run_health::RunHealth>,
    pub(crate) database: Arc<crate::database_watch::DatabaseWatch>,
    pub(crate) entry_health: Option<Arc<crate::entry_health::EntryHealth>>,
    pub(crate) peers: crate::entry_health::peers::PeerHealth,
    enabled: bool,
    sample_interval_secs: u64,
    store: MetricsStore,
    sampler: Arc<std::sync::Mutex<HostSampler>>,
    sample_cycle: Mutex<()>,
    last_host: Mutex<Option<HostMetricsStatus>>,
    alert_router_baseline: Mutex<AlertRouterBaselineState>,
    writer: writer::Writer,
    // Serializes only background history writes and the administrator's clear.
    gateway_writer: Arc<Mutex<gateway_requests::NameCache>>,
    routes: market_routes::RouteLog,
    accounts: market_accounts::SignalLog,
    /// Buyers who get no further accounts, by the latest evidence.
    closed_buyers: std::sync::RwLock<std::collections::HashSet<String>>,
    llm_inflight: AtomicU64,
    proxy_inflight: AtomicU64,
    proxy_requests_total: AtomicU64,
    proxy_upstream_errors_total: AtomicU64,
    proxy_5xx_total: AtomicU64,
    share_request_watchdog_forced_release_total: AtomicU64,
    share_request_manual_release_total: AtomicU64,
    proxy_request_body_timeout_total: AtomicU64,
    proxy_response_header_timeout_total: AtomicU64,
    proxy_repeated_wait_stopped_total: AtomicU64,
    proxy_downstream_stall_timeout_total: AtomicU64,
    proxy_request_hard_timeout_total: AtomicU64,
    proxy_stream_semantic_terminal_total: AtomicU64,
    proxy_stream_first_event_timeout_total: AtomicU64,
    proxy_stream_idle_timeout_total: AtomicU64,
    proxy_stream_parser_overflow_total: AtomicU64,
    proxy_stream_upstream_errors_total: AtomicU64,
    web_probe_recoveries: AtomicU64,
    web_probe_retirements: AtomicU64,
    web_probe_busy: AtomicU64,
    health_probe_failures_total: AtomicU64,
    health_probe_cached_failures_total: AtomicU64,
    db_errors_total: AtomicU64,
    ssh_active_sessions: AtomicU64,
    ssh_forward_listeners: AtomicU64,
    ssh_forward_listener_created_total: AtomicU64,
    ssh_forward_listener_shutdown_total: AtomicU64,
    ssh_forward_bind_errors_total: AtomicU64,
    ssh_forward_accept_errors_total: AtomicU64,
    listener_fd_errors: std::sync::Mutex<ListenerFdErrors>,
    pub http_connections: Arc<HttpConnectionMetrics>,
    ssh_pending_channel_opens: AtomicU64,
    ssh_channel_open_started_total: AtomicU64,
    ssh_channel_open_succeeded_total: AtomicU64,
    ssh_channel_open_explicit_failures_total: AtomicU64,
    ssh_channel_open_timeout_total: AtomicU64,
    ssh_channel_open_session_errors_total: AtomicU64,
    ssh_channel_open_cancelled_total: AtomicU64,
    ssh_active_bridges: AtomicU64,
    ssh_bridge_created_total: AtomicU64,
    ssh_bridge_completed_total: AtomicU64,
    ssh_bridge_cancelled_total: AtomicU64,
    ssh_bridge_write_stall_total: AtomicU64,
    ssh_bridge_half_close_idle_total: AtomicU64,
    ssh_bridge_io_errors_total: AtomicU64,
    ssh_forward_capacity_rejected_total: AtomicU64,
    /// Actual upstream retry forwards after a retryable model-route failure.
    model_route_failover_total: AtomicU64,
    model_route_failover_window: std::sync::Mutex<RouteFailoverWindow>,
}

impl MetricsRegistry {
    #[cfg(test)]
    pub fn new(config: MetricsConfig) -> Arc<Self> {
        Self::with_entries(config, None)
    }

    pub(crate) fn with_entries(
        config: MetricsConfig,
        entry_health: Option<Arc<crate::entry_health::EntryHealth>>,
    ) -> Arc<Self> {
        let sample_interval_secs = config.sample_interval_secs.max(1);
        Arc::new(Self {
            run_health: Default::default(),
            database: Default::default(),
            entry_health,
            peers: Default::default(),
            enabled: config.enabled,
            sample_interval_secs,
            store: MetricsStore::new(config.db_path, config.retention_days),
            sampler: Default::default(),
            sample_cycle: Mutex::new(()),
            last_host: Mutex::new(None),
            alert_router_baseline: Mutex::new(AlertRouterBaselineState::default()),
            writer: Default::default(),
            gateway_writer: Default::default(),
            routes: Default::default(),
            accounts: Default::default(),
            closed_buyers: Default::default(),
            llm_inflight: AtomicU64::new(0),
            proxy_inflight: AtomicU64::new(0),
            proxy_requests_total: AtomicU64::new(0),
            proxy_upstream_errors_total: AtomicU64::new(0),
            proxy_5xx_total: AtomicU64::new(0),
            share_request_watchdog_forced_release_total: AtomicU64::new(0),
            share_request_manual_release_total: AtomicU64::new(0),
            proxy_request_body_timeout_total: AtomicU64::new(0),
            proxy_response_header_timeout_total: AtomicU64::new(0),
            proxy_repeated_wait_stopped_total: AtomicU64::new(0),
            proxy_downstream_stall_timeout_total: AtomicU64::new(0),
            proxy_request_hard_timeout_total: AtomicU64::new(0),
            proxy_stream_semantic_terminal_total: AtomicU64::new(0),
            proxy_stream_first_event_timeout_total: AtomicU64::new(0),
            proxy_stream_idle_timeout_total: AtomicU64::new(0),
            proxy_stream_parser_overflow_total: AtomicU64::new(0),
            proxy_stream_upstream_errors_total: AtomicU64::new(0),
            web_probe_recoveries: AtomicU64::new(0),
            web_probe_retirements: AtomicU64::new(0),
            web_probe_busy: AtomicU64::new(0),
            health_probe_failures_total: AtomicU64::new(0),
            health_probe_cached_failures_total: AtomicU64::new(0),
            db_errors_total: AtomicU64::new(0),
            ssh_active_sessions: AtomicU64::new(0),
            ssh_forward_listeners: AtomicU64::new(0),
            ssh_forward_listener_created_total: AtomicU64::new(0),
            ssh_forward_listener_shutdown_total: AtomicU64::new(0),
            ssh_forward_bind_errors_total: AtomicU64::new(0),
            ssh_forward_accept_errors_total: AtomicU64::new(0),
            listener_fd_errors: Default::default(),
            http_connections: Default::default(),
            ssh_pending_channel_opens: AtomicU64::new(0),
            ssh_channel_open_started_total: AtomicU64::new(0),
            ssh_channel_open_succeeded_total: AtomicU64::new(0),
            ssh_channel_open_explicit_failures_total: AtomicU64::new(0),
            ssh_channel_open_timeout_total: AtomicU64::new(0),
            ssh_channel_open_session_errors_total: AtomicU64::new(0),
            ssh_channel_open_cancelled_total: AtomicU64::new(0),
            ssh_active_bridges: AtomicU64::new(0),
            ssh_bridge_created_total: AtomicU64::new(0),
            ssh_bridge_completed_total: AtomicU64::new(0),
            ssh_bridge_cancelled_total: AtomicU64::new(0),
            ssh_bridge_write_stall_total: AtomicU64::new(0),
            ssh_bridge_half_close_idle_total: AtomicU64::new(0),
            ssh_bridge_io_errors_total: AtomicU64::new(0),
            ssh_forward_capacity_rejected_total: AtomicU64::new(0),
            model_route_failover_total: AtomicU64::new(0),
            model_route_failover_window: std::sync::Mutex::new(RouteFailoverWindow::default()),
        })
    }

    pub fn store(&self) -> &MetricsStore {
        &self.store
    }

    pub async fn init(&self) -> Result<(), AppError> {
        if self.enabled {
            self.store.init().await?;
        }
        Ok(())
    }

    pub async fn host_info(&self, config: &Config) -> Result<HostMetricsInfo, AppError> {
        let config = config.clone();
        let path = self.store.path().clone();
        tokio::task::spawn_blocking(move || host_info(&config, &path))
            .await
            .map_err(|e| AppError::Internal(format!("read host info: {e}")))
    }

    async fn sample_host(&self, config: &Config) -> Result<HostMetricsStatus, AppError> {
        let config = config.clone();
        let path = self.store.path().clone();
        let sampler = self.sampler.clone();
        let host =
            tokio::task::spawn_blocking(move || sampler.lock().unwrap().sample(&config, &path))
                .await
                .map_err(|e| AppError::Internal(format!("sample host: {e}")))?;
        *self.last_host.lock().await = Some(host.clone());
        Ok(host)
    }

    pub async fn current_host_status(&self) -> Result<HostMetricsStatus, AppError> {
        self.last_host
            .lock()
            .await
            .clone()
            .ok_or_else(|| AppError::Internal("no host sample available".into()))
    }

    pub async fn clear(
        self: &Arc<Self>,
        traffic: Arc<crate::model_route_traffic::ModelRouteTraffic>,
    ) -> Result<models::ClearMetricsResponse, AppError> {
        // Finish the handoff even if the administrator disconnects during DELETE.
        let metrics = self.clone();
        tokio::spawn(async move {
            let _cycle = metrics.sample_cycle.lock().await;
            let _writer = metrics.gateway_writer.lock().await;
            let cleared = metrics.store.clear().await?;
            traffic.clear_history();
            *metrics.last_host.lock().await = None;
            metrics.wake_writer();
            Ok(cleared)
        })
        .await
        .map_err(|e| AppError::Internal(format!("metrics clear task failed: {e}")))?
    }

    pub async fn sample_and_store(
        &self,
        config: &Config,
        proxy: &ProxyRegistry,
        app_store: &AppStore,
        alerting: &AlertingService,
    ) -> Result<(), AppError> {
        let _cycle = self.sample_cycle.lock().await;
        let host = self.sample_host(config).await?;
        let router = self.router_status(proxy).await;
        if !self.enabled {
            return Ok(());
        }
        let (previous_router, has_previous_process_sample) = {
            let mut baseline = self.alert_router_baseline.lock().await;
            (baseline.previous_for(&router), baseline.committed.is_some())
        };
        let (mut clients, client_metrics_error) = match read_clients(app_store).await {
            Ok(clients) => (clients, None),
            Err(error) => (None, Some(error.to_string())),
        };
        let client_timeout = clients.is_none() && client_metrics_error.is_none();
        // Only the totals go into the metrics database.
        let client_items = clients.as_mut().map(|c| std::mem::take(&mut c.items));
        // Stalled or incomplete projection must not clear an open service incident.
        let projection = self.writer.status();
        let mut llm = if projection.is_current(host.timestamp) && !projection.backfilling {
            self.store
                .llm_snapshot(300)
                .await
                .inspect_err(|error| {
                    self.record_db_error();
                    warn!(%error,"LLM service window unavailable");
                })
                .ok()
        } else {
            None
        };
        if let Some(snapshot) = &mut llm {
            snapshot.targets = self
                .store
                .llm_targets(snapshot.window_end)
                .await
                .inspect_err(|error| warn!(%error, "LLM target window unavailable"))
                .ok();
            snapshot.held = self
                .store
                .llm_held(snapshot.window_end)
                .await
                .inspect_err(|error| warn!(%error, "LLM held replies unavailable"))
                .ok();
        }
        let supply = self
            .store
            .supply_window(host.timestamp)
            .await
            .inspect_err(|error| warn!(%error, "Token Market supply window unavailable"))
            .ok();
        let backup = app_store.backups.alert(host.timestamp).await;
        let empty = LlmMetricsSnapshot::default();
        let mut peer_generation = None;
        let (persistence, reconciliation) = run_sample_sinks(
            || {
                self.store.insert_sample(
                    host.clone(),
                    router.clone(),
                    clients,
                    self.sample_interval_secs,
                )
            },
            |cpu_average| {
                let mut conditions = build_alert_conditions(
                    &host,
                    cpu_average,
                    &router,
                    previous_router.as_ref(),
                    llm.as_ref().unwrap_or(&empty),
                    supply.as_deref(),
                    client_metrics_error.as_deref(),
                    &self.run_health.status(),
                    app_store.platform_email.snapshot(),
                    backup,
                );
                if client_timeout {
                    // The database watch owns lock waits. This sample says
                    // nothing about an earlier Client query failure.
                    conditions
                        .unavailable
                        .insert("client_metrics_unavailable:router:router".into());
                }
                if let Some(entries) = &self.entry_health {
                    entries.add_conditions(&mut conditions);
                } else {
                    conditions
                        .unavailable_kinds
                        .insert(crate::entry_health::KIND.into());
                }
                app_store.client_clock.add_conditions(
                    &mut conditions,
                    client_items.as_deref(),
                    host.timestamp,
                );
                peer_generation = self
                    .peers
                    .add_conditions(&mut conditions, tokio::time::Instant::now());
                alerting.reconcile_metrics(
                    conditions,
                    host.timestamp,
                    crate::alerting::models::MetricsSample {
                        snapshot: llm,
                        interval: config.metrics.sample_interval_secs,
                        fd_usage_percent: host.process.fd_usage_percent,
                        has_previous_process_sample,
                        system_file_slots_available: crate::fd::system_file_slots_available(),
                    },
                )
            },
        )
        .await;
        if reconciliation.is_ok() {
            if let Some(generation) = peer_generation {
                self.peers.committed(generation);
            }
            self.alert_router_baseline.lock().await.commit(router);
        }
        combine_sample_results(persistence, reconciliation)
    }

    pub async fn record_clock_sample(&self, sample: ClockHealthStatus) -> Result<(), AppError> {
        if !self.enabled {
            return Ok(());
        }
        self.store
            .insert_clock_sample(sample)
            .await
            .inspect_err(|_| self.record_db_error())
    }

    pub async fn snapshot(
        &self,
        include_llm: bool,
        proxy: &ProxyRegistry,
        app_store: &AppStore,
        alerting: &AlertingService,
        clock_health: &ClockHealthService,
    ) -> Result<MetricsSnapshot, AppError> {
        let mut unavailable = Vec::new();
        let host = self.last_host.lock().await.clone();
        let now = chrono::Utc::now().timestamp();
        let stale = |t: i64| {
            now.saturating_sub(t) > (self.sample_interval_secs.saturating_mul(3).max(15) as i64)
        };
        if host.as_ref().is_none_or(|h| stale(h.timestamp)) {
            unavailable.push("host");
        }
        let router = self.router_status(proxy).await;
        let llm = if self.enabled && include_llm {
            match self.store.llm_snapshot_at(300, None).await {
                Ok(mut snapshot) => {
                    snapshot.inflight = self.llm_inflight();
                    Some(snapshot)
                }
                Err(err) => {
                    warn!(%err,"LLM snapshot unavailable");
                    unavailable.push("llm");
                    None
                }
            }
        } else {
            None
        };
        let mut clients = read_clients(app_store).await.ok().flatten();
        if let Some(snapshot) = &mut clients {
            let now_ms = chrono::Utc::now().timestamp_millis();
            for client in &mut snapshot.items {
                app_store.client_clock.describe(client, now_ms);
            }
        } else {
            unavailable.push("clients");
        }
        let active = alerting
            .active_incidents()
            .await
            .map_err(|_| unavailable.push("incidents"))
            .unwrap_or_default();
        let incidents = active.incidents;
        // Keep the original start visible through restarts and until the
        // third quick acquisition confirms recovery.
        let database = incidents
            .iter()
            .find(|i| i.kind == crate::database_watch::KIND)
            .and_then(|i| i.details["since"].as_i64())
            .map(|since| crate::database_watch::Status::Stuck { since })
            .or_else(|| self.database.snapshot());
        let alerts = incidents
            .iter()
            .map(|incident| MetricEvent {
                id: None,
                timestamp: incident.last_transition_at,
                severity: incident.severity.clone(),
                kind: incident.kind.clone(),
                message: incident.message.clone(),
                copy: Some(incident.copy.clone()),
                details: serde_json::json!({
                    "incidentId": incident.id,
                    "status": incident.status,
                    "entityKind": incident.entity_kind,
                    "entityId": incident.entity_id,
                }),
            })
            .collect::<Vec<_>>();
        let projection = self.writer.status();
        let (last_persisted_at, last_client_sample_at) = if self.enabled {
            let times = self
                .store
                .latest_sample_timestamps()
                .await
                .unwrap_or_default();
            if times.0.is_none_or(stale) {
                unavailable.push("history");
            }
            if times.1.is_none_or(stale) {
                unavailable.push("clientHistory");
            }
            if !projection.is_current(now) {
                unavailable.push("projection");
            }
            times
        } else {
            (None, None)
        };
        let status = metrics_health(&incidents, !self.enabled || !unavailable.is_empty());
        Ok(MetricsSnapshot {
            database,
            database_lock: app_store.conn.snapshot(),
            entries: self.entry_health.as_ref().map(|health| health.snapshot()),
            peers: self.peers.snapshot(),
            stopped_tasks: self
                .run_health
                .status()
                .tasks
                .into_iter()
                .map(Into::into)
                .collect(),
            projection,
            unavailable,
            last_client_sample_at,
            status,
            sampled_at: now,
            enabled: self.enabled,
            sample_interval_secs: self.sample_interval_secs,
            last_persisted_at,
            clock: clock_health.snapshot().await,
            host,
            router,
            clients,
            llm,
            alerts,
            incidents,
            firing_count: active.firing_count,
            handled_count: active.handled_count,
            first_handled_id: active.first_handled_id,
        })
    }

    pub async fn router_status(&self, proxy: &ProxyRegistry) -> RouterMetricsStatus {
        let counts = proxy.counts().await;
        let share_requests = proxy.share_request_registry_snapshot().await;
        let listener_fd_errors = *self
            .listener_fd_errors
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (failover_total, failover_count) = {
            let mut window = self
                .model_route_failover_window
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let total = self.model_route_failover_total.load(Ordering::Relaxed);
            let second = window.origin.elapsed().as_secs();
            (total, window.count_at(second, total))
        };
        RouterMetricsStatus {
            client_web: Some(proxy.web_metrics()),
            web_probe_recoveries_total: self.web_probe_recoveries.load(Ordering::Relaxed),
            web_probe_retirements_total: self.web_probe_retirements.load(Ordering::Relaxed),
            web_probe_busy_total: self.web_probe_busy.load(Ordering::Relaxed),
            proxy_request_body: Some(proxy.request_body_metrics()),
            model_route_failover_total: Some(failover_total),
            model_route_failover_window_count: Some(failover_count),
            active_routes: counts.active_routes as u64,
            pending_routes: counts.pending_routes as u64,
            health_probe_failure_cache: counts.health_probe_failure_cache as u64,
            ssh_active_sessions: self.ssh_active_sessions.load(Ordering::Relaxed),
            ssh_forward_listeners: self.ssh_forward_listeners.load(Ordering::Relaxed),
            ssh_forward_listener_created_total: self
                .ssh_forward_listener_created_total
                .load(Ordering::Relaxed),
            ssh_forward_listener_shutdown_total: self
                .ssh_forward_listener_shutdown_total
                .load(Ordering::Relaxed),
            ssh_forward_bind_errors_total: self
                .ssh_forward_bind_errors_total
                .load(Ordering::Relaxed),
            ssh_forward_accept_errors_total: self
                .ssh_forward_accept_errors_total
                .load(Ordering::Relaxed),
            ssh_forward_emfile_errors_total: listener_fd_errors.forward_bind.total()
                + listener_fd_errors.forward_accept.total(),
            listener_fd_errors,
            http_connections: self.http_connections.snapshot(),
            ssh_pending_channel_opens: self.ssh_pending_channel_opens.load(Ordering::Relaxed),
            ssh_channel_open_started_total: self
                .ssh_channel_open_started_total
                .load(Ordering::Relaxed),
            ssh_channel_open_succeeded_total: self
                .ssh_channel_open_succeeded_total
                .load(Ordering::Relaxed),
            ssh_channel_open_explicit_failures_total: self
                .ssh_channel_open_explicit_failures_total
                .load(Ordering::Relaxed),
            ssh_channel_open_timeout_total: self
                .ssh_channel_open_timeout_total
                .load(Ordering::Relaxed),
            ssh_channel_open_session_errors_total: self
                .ssh_channel_open_session_errors_total
                .load(Ordering::Relaxed),
            ssh_channel_open_cancelled_total: self
                .ssh_channel_open_cancelled_total
                .load(Ordering::Relaxed),
            ssh_active_bridges: self.ssh_active_bridges.load(Ordering::Relaxed),
            ssh_bridge_created_total: self.ssh_bridge_created_total.load(Ordering::Relaxed),
            ssh_bridge_completed_total: self.ssh_bridge_completed_total.load(Ordering::Relaxed),
            ssh_bridge_cancelled_total: self.ssh_bridge_cancelled_total.load(Ordering::Relaxed),
            ssh_bridge_write_stall_total: self.ssh_bridge_write_stall_total.load(Ordering::Relaxed),
            ssh_bridge_half_close_idle_total: self
                .ssh_bridge_half_close_idle_total
                .load(Ordering::Relaxed),
            ssh_bridge_io_errors_total: self.ssh_bridge_io_errors_total.load(Ordering::Relaxed),
            ssh_forward_capacity_rejected_total: self
                .ssh_forward_capacity_rejected_total
                .load(Ordering::Relaxed),
            proxy_inflight: self.proxy_inflight.load(Ordering::Relaxed),
            proxy_requests_total: self.proxy_requests_total.load(Ordering::Relaxed),
            proxy_upstream_errors_total: self.proxy_upstream_errors_total.load(Ordering::Relaxed),
            proxy_5xx_total: self.proxy_5xx_total.load(Ordering::Relaxed),
            share_active_requests: share_requests.active_requests as u64,
            share_oldest_inflight_age_secs: share_requests.oldest_inflight_age_secs,
            share_oldest_progress_age_secs: share_requests.oldest_progress_age_secs,
            share_request_watchdog_forced_release_total: self
                .share_request_watchdog_forced_release_total
                .load(Ordering::Relaxed),
            share_request_manual_release_total: self
                .share_request_manual_release_total
                .load(Ordering::Relaxed),
            proxy_request_body_timeout_total: self
                .proxy_request_body_timeout_total
                .load(Ordering::Relaxed),
            proxy_response_header_timeout_total: self
                .proxy_response_header_timeout_total
                .load(Ordering::Relaxed),
            proxy_downstream_stall_timeout_total: self
                .proxy_downstream_stall_timeout_total
                .load(Ordering::Relaxed),
            proxy_request_hard_timeout_total: self
                .proxy_request_hard_timeout_total
                .load(Ordering::Relaxed),
            proxy_stream_semantic_terminal_total: self
                .proxy_stream_semantic_terminal_total
                .load(Ordering::Relaxed),
            proxy_stream_first_event_timeout_total: self
                .proxy_stream_first_event_timeout_total
                .load(Ordering::Relaxed),
            proxy_stream_idle_timeout_total: self
                .proxy_stream_idle_timeout_total
                .load(Ordering::Relaxed),
            proxy_stream_parser_overflow_total: self
                .proxy_stream_parser_overflow_total
                .load(Ordering::Relaxed),
            proxy_stream_upstream_errors_total: self
                .proxy_stream_upstream_errors_total
                .load(Ordering::Relaxed),
            health_probe_failures_total: self.health_probe_failures_total.load(Ordering::Relaxed),
            health_probe_cached_failures_total: self
                .health_probe_cached_failures_total
                .load(Ordering::Relaxed),
            db_errors_total: self.db_errors_total.load(Ordering::Relaxed),
        }
    }

    pub fn proxy_request_started(self: &Arc<Self>) -> MetricsPermit {
        self.proxy_requests_total.fetch_add(1, Ordering::Relaxed);
        self.proxy_inflight.fetch_add(1, Ordering::Relaxed);
        MetricsPermit {
            metrics: self.clone(),
            closed: false,
        }
    }

    pub fn record_proxy_status(&self, status: axum::http::StatusCode) {
        if status.is_server_error() {
            self.proxy_5xx_total.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn record_web_probe_result(&self, reason: &str) {
        match reason {
            "probe_busy" => &self.web_probe_busy,
            "public_probe_failed_backend_reachable" | crate::client_web_probe::ENTRY_FAILURE => {
                &self.web_probe_recoveries
            }
            "probe_failure_confirmed" => {
                self.health_probe_failures_total
                    .fetch_add(1, Ordering::Relaxed);
                &self.web_probe_retirements
            }
            _ => return,
        }
        .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_proxy_upstream_error(&self, is_health_check: bool) {
        self.proxy_upstream_errors_total
            .fetch_add(1, Ordering::Relaxed);
        if is_health_check {
            self.health_probe_failures_total
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn record_proxy_stream_semantic_terminal(&self) {
        self.proxy_stream_semantic_terminal_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_proxy_request_body_timeout(&self) {
        self.proxy_request_body_timeout_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_proxy_response_header_timeout(&self) {
        self.proxy_response_header_timeout_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_repeated_wait_stop(&self) -> u64 {
        self.proxy_repeated_wait_stopped_total
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }

    #[cfg(test)]
    pub(crate) fn repeated_wait_stops_for_tests(&self) -> u64 {
        self.proxy_repeated_wait_stopped_total
            .load(Ordering::Relaxed)
    }

    pub fn record_proxy_downstream_stall_timeout(&self) {
        self.proxy_downstream_stall_timeout_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_proxy_request_hard_timeout(&self) {
        self.proxy_request_hard_timeout_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_share_request_watchdog_release(&self, reason: &str) {
        self.share_request_watchdog_forced_release_total
            .fetch_add(1, Ordering::Relaxed);
        match reason {
            "response_header_timeout" => self.record_proxy_response_header_timeout(),
            "first_event_timeout" => self.record_proxy_stream_first_event_timeout(),
            "business_idle_timeout" => self.record_proxy_stream_idle_timeout(),
            "hard_lifetime_timeout" => self.record_proxy_request_hard_timeout(),
            _ => {}
        }
    }

    pub fn record_share_request_manual_release(&self, count: usize) {
        self.share_request_manual_release_total
            .fetch_add(count as u64, Ordering::Relaxed);
    }

    pub fn record_proxy_stream_first_event_timeout(&self) {
        self.proxy_stream_first_event_timeout_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_proxy_stream_idle_timeout(&self) {
        self.proxy_stream_idle_timeout_total
            .fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn queued_proxy_metrics(&self) -> usize {
        self.writer.status().proxy_queue
    }

    #[cfg(test)]
    pub(crate) fn model_route_failover_total_for_tests(&self) -> u64 {
        self.model_route_failover_total.load(Ordering::Relaxed)
    }

    pub fn record_model_route_failover(&self) {
        let mut window = self
            .model_route_failover_window
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let total = self
            .model_route_failover_total
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let second = window.origin.elapsed().as_secs();
        window.record_at(second, total);
    }

    pub fn record_proxy_stream_parser_overflow(&self) {
        self.proxy_stream_parser_overflow_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_proxy_stream_upstream_error(&self) {
        self.proxy_stream_upstream_errors_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_health_probe_cached_failure(&self) {
        self.health_probe_cached_failures_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_db_error(&self) {
        self.db_errors_total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn ssh_session_started(self: &Arc<Self>) -> MetricsSessionGuard {
        self.ssh_active_sessions.fetch_add(1, Ordering::Relaxed);
        MetricsSessionGuard {
            metrics: self.clone(),
            closed: false,
        }
    }

    pub fn forward_listener_started(self: &Arc<Self>) -> MetricsForwardListenerGuard {
        self.ssh_forward_listeners.fetch_add(1, Ordering::Relaxed);
        self.ssh_forward_listener_created_total
            .fetch_add(1, Ordering::Relaxed);
        MetricsForwardListenerGuard {
            metrics: self.clone(),
        }
    }

    pub fn listener_error(&self, operation: ListenerOperation, error: &std::io::Error) -> bool {
        match operation {
            ListenerOperation::ForwardBind => {
                self.ssh_forward_bind_errors_total
                    .fetch_add(1, Ordering::Relaxed);
            }
            ListenerOperation::ForwardAccept => {
                self.ssh_forward_accept_errors_total
                    .fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
        self.listener_fd_errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(operation, error)
    }

    pub fn forward_channel_open_started(self: &Arc<Self>) -> MetricsChannelOpenGuard {
        self.ssh_pending_channel_opens
            .fetch_add(1, Ordering::Relaxed);
        self.ssh_channel_open_started_total
            .fetch_add(1, Ordering::Relaxed);
        MetricsChannelOpenGuard {
            metrics: self.clone(),
            closed: false,
        }
    }

    pub fn forward_bridge_started(self: &Arc<Self>) -> MetricsBridgeGuard {
        self.ssh_active_bridges.fetch_add(1, Ordering::Relaxed);
        self.ssh_bridge_created_total
            .fetch_add(1, Ordering::Relaxed);
        MetricsBridgeGuard {
            metrics: self.clone(),
            closed: false,
        }
    }

    pub fn forward_capacity_rejected(&self) {
        self.ssh_forward_capacity_rejected_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn record_llm_request(&self, metric: LlmRequestMetric) {
        if self.enabled {
            self.writer.push(metric);
        }
    }

    pub fn record_route(&self, decision: market_routes::RouteDecision) {
        if self.enabled {
            self.routes.push(decision);
        }
    }
    pub fn record_account(&self, signal: market_accounts::Signal) {
        if self.enabled {
            self.accounts.push(signal);
        }
    }
    /// Write what has queued up. A failed batch is lost, never retried: it only
    /// explains past choices.
    pub async fn flush_routes(&self) {
        let signals = self.accounts.take();
        if !signals.is_empty()
            && let Err(err) = self.store.note_accounts(signals).await
        {
            self.record_db_error();
            warn!("market account events not saved: {err}");
        }
        let items = self.routes.take();
        if !items.is_empty()
            && let Err(err) = self.store.insert_routes(items).await
        {
            self.record_db_error();
            warn!("market route decisions not saved: {err}");
        }
    }

    /// Weigh the latest events again. Fresh evidence applies from the next
    /// request on, and a dismissed event stops counting just as soon.
    pub async fn review_buyers(&self, now_ms: i64) -> Result<(), AppError> {
        if !self.enabled {
            return Ok(());
        }
        let events = self
            .store
            .account_events(now_ms - market_suspects::WINDOW_MS)
            .await?;
        let found = self.store.account_evidence(events, now_ms).await?;
        *self
            .closed_buyers
            .write()
            .unwrap_or_else(|e| e.into_inner()) = found
            .suspects
            .into_iter()
            .filter(|s| s.level == market_suspects::Level::High)
            .map(|s| s.id)
            .collect();
        Ok(())
    }
    pub fn closed_buyer(&self, id: &str) -> bool {
        self.closed_buyers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(id)
    }

    pub async fn prune_routes(&self, now_ms: i64) -> Result<(), AppError> {
        if self.enabled {
            self.store.prune_routes(now_ms).await?;
            self.store.prune_accounts(now_ms).await?;
            self.store.prune_account_use(now_ms).await?;
        }
        Ok(())
    }

    pub fn wake_writer(&self) {
        self.writer.wake.notify_one();
    }

    pub fn llm_started(&self) {
        self.llm_inflight.fetch_add(1, Ordering::Relaxed);
    }
    pub fn llm_finished(&self) {
        decrement(&self.llm_inflight);
    }
    pub fn llm_inflight(&self) -> u64 {
        self.llm_inflight.load(Ordering::Relaxed)
    }
}

pub(crate) fn gateway_metric(
    gateway_id: &str,
    log: &GatewayRequestObservation,
    observed_at: &str,
) -> LlmRequestMetric {
    let stream_status = log.status.trim().to_ascii_lowercase();
    let status = normalize_llm_status(&stream_status, log.status_code);
    let input = if log.request_agent.eq_ignore_ascii_case("codex") {
        log.input_tokens.saturating_sub(log.cache_read_tokens)
    } else {
        log.input_tokens
    };
    // Gateway counters are optional and default to zero on the wire.
    // Without any positive field a missing usage cannot be distinguished from zero.
    let observed = status != "pending"
        && (input > 0
            || log.output_tokens > 0
            || log.cache_read_tokens > 0
            || log.cache_creation_tokens > 0);
    LlmRequestMetric {
        evidence: models::ServiceEvidence {
            failure_kind: Some(stream_status.clone()),
            cache_usage_observed: observed,
            request_kind: Some("text".into()),
            ..Default::default()
        },
        timestamp: parse_rfc3339_timestamp(&log.created_at)
            .or_else(|| parse_rfc3339_timestamp(observed_at))
            .unwrap_or(0),
        request_id: Some(log.request_id.clone()),
        route_type: "gateway".into(),
        gateway_id: Some(gateway_id.to_string()),
        share_id: log.share_id.clone(),
        subdomain: log.share_subdomain.clone(),
        app_type: Some(log.request_agent.clone()).filter(|value| !value.is_empty()),
        provider: None,
        requested_model: Some(log.requested_model.clone()).filter(|value| !value.is_empty()),
        actual_model: Some(log.actual_model.clone()).filter(|value| !value.is_empty()),
        status: status.clone(),
        error_kind: error_kind_from_status(&stream_status, log.status_code),
        http_status: log.status_code,
        latency_ms: log.latency_ms,
        ttft_ms: None,
        stream_started: false,
        stream_completed: status == "success",
        usage_state: Some(
            if status == "pending" {
                "pending"
            } else if observed {
                "observed"
            } else {
                "missing"
            }
            .into(),
        ),
        stream_status: Some(stream_status).filter(|value| !value.is_empty()),
        usage_revision: 0,
        input_tokens: observed.then_some(input as u64),
        output_tokens: observed.then_some(log.output_tokens as u64),
        total_tokens: observed.then_some(
            input as u64
                + log.output_tokens as u64
                + log.cache_read_tokens as u64
                + log.cache_creation_tokens as u64,
        ),
        cache_read_tokens: observed.then_some(log.cache_read_tokens as u64),
        cache_write_tokens: observed.then_some(log.cache_creation_tokens as u64),
        reasoning_tokens: None,
        estimated_cost_usd: None,
    }
    .with_measured_latency()
}
pub(crate) fn share_metric(
    log: &ShareRequestLogEntry,
    subdomain: Option<String>,
) -> Option<LlmRequestMetric> {
    if log.is_health_check {
        return None;
    }
    let stream_status = log
        .stream_status
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let usage_state = log.usage_state.trim().to_ascii_lowercase();
    let interrupted = usage_state == "interrupted"
        || matches!(
            stream_status.as_str(),
            "client_cancelled"
                | "interrupted"
                | "timeout"
                | "transport_error"
                | "protocol_error"
                | "response.failed"
                | "provider_failed"
                | "upstream_error"
                | "transport_failure"
        );
    let stream_completed = log.is_streaming
        && matches!(
            stream_status.as_str(),
            "completed" | "success" | "response.completed"
        )
        && (200..300).contains(&log.status_code);
    let status = if log.status_code >= 400 || interrupted {
        "error"
    } else if usage_state == "pending" || (log.is_streaming && !stream_completed) {
        "pending"
    } else {
        "success"
    };
    let failure_kind = log
        .service_terminal
        .as_ref()
        .and_then(|t| t.failure_kind.as_deref());
    let estimated =
        (usage_state == "observed" && log.usage_estimated) || usage_state == "estimated";
    let observed = usage_state == "observed" && !estimated && log.request_kind == "text";
    let parts = log.input_tokens as u64
        + log.output_tokens as u64
        + if log.cache_usage_observed {
            log.cache_read_tokens as u64 + log.cache_creation_tokens as u64
        } else {
            0
        };
    // Older clients can report a measured total without any breakdown.
    let total_only = parts == 0 && log.quota_tokens.unwrap_or_default() > 0;
    let breakdown = observed && !total_only;
    let metric = LlmRequestMetric {
        evidence: models::ServiceEvidence {
            usage_estimated: estimated,
            cache_usage_observed: breakdown && log.cache_usage_observed,
            request_kind: Some(log.request_kind.clone()),
            outcome: log.service_terminal.as_ref().map(|t| t.outcome.clone()),
            failure_kind: failure_kind.map(str::to_owned),
            ended_at: log
                .service_terminal
                .as_ref()
                .map(|t| t.completed_at_ms / 1000)
                .filter(|end| *end >= log.created_at),
            ..Default::default()
        },
        timestamp: log.created_at,
        request_id: Some(log.request_id.clone()),
        route_type: "direct".into(),
        gateway_id: None,
        share_id: Some(log.share_id.clone()),
        subdomain: subdomain.filter(|name| !name.is_empty()),
        app_type: Some(log.app_type.clone()).filter(|value| !value.is_empty()),
        provider: Some(log.provider_name.clone()).filter(|value| !value.is_empty()),
        requested_model: Some(log.requested_model.clone()).filter(|value| !value.is_empty()),
        actual_model: Some(log.actual_model.clone()).filter(|value| !value.is_empty()),
        status: status.into(),
        error_kind: if interrupted {
            Some("interrupted".into())
        } else {
            models::devin_error_kind(log.status_code, failure_kind)
                .map(str::to_owned)
                .or_else(|| error_kind_from_status("", Some(log.status_code)))
        },
        http_status: Some(log.status_code),
        latency_ms: Some(log.latency_ms),
        ttft_ms: log.first_token_ms,
        stream_started: log.is_streaming,
        stream_completed,
        usage_state: Some(usage_state),
        stream_status: Some(stream_status).filter(|value| !value.is_empty()),
        usage_revision: log.usage_revision,
        input_tokens: breakdown.then_some(log.input_tokens as u64),
        output_tokens: breakdown.then_some(log.output_tokens as u64),
        total_tokens: observed.then_some(if total_only {
            log.quota_tokens.unwrap_or_default() as u64
        } else {
            parts
        }),
        cache_read_tokens: (breakdown && log.cache_usage_observed)
            .then_some(log.cache_read_tokens as u64),
        cache_write_tokens: (breakdown && log.cache_usage_observed)
            .then_some(log.cache_creation_tokens as u64),
        reasoning_tokens: None,
        estimated_cost_usd: None,
    };
    Some(metric.with_measured_latency())
}

#[derive(Debug)]
pub struct MetricsPermit {
    metrics: Arc<MetricsRegistry>,
    closed: bool,
}

impl Drop for MetricsPermit {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        decrement(&self.metrics.proxy_inflight);
    }
}

#[derive(Debug)]
pub struct MetricsSessionGuard {
    metrics: Arc<MetricsRegistry>,
    closed: bool,
}

#[derive(Debug)]
pub struct MetricsForwardListenerGuard {
    metrics: Arc<MetricsRegistry>,
}

impl Drop for MetricsForwardListenerGuard {
    fn drop(&mut self) {
        decrement(&self.metrics.ssh_forward_listeners);
        self.metrics
            .ssh_forward_listener_shutdown_total
            .fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardChannelOpenMetricOutcome {
    Succeeded,
    ExplicitFailure,
    TimedOut,
    SessionError,
    Cancelled,
}

#[derive(Debug)]
pub struct MetricsChannelOpenGuard {
    metrics: Arc<MetricsRegistry>,
    closed: bool,
}

impl MetricsChannelOpenGuard {
    pub fn finish(mut self, outcome: ForwardChannelOpenMetricOutcome) {
        self.close(outcome);
    }

    fn close(&mut self, outcome: ForwardChannelOpenMetricOutcome) {
        if self.closed {
            return;
        }
        self.closed = true;
        decrement(&self.metrics.ssh_pending_channel_opens);
        let counter = match outcome {
            ForwardChannelOpenMetricOutcome::Succeeded => {
                &self.metrics.ssh_channel_open_succeeded_total
            }
            ForwardChannelOpenMetricOutcome::ExplicitFailure => {
                &self.metrics.ssh_channel_open_explicit_failures_total
            }
            ForwardChannelOpenMetricOutcome::TimedOut => {
                &self.metrics.ssh_channel_open_timeout_total
            }
            ForwardChannelOpenMetricOutcome::SessionError => {
                &self.metrics.ssh_channel_open_session_errors_total
            }
            ForwardChannelOpenMetricOutcome::Cancelled => {
                &self.metrics.ssh_channel_open_cancelled_total
            }
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

impl Drop for MetricsChannelOpenGuard {
    fn drop(&mut self) {
        self.close(ForwardChannelOpenMetricOutcome::Cancelled);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardBridgeMetricOutcome {
    Completed,
    Cancelled,
    WriteStall,
    HalfCloseIdle,
    IoError,
}

#[derive(Debug)]
pub struct MetricsBridgeGuard {
    metrics: Arc<MetricsRegistry>,
    closed: bool,
}

impl MetricsBridgeGuard {
    pub fn finish(mut self, outcome: ForwardBridgeMetricOutcome) {
        self.close(outcome);
    }

    fn close(&mut self, outcome: ForwardBridgeMetricOutcome) {
        if self.closed {
            return;
        }
        self.closed = true;
        decrement(&self.metrics.ssh_active_bridges);
        let counter = match outcome {
            ForwardBridgeMetricOutcome::Completed => &self.metrics.ssh_bridge_completed_total,
            ForwardBridgeMetricOutcome::Cancelled => &self.metrics.ssh_bridge_cancelled_total,
            ForwardBridgeMetricOutcome::WriteStall => &self.metrics.ssh_bridge_write_stall_total,
            ForwardBridgeMetricOutcome::HalfCloseIdle => {
                &self.metrics.ssh_bridge_half_close_idle_total
            }
            ForwardBridgeMetricOutcome::IoError => &self.metrics.ssh_bridge_io_errors_total,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

impl Drop for MetricsBridgeGuard {
    fn drop(&mut self) {
        self.close(ForwardBridgeMetricOutcome::Cancelled);
    }
}

impl Drop for MetricsSessionGuard {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        decrement(&self.metrics.ssh_active_sessions);
    }
}

pub async fn run_collector(
    metrics: Arc<MetricsRegistry>,
    config: Config,
    proxy: Arc<ProxyRegistry>,
    app_store: AppStore,
    alerting: Arc<AlertingService>,
) {
    if let Err(err) = metrics.init().await {
        warn!("metrics init failed: {err}");
    }
    let mut interval = tokio::time::interval(Duration::from_secs(
        config.metrics.sample_interval_secs.max(1),
    ));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let prune_every = Duration::from_secs(3600);
    let mut last_prune = Instant::now();
    let mut last_breaker_sweep = Instant::now();
    loop {
        interval.tick().await;
        // Breaker retention is independent of metrics persistence/alerting.
        if last_breaker_sweep.elapsed() >= crate::route_breaker::SWEEP_INTERVAL {
            app_store.route_breakers.sweep();
            app_store.route_affinity.sweep();
            app_store.model_route_runtime.sweep();
            last_breaker_sweep = Instant::now();
        }
        if let Err(err) = metrics
            .sample_and_store(&config, &proxy, &app_store, &alerting)
            .await
        {
            metrics.record_db_error();
            debug!("metrics sample failed: {err}");
        }
        if config.metrics.enabled && last_prune.elapsed() >= prune_every {
            if let Err(err) = metrics.store().prune().await {
                metrics.record_db_error();
                debug!("metrics prune failed: {err}");
            }
            last_prune = Instant::now();
        }
    }
}

fn decrement(value: &AtomicU64) {
    let mut current = value.load(Ordering::Relaxed);
    while current > 0 {
        match value.compare_exchange_weak(
            current,
            current - 1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(next) => current = next,
        }
    }
}

async fn run_sample_sinks<P, PF, R, RF>(
    persist: P,
    reconcile: R,
) -> (Result<(), AppError>, Result<(), AppError>)
where
    P: FnOnce() -> PF,
    PF: Future<Output = Result<Option<f64>, AppError>>,
    R: FnOnce(Option<f64>) -> RF,
    RF: Future<Output = Result<(), AppError>>,
{
    let persistence = persist().await;
    let reconciliation = reconcile(persistence.as_ref().ok().copied().flatten()).await;
    (persistence.map(|_| ()), reconciliation)
}

fn combine_sample_results(
    persistence: Result<(), AppError>,
    reconciliation: Result<(), AppError>,
) -> Result<(), AppError> {
    match (persistence, reconciliation) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(persistence), Err(reconciliation)) => Err(AppError::Internal(format!(
            "metrics history persistence failed: {persistence}; alert reconciliation failed: {reconciliation}"
        ))),
    }
}

fn build_alert_conditions(
    host: &HostMetricsStatus,
    cpu_average: Option<f64>,
    router: &RouterMetricsStatus,
    previous_router: Option<&RouterMetricsStatus>,
    llm: &LlmMetricsSnapshot,
    supply: Option<&[market_routes::ModelRefusal]>,
    client_metrics_error: Option<&str>,
    run: &crate::run_health::RunStatus,
    email: crate::email_health::EmailHealth,
    (backup, offsite): crate::database_backup::Alerts,
) -> AlertConditions {
    let mut conditions = AlertConditions::default();
    let mut push_entity = |kind: &str,
                           entity: &str,
                           id: &str,
                           severity: &str,
                           title: &str,
                           message: &str,
                           details| {
        conditions.firing.push(AlertCondition {
            fingerprint: format!("{kind}:{entity}:{id}"),
            scope: "metrics".into(),
            kind: kind.into(),
            entity_kind: entity.into(),
            entity_id: Some(id.into()),
            severity: severity.into(),
            title: title.into(),
            message: message.into(),
            details,
        });
    };
    for task in &run.tasks {
        push_entity(
            "router_task_stopped",
            "task",
            task.name,
            "critical",
            "Background task stopped",
            "A Router background task stopped unexpectedly",
            serde_json::json!(task),
        );
    }
    let mut push = |kind: &str, severity: &str, title: &str, message: &str, details| {
        push_entity(kind, "router", "router", severity, title, message, details);
    };
    if let Some(warning) = offsite {
        push(
            crate::database_backup::offsite::KIND,
            "warning",
            "Offsite backup needs attention",
            "Check offsite backup under Service & Version",
            serde_json::json!(warning),
        );
    }
    match backup {
        Ok(Some(warning)) => push(
            crate::database_backup::KIND,
            "warning",
            "Database backup needs attention",
            "Check the latest database backup under Service & Version",
            serde_json::json!(warning),
        ),
        Err(_) => {
            conditions
                .unavailable
                .insert(format!("{}:router:router", crate::database_backup::KIND));
        }
        Ok(None) => {}
    }
    if let Some((severity, exit)) = run.unexpected_exit(host.timestamp) {
        push(
            "router_unexpected_exit",
            severity,
            "Router restarted after an unexpected exit",
            "Router did not shut down normally",
            serde_json::json!(exit),
        );
    }
    if let Some(fd) = host.process.fd_usage_percent {
        if fd >= 85.0 {
            push(
                "fd_pressure",
                "critical",
                "Router file descriptor pressure",
                "FD usage is critical",
                serde_json::json!({ "fdUsagePercent": fd }),
            );
        } else if fd >= 70.0 {
            push(
                "fd_pressure",
                "warning",
                "Router file descriptor pressure",
                "FD usage is elevated",
                serde_json::json!({ "fdUsagePercent": fd }),
            );
        }
    }
    if let Some(cpu) = host.cpu_percent.and(cpu_average) {
        if cpu >= 75.0 {
            push(
                "host_cpu_pressure",
                "warning",
                "Host CPU pressure",
                "Host CPU average is elevated",
                serde_json::json!({ "cpuPercent": cpu, "windowSeconds": CPU_WINDOW_SECS }),
            );
        }
    } else {
        conditions
            .unavailable
            .insert("host_cpu_pressure:router:router".into());
    }
    if let (Some(used), Some(total)) = (
        host.memory_used_bytes,
        host.memory_total_bytes.filter(|&n| n > 0),
    ) {
        let percent = used as f64 * 100.0 / total as f64;
        if percent >= 92.0 {
            push(
                "host_memory_pressure",
                "critical",
                "Host memory pressure",
                "Host memory usage is critical",
                serde_json::json!({ "memoryUsagePercent": percent }),
            );
        } else if percent >= 80.0 {
            push(
                "host_memory_pressure",
                "warning",
                "Host memory pressure",
                "Host memory usage is elevated",
                serde_json::json!({ "memoryUsagePercent": percent }),
            );
        }
    } else {
        conditions
            .unavailable
            .insert("host_memory_pressure:router:router".into());
    }
    if let Some(disk) = host.busiest_disk() {
        let percent = disk.used_bytes as f64 * 100.0 / disk.total_bytes as f64;
        if percent >= 90.0 {
            push(
                "host_disk_pressure",
                "critical",
                "Host disk pressure",
                "Disk usage is critical",
                serde_json::json!({
                    "diskUsagePercent": percent,
                    "mountPoint": disk.mount_point,
                }),
            );
        } else if percent >= 80.0 {
            push(
                "host_disk_pressure",
                "warning",
                "Host disk pressure",
                "Disk usage is elevated",
                serde_json::json!({
                    "diskUsagePercent": percent,
                    "mountPoint": disk.mount_point,
                }),
            );
        }
    } else {
        conditions
            .unavailable
            .insert("host_disk_pressure:router:router".into());
    }
    if router.ssh_forward_listeners > router.active_routes + 2 {
        push(
            "route_lifecycle",
            "critical",
            "SSH route lifecycle mismatch",
            "Forward listeners exceed active routes",
            serde_json::json!({
                "forwardListeners": router.ssh_forward_listeners,
                "activeRoutes": router.active_routes,
            }),
        );
    }
    if let Some(count) = router
        .model_route_failover_window_count
        .filter(|count| *count >= 20)
    {
        push(
            "route_failover",
            "warning",
            "Model route retry forwards",
            "Upstream retry forwards started after failed attempts",
            serde_json::json!({"count": count, "windowSeconds": 600}),
        );
    }
    let totals = router.listener_fd_errors;
    let delta = totals.since(
        previous_router
            .map(|r| r.listener_fd_errors)
            .unwrap_or_default(),
    );
    if delta.ssh_total() > 0 {
        push(
            "ssh_emfile",
            "critical",
            "File descriptor exhaustion on SSH listeners",
            "SSH listener operations failed due to file descriptor exhaustion",
            serde_json::json!({ "ruleVersion": 2, "newErrors": delta.ssh_total(), "total": totals.ssh_total(),
                "byOperation": delta, "processTotals": totals, "openFds": host.process.open_fds,
                "softLimit": host.process.max_fds, "httpConnections": router.http_connections }),
        );
    }
    if let Some(previous) = previous_router {
        let db_errors = router
            .db_errors_total
            .saturating_sub(previous.db_errors_total);
        if db_errors > 0 {
            push(
                "db_error",
                "warning",
                "Router database errors",
                "Router observed new database errors",
                serde_json::json!({ "newErrors": db_errors, "total": router.db_errors_total }),
            );
        }
        let bridge_write_stalls = router
            .ssh_bridge_write_stall_total
            .saturating_sub(previous.ssh_bridge_write_stall_total);
        if bridge_write_stalls > 0 {
            push(
                "ssh_bridge_write_stall",
                "warning",
                "SSH bridge write progress stalled",
                "Forwarded TCP bridges reached the configured write-stall timeout",
                serde_json::json!({
                    "newStalls": bridge_write_stalls,
                    "total": router.ssh_bridge_write_stall_total,
                }),
            );
        }
        let channel_open_timeouts = router
            .ssh_channel_open_timeout_total
            .saturating_sub(previous.ssh_channel_open_timeout_total);
        if channel_open_timeouts > 0 {
            push(
                "ssh_channel_open_timeout",
                "warning",
                "SSH forwarded channel open timed out",
                "A Client did not confirm a forwarded TCP channel before the configured deadline",
                serde_json::json!({
                    "newTimeouts": channel_open_timeouts,
                    "total": router.ssh_channel_open_timeout_total,
                    "pendingChannelOpens": router.ssh_pending_channel_opens,
                }),
            );
        }
        let channel_session_errors = router
            .ssh_channel_open_session_errors_total
            .saturating_sub(previous.ssh_channel_open_session_errors_total);
        if channel_session_errors > 0 {
            push(
                "ssh_channel_open_session_error",
                "warning",
                "SSH session failed while opening a channel",
                "Forwarded TCP channel setup encountered a terminal SSH session error",
                serde_json::json!({
                    "newErrors": channel_session_errors,
                    "total": router.ssh_channel_open_session_errors_total,
                }),
            );
        }
        let capacity_rejections = router
            .ssh_forward_capacity_rejected_total
            .saturating_sub(previous.ssh_forward_capacity_rejected_total);
        if capacity_rejections > 0 {
            push(
                "ssh_forward_capacity",
                "warning",
                "SSH forwarding capacity exhausted",
                "Forwarded TCP connections were rejected at the configured connection limit",
                serde_json::json!({
                    "newRejections": capacity_rejections,
                    "total": router.ssh_forward_capacity_rejected_total,
                    "pendingChannelOpens": router.ssh_pending_channel_opens,
                    "activeBridges": router.ssh_active_bridges,
                }),
            );
        }
        let watchdog_releases = router
            .share_request_watchdog_forced_release_total
            .saturating_sub(previous.share_request_watchdog_forced_release_total);
        if watchdog_releases > 0 {
            push(
                "share_request_watchdog_release",
                "warning",
                "Share request leases were force-released",
                "The proxy watchdog reclaimed Share requests that exceeded a lifecycle deadline",
                serde_json::json!({
                    "newReleases": watchdog_releases,
                    "total": router.share_request_watchdog_forced_release_total,
                    "activeRequests": router.share_active_requests,
                }),
            );
        }
        let downstream_stalls = router
            .proxy_downstream_stall_timeout_total
            .saturating_sub(previous.proxy_downstream_stall_timeout_total);
        if downstream_stalls > 0 {
            push(
                "proxy_downstream_stall",
                "warning",
                "Proxy downstream delivery stalled",
                "Response pumps stopped after clients failed to consume buffered output",
                serde_json::json!({
                    "newTimeouts": downstream_stalls,
                    "total": router.proxy_downstream_stall_timeout_total,
                }),
            );
        }
    }
    if llm.rate_limit_per_minute >= 5.0 {
        push(
            "llm_rate_limit",
            "warning",
            "LLM rate limiting",
            "LLM rate limits increased",
            serde_json::json!({ "rateLimitPerMinute": llm.rate_limit_per_minute }),
        );
    }
    if email.firing {
        push(
            "platform_email_failing",
            "critical",
            "Platform email is failing",
            "Resend has not accepted consecutive email submissions",
            serde_json::json!({
                "since": email.failing_since.map(|t| t.timestamp()),
                "count": email.consecutive_failures,
                "reason": email.reason,
            }),
        );
    } else if email.last_accepted_at.is_none() {
        // A restart (even with a few new failures) is not evidence of recovery.
        conditions
            .unavailable
            .insert("platform_email_failing:router:router".into());
    }
    if let Some(error) = client_metrics_error {
        push(
            "client_metrics_unavailable",
            "warning",
            "Client status metrics unavailable",
            "Router could not read the Client presence state",
            serde_json::json!({ "error": error.chars().take(500).collect::<String>() }),
        );
    }
    if let Some(targets) = &llm.targets {
        for (share, details) in &targets.failing {
            push_entity(
                "llm_target_failing",
                "share",
                share,
                "warning",
                "Repeated model failures on a Share",
                "A model keeps failing on a Share",
                details.clone(),
            );
        }
    } else {
        conditions
            .unavailable_kinds
            .insert("llm_target_failing".into());
    }
    if let Some(held) = &llm.held {
        for (share, details) in &held.firing {
            push_entity(
                llm_held::KIND,
                "share",
                share,
                "warning",
                "Replies arrive all at once",
                "Long replies arrive all at once on a Share",
                details.clone(),
            );
        }
    } else {
        conditions.unavailable_kinds.insert(llm_held::KIND.into());
    }
    if let Some(rows) = supply {
        for (model, details) in market_routes::unavailable_details(rows) {
            let (entity, id) = model.map_or(("router", "router"), |id| ("model", id));
            push_entity(
                "token_model_unavailable",
                entity,
                id,
                "warning",
                "A model has no available seller",
                "No seller could take repeated requests for a model",
                details,
            );
        }
    } else {
        conditions
            .unavailable_kinds
            .insert("token_model_unavailable".into());
    }
    conditions
}

fn parse_rfc3339_timestamp(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.timestamp())
}

fn normalize_llm_status(status: &str, status_code: Option<u16>) -> String {
    let status = status.trim().to_ascii_lowercase();
    if matches!(
        status.as_str(),
        "pending" | "in_progress" | "in-progress" | "processing"
    ) {
        "pending".into()
    } else if matches!(
        status.as_str(),
        "error"
            | "failed"
            | "timeout"
            | "response.failed"
            | "provider_failed"
            | "upstream_error"
            | "transport_failure"
            | "interrupted"
            | "client_cancelled"
    ) || status_code.is_some_and(|v| v >= 400)
    {
        "error".into()
    } else if matches!(status.as_str(), "success" | "completed")
        || status_code.is_some_and(|code| code < 400)
    {
        "success".into()
    } else {
        "error".into()
    }
}

fn error_kind_from_status(status: &str, status_code: Option<u16>) -> Option<String> {
    const LOCAL_CONCURRENCY_CODES: &[&str] = &[
        "tokenswitch_user_concurrency_limit_exceeded",
        "tokenswitch_share_concurrency_limit_exceeded",
        "tokenswitch_provider_account_concurrency_limit_exceeded",
        "tokenswitch_free_share_ip_concurrency_limit_exceeded",
        "tokenswitch_image_concurrency_limit_exceeded",
    ];
    if status == "concurrency_limited"
        || LOCAL_CONCURRENCY_CODES
            .iter()
            .any(|code| status.contains(code))
    {
        return Some("concurrency_limited".into());
    }
    if status_code == Some(429) || status.contains("rate_limit") || status.contains("rate_limited")
    {
        return Some("rate_limited".into());
    }
    match status_code {
        Some(401 | 403) => Some("auth_failed".into()),
        Some(404) => Some("model_unsupported".into()),
        Some(500..=599) => Some("upstream_error".into()),
        _ if status.contains("timeout") => Some("timeout".into()),
        _ if status.contains("error") || status.contains("failed") => Some("upstream_error".into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::config::{AlertingSettings, MetricsConfig};
    use crate::error::AppError;
    use crate::metrics::models::{
        HostMetricsStatus, LlmMetricsSnapshot, NetworkMetricsStatus, ProcessMetricsStatus,
    };

    use super::{
        AlertRouterBaselineState, ForwardBridgeMetricOutcome, ForwardChannelOpenMetricOutcome,
        MetricsRegistry, RouterMetricsStatus, build_alert_conditions, error_kind_from_status,
        normalize_llm_status, run_sample_sinks,
    };

    #[test]
    fn both_client_web_recoveries_count_without_retiring_a_route() {
        let metrics = MetricsRegistry::new(MetricsConfig {
            enabled: false,
            db_path: Default::default(),
            retention_days: 7,
            sample_interval_secs: 5,
            alerting: AlertingSettings::default(),
        });
        metrics.record_web_probe_result("public_probe_failed_backend_reachable");
        metrics.record_web_probe_result(crate::client_web_probe::ENTRY_FAILURE);
        assert_eq!(metrics.web_probe_recoveries.load(Ordering::Relaxed), 2);
        assert_eq!(
            metrics.health_probe_failures_total.load(Ordering::Relaxed),
            0
        );
    }

    #[test]
    fn route_failover_window_expires_buckets_and_resets_without_negative_deltas() {
        let mut window = super::RouteFailoverWindow::default();
        window.record_at(0, 1);
        window.record_at(1, 2);
        assert_eq!(window.count_at(599, 2), 2);
        assert_eq!(window.count_at(600, 2), 1);
        assert_eq!(window.count_at(601, 2), 0);
        window.record_at(602, 3);
        assert_eq!(window.count_at(602, 0), 0); // counter reset
        window.record_at(603, 1);
        assert_eq!(window.count_at(1, 1), 0); // injected clock rollback
        window.record_at(2, 2);
        assert_eq!(window.count_at(602, 2), 0); // long idle gap
        assert_eq!(window.buckets.len(), 600);
    }

    #[test]
    fn route_failover_alert_uses_window_not_lifetime_and_contains_no_target_identity() {
        let make = |count| {
            build_alert_conditions(
                &HostMetricsStatus {
                    timestamp: 0,
                    uptime_secs: None,
                    cpu_percent: None,
                    load_1: None,
                    load_5: None,
                    load_15: None,
                    memory_used_bytes: None,
                    memory_total_bytes: None,
                    memory_available_bytes: None,
                    swap_used_bytes: None,
                    swap_total_bytes: None,
                    disks: Vec::new(),
                    network: NetworkMetricsStatus::default(),
                    process: ProcessMetricsStatus::default(),
                },
                None,
                &RouterMetricsStatus {
                    model_route_failover_total: Some(10_000),
                    model_route_failover_window_count: count,
                    ..Default::default()
                },
                None,
                &LlmMetricsSnapshot::default(),
                Some(&[]),
                None,
                &Default::default(),
                Default::default(),
                (Ok(None), None),
            )
        };
        for count in [None, Some(0), Some(19)] {
            assert!(
                !make(count)
                    .firing
                    .iter()
                    .any(|condition| condition.kind == "route_failover")
            );
        }
        let conditions = make(Some(20));
        let alert = conditions
            .firing
            .iter()
            .find(|condition| condition.kind == "route_failover")
            .unwrap();
        assert_eq!(
            alert.details,
            serde_json::json!({"count":20,"windowSeconds":600})
        );
    }

    #[test]
    fn alert_baseline_retains_deltas_until_reconciliation_commits() {
        let mut state = AlertRouterBaselineState::default();
        let first = RouterMetricsStatus {
            ssh_channel_open_timeout_total: 2,
            ..Default::default()
        };
        assert!(state.previous_for(&first).is_none());

        let recovered = RouterMetricsStatus {
            ssh_channel_open_timeout_total: 7,
            ..Default::default()
        };
        let previous = state
            .previous_for(&recovered)
            .expect("failed reconciliation should preserve the first observation");
        assert_eq!(previous.ssh_channel_open_timeout_total, 2);
        assert_eq!(
            recovered
                .ssh_channel_open_timeout_total
                .saturating_sub(previous.ssh_channel_open_timeout_total),
            5
        );

        state.commit(recovered.clone());
        let next = RouterMetricsStatus {
            ssh_channel_open_timeout_total: 9,
            ..Default::default()
        };
        let previous = state.previous_for(&next).unwrap();
        assert_eq!(previous.ssh_channel_open_timeout_total, 7);
    }

    #[test]
    fn share_watchdog_and_downstream_stall_deltas_raise_alerts() {
        let host = HostMetricsStatus {
            timestamp: 0,
            uptime_secs: None,
            cpu_percent: None,
            load_1: None,
            load_5: None,
            load_15: None,
            memory_used_bytes: None,
            memory_total_bytes: None,
            memory_available_bytes: None,
            swap_used_bytes: None,
            swap_total_bytes: None,
            disks: Vec::new(),
            network: NetworkMetricsStatus::default(),
            process: ProcessMetricsStatus::default(),
        };
        let previous = RouterMetricsStatus::default();
        let current = RouterMetricsStatus {
            share_request_watchdog_forced_release_total: 2,
            proxy_downstream_stall_timeout_total: 1,
            ..Default::default()
        };
        let conditions = build_alert_conditions(
            &host,
            None,
            &current,
            Some(&previous),
            &LlmMetricsSnapshot::default(),
            Some(&[]),
            None,
            &Default::default(),
            Default::default(),
            (Ok(None), None),
        );
        let kinds = conditions
            .firing
            .iter()
            .map(|condition| condition.kind.as_str())
            .collect::<Vec<_>>();
        assert!(kinds.contains(&"share_request_watchdog_release"));
        assert!(kinds.contains(&"proxy_downstream_stall"));
    }

    #[tokio::test]
    async fn alert_reconciliation_runs_when_metrics_history_persistence_fails() {
        let reconciled = Arc::new(AtomicBool::new(false));
        let reconcile_flag = reconciled.clone();
        let (persistence, reconciliation) = run_sample_sinks(
            || async { Err(AppError::Internal("injected metrics failure".into())) },
            move |cpu_average| async move {
                assert_eq!(cpu_average, None);
                reconcile_flag.store(true, Ordering::Release);
                Ok(())
            },
        )
        .await;

        assert!(persistence.is_err());
        assert!(reconciliation.is_ok());
        assert!(reconciled.load(Ordering::Acquire));
    }

    #[test]
    fn devin_metrics_distinguish_policy_model_access_and_unknown_denials() {
        use super::models::{ServiceEvidence, devin_error_kind};
        for (status, code, kind, reason) in [
            (
                400,
                "tokenswitch_devin_content_policy_blocked",
                "policy_rejected",
                Some("policy_rejected"),
            ),
            (
                403,
                "tokenswitch_devin_tool_configuration_rejected",
                "policy_rejected",
                Some("policy_rejected"),
            ),
            (
                403,
                "tokenswitch_devin_model_access_denied",
                "model_access_denied",
                None,
            ),
            (
                403,
                "tokenswitch_devin_upstream_forbidden",
                "upstream_forbidden",
                None,
            ),
            (
                401,
                "tokenswitch_devin_upstream_unauthenticated",
                "auth_failed",
                Some("upstream_auth"),
            ),
        ] {
            assert_eq!(devin_error_kind(status, Some(code)), Some(kind));
            assert_eq!(devin_error_kind(200, Some(code)), None);
            assert_eq!(
                ServiceEvidence {
                    failure_kind: Some(code.into()),
                    ..Default::default()
                }
                .failure_reason(),
                reason
            );
        }
    }

    #[tokio::test]
    async fn every_service_reason_agrees_in_analytics_error_ranking_windows_and_unserved() {
        let dir = crate::test_support::TestDirectory::new().unwrap();
        let store = super::store::MetricsStore::new(dir.path().join("metrics.db"), 30);
        let c = store.open().unwrap();
        let end = chrono::Utc::now().timestamp();
        // A zero-error control sorts before the sample on ties, after it on failure.
        c.execute("INSERT INTO llm_request_metrics (timestamp,route_type,status,actual_model,terminal_outcome)
                   VALUES (?1,'direct','success','a','success')", [end-1]).unwrap();
        for (reason, ok) in [
            ("success", Some(true)),
            ("pending", None),
            ("unknown", None),
            ("cancelled", None),
            ("client_error", None),
            ("policy_rejected", None),
            ("feature_disabled", None),
            ("client_moved", None),
            ("price_missing", None),
            ("quota_used", None),
            ("upstream_auth", Some(false)),
            ("upstream_limit", Some(false)),
            ("capacity", Some(false)),
            ("timeout", Some(false)),
            ("transport_error", Some(false)),
            ("protocol_error", Some(false)),
            ("service_error", Some(false)),
            ("upstream_error", Some(false)),
        ] {
            c.execute("INSERT OR REPLACE INTO llm_request_metrics
                (timestamp,request_id,route_type,status,actual_model,failure_code,terminal_outcome,http_status)
                VALUES (?1,'sample','direct',?2,'b',?2,?2,CASE WHEN ?2='service_error' THEN 503 END)",
                rusqlite::params![end-1,reason]).unwrap();
            store.invalidate_llm_windows(); // Fixture changed the same window directly.
            let observed: (String, Option<bool>) = c
                .query_row(
                    "SELECT service_reason,service_ok FROM llm_analytics WHERE request_id='sample'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(observed, (reason.into(), ok));
            let failed = ok == Some(false);
            let top = store
                .llm_top("1m".into(), "errors".into(), 2, Some(end))
                .await
                .unwrap();
            assert_eq!(top.items[0].key, if failed { "b" } else { "a" }, "{reason}");
            let w = &top.items.iter().find(|i| i.key == "b").unwrap().service;
            assert_eq!(w.failed, u64::from(failed), "{reason}");
            assert_eq!(
                w.error_rate,
                ok.map(|_| if failed { 1.0 } else { 0.0 }),
                "{reason}"
            );
            assert_eq!(
                w.rejected,
                u64::from(ok.is_none() && !matches!(reason, "cancelled" | "pending" | "unknown")),
                "{reason}"
            );
            let page = store
                .llm_unserved("1m".into(), 20, Some(end))
                .await
                .unwrap();
            let items = serde_json::to_value(page).unwrap()["items"].clone();
            if matches!(reason, "success" | "pending") {
                assert_eq!(items, serde_json::json!([]));
            } else {
                assert_eq!(items[0]["reason"], reason);
                assert_eq!(items[0]["countsAsFailure"], failed, "{reason}");
            }
        }
    }

    #[test]
    fn concurrency_metrics_require_a_stable_local_code() {
        assert_eq!(
            error_kind_from_status("tokenswitch_user_concurrency_limit_exceeded", Some(409))
                .as_deref(),
            Some("concurrency_limited")
        );
        assert_eq!(
            error_kind_from_status("concurrency_limited", Some(409)).as_deref(),
            Some("concurrency_limited")
        );
        assert_eq!(
            error_kind_from_status("provider concurrency limit exceeded", Some(409)).as_deref(),
            None
        );
        assert_eq!(
            error_kind_from_status("error", Some(409)).as_deref(),
            Some("upstream_error")
        );
    }

    #[test]
    fn gateway_status_normalization_preserves_pending_observations() {
        assert_eq!(normalize_llm_status("pending", Some(200)), "pending");
        assert_eq!(normalize_llm_status("completed", None), "success");
        assert_eq!(normalize_llm_status("failed", Some(500)), "error");
    }

    #[test]
    fn ssh_lifecycle_guards_keep_active_and_terminal_counters_consistent() {
        let metrics = MetricsRegistry::new(MetricsConfig {
            enabled: false,
            db_path: std::env::temp_dir().join("unused-router-metrics.db"),
            retention_days: 7,
            sample_interval_secs: 5,
            alerting: AlertingSettings::default(),
        });

        let listener = metrics.forward_listener_started();
        assert_eq!(metrics.ssh_forward_listeners.load(Ordering::Relaxed), 1);
        drop(listener);
        assert_eq!(metrics.ssh_forward_listeners.load(Ordering::Relaxed), 0);
        assert_eq!(
            metrics
                .ssh_forward_listener_shutdown_total
                .load(Ordering::Relaxed),
            1
        );

        metrics
            .forward_bridge_started()
            .finish(ForwardBridgeMetricOutcome::Completed);
        assert_eq!(metrics.ssh_active_bridges.load(Ordering::Relaxed), 0);
        assert_eq!(
            metrics.ssh_bridge_completed_total.load(Ordering::Relaxed),
            1
        );

        let cancelled = metrics.forward_bridge_started();
        assert_eq!(metrics.ssh_active_bridges.load(Ordering::Relaxed), 1);
        drop(cancelled);
        assert_eq!(metrics.ssh_active_bridges.load(Ordering::Relaxed), 0);
        assert_eq!(
            metrics.ssh_bridge_cancelled_total.load(Ordering::Relaxed),
            1
        );

        metrics
            .forward_channel_open_started()
            .finish(ForwardChannelOpenMetricOutcome::Succeeded);
        let cancelled_open = metrics.forward_channel_open_started();
        assert_eq!(metrics.ssh_pending_channel_opens.load(Ordering::Relaxed), 1);
        drop(cancelled_open);
        assert_eq!(metrics.ssh_pending_channel_opens.load(Ordering::Relaxed), 0);
        assert_eq!(
            metrics
                .ssh_channel_open_succeeded_total
                .load(Ordering::Relaxed),
            1
        );
        assert_eq!(
            metrics
                .ssh_channel_open_cancelled_total
                .load(Ordering::Relaxed),
            1
        );

        metrics.forward_capacity_rejected();
        assert_eq!(
            metrics
                .ssh_forward_capacity_rejected_total
                .load(Ordering::Relaxed),
            1
        );
    }
}
