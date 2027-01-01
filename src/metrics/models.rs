use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::alerting::models::AlertIncident;
use crate::clock_health::ClockHealthStatus;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricsSnapshot {
    pub status: MetricsHealth,
    pub sampled_at: i64,
    pub enabled: bool,
    pub projection: ProjectionStatus,
    pub unavailable: Vec<&'static str>,
    pub sample_interval_secs: u64,
    pub last_persisted_at: Option<i64>,
    pub last_client_sample_at: Option<i64>,
    pub clock: ClockHealthStatus,
    pub host: Option<HostMetricsStatus>,
    pub router: RouterMetricsStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<[crate::entry_health::Entry; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peers: Option<Vec<crate::entry_health::peers::PeerStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<crate::database_watch::Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database_lock: Option<crate::database_lock::Snapshot>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stopped_tasks: Vec<StoppedTaskView>,
    pub clients: Option<ClientMetricsSnapshot>,
    pub llm: Option<LlmMetricsSnapshot>,
    pub alerts: Vec<MetricEvent>,
    pub incidents: Vec<AlertIncident>,
    pub firing_count: u64,
    pub handled_count: u64,
    pub first_handled_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoppedTaskView {
    name_zh: &'static str,
    name_en: &'static str,
    stopped_at: i64,
    auto_restart: bool,
}

impl From<crate::run_health::StoppedTask> for StoppedTaskView {
    fn from(task: crate::run_health::StoppedTask) -> Self {
        let (name_zh, name_en) = crate::notification_compose::task_names(task.name);
        Self {
            name_zh,
            name_en,
            stopped_at: task.stopped_at,
            auto_restart: crate::run_health::auto_restart(task.name),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MetricsHealth {
    Unavailable,
    Healthy,
    Warning,
    Critical,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMetricsInfo {
    pub hostname: Option<String>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub kernel_version: Option<String>,
    pub arch: String,
    pub cpu_brand: Option<String>,
    pub cpu_cores: usize,
    pub memory_total_bytes: Option<u64>,
    pub disks: Vec<DiskInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskInfo {
    pub name: String,
    pub mount_point: String,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMetricsStatus {
    pub timestamp: i64,
    pub uptime_secs: Option<u64>,
    pub cpu_percent: Option<f64>,
    pub load_1: Option<f64>,
    pub load_5: Option<f64>,
    pub load_15: Option<f64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    pub memory_available_bytes: Option<u64>,
    pub swap_used_bytes: Option<u64>,
    pub swap_total_bytes: Option<u64>,
    pub disks: Vec<DiskUsage>,
    pub network: NetworkMetricsStatus,
    pub process: ProcessMetricsStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskUsage {
    pub label: String,
    pub mount_point: String,
    pub used_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkMetricsStatus {
    pub rx_bytes_per_sec: Option<f64>,
    pub tx_bytes_per_sec: Option<f64>,
    pub tcp_established: Option<u64>,
    pub tcp_time_wait: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessMetricsStatus {
    pub open_fds: Option<u64>,
    pub max_fds: Option<u64>,
    pub fd_usage_percent: Option<f64>,
    pub threads: Option<u64>,
    pub rss_bytes: Option<u64>,
    pub cpu_percent: Option<f64>,
    pub uptime_secs: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouterMetricsStatus {
    /// Process totals by request class, without installation or user labels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_web: Option<[crate::proxy::LaneMetrics; 4]>,
    pub web_probe_recoveries_total: u64,
    pub web_probe_retirements_total: u64,
    pub web_probe_busy_total: u64,
    /// Live ingress counters and retained memory; absent on historical rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_request_body: Option<crate::proxy_request_body::BodyMetrics>,
    /// Live-only process counters. Historical metrics rows have no such data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_route_failover_total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_route_failover_window_count: Option<u64>,
    pub active_routes: u64,
    pub pending_routes: u64,
    pub health_probe_failure_cache: u64,
    pub ssh_active_sessions: u64,
    pub ssh_forward_listeners: u64,
    pub ssh_forward_listener_created_total: u64,
    pub ssh_forward_listener_shutdown_total: u64,
    pub ssh_forward_bind_errors_total: u64,
    pub ssh_forward_accept_errors_total: u64,
    pub ssh_forward_emfile_errors_total: u64,
    pub listener_fd_errors: crate::fd::ListenerFdErrors,
    pub http_connections: crate::http_listener::HttpConnectionStatus,
    pub ssh_pending_channel_opens: u64,
    pub ssh_channel_open_started_total: u64,
    pub ssh_channel_open_succeeded_total: u64,
    pub ssh_channel_open_explicit_failures_total: u64,
    pub ssh_channel_open_timeout_total: u64,
    pub ssh_channel_open_session_errors_total: u64,
    pub ssh_channel_open_cancelled_total: u64,
    pub ssh_active_bridges: u64,
    pub ssh_bridge_created_total: u64,
    pub ssh_bridge_completed_total: u64,
    pub ssh_bridge_cancelled_total: u64,
    pub ssh_bridge_write_stall_total: u64,
    pub ssh_bridge_half_close_idle_total: u64,
    pub ssh_bridge_io_errors_total: u64,
    pub ssh_forward_capacity_rejected_total: u64,
    pub proxy_inflight: u64,
    pub proxy_requests_total: u64,
    pub proxy_upstream_errors_total: u64,
    pub proxy_5xx_total: u64,
    pub share_active_requests: u64,
    pub share_oldest_inflight_age_secs: u64,
    pub share_oldest_progress_age_secs: u64,
    pub share_request_watchdog_forced_release_total: u64,
    pub share_request_manual_release_total: u64,
    pub proxy_request_body_timeout_total: u64,
    pub proxy_response_header_timeout_total: u64,
    pub proxy_downstream_stall_timeout_total: u64,
    pub proxy_request_hard_timeout_total: u64,
    pub proxy_stream_semantic_terminal_total: u64,
    pub proxy_stream_first_event_timeout_total: u64,
    pub proxy_stream_idle_timeout_total: u64,
    pub proxy_stream_parser_overflow_total: u64,
    pub proxy_stream_upstream_errors_total: u64,
    pub health_probe_failures_total: u64,
    pub health_probe_cached_failures_total: u64,
    pub db_errors_total: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientMetricsSnapshot {
    pub timestamp: i64,
    pub total: u64,
    pub monitored: u64,
    pub online: u64,
    pub recovering: u64,
    pub offline: u64,
    pub unknown: u64,
    pub items: Vec<ClientMetricsItem>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientMetricsItem {
    #[serde(skip)]
    pub(crate) entry_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clock_offset_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_failing_since: Option<i64>,
    pub installation_id: String,
    pub client_label: String,
    pub status: String,
    pub monitoring_enabled: bool,
    pub platform: String,
    pub app_version: String,
    pub country_code: Option<String>,
    pub last_heartbeat_at: Option<i64>,
    pub offline_since: Option<i64>,
    pub last_recovered_at: Option<i64>,
    pub offline_episode: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmMetricsSnapshot {
    pub service: ServiceWindow,
    /// Only the sampler needs the per-target alert evidence.
    #[serde(skip)]
    pub(crate) targets: Option<super::llm_targets::Targets>,
    #[serde(skip)]
    pub(crate) held: Option<super::llm_held::Held>,
    pub long_replies: u64,
    pub held_replies: u64,
    pub usage: UsageCoverage,
    pub rpm: f64,
    pub tpm: Option<f64>,
    pub input_tpm: Option<f64>,
    pub output_tpm: Option<f64>,
    pub inflight: u64,
    pub error_rate: Option<f64>,
    pub rate_limit_per_minute: f64,
    pub p95_latency_ms: Option<u64>,
    pub p95_ttft_ms: Option<u64>,
    pub average_ttft_ms: Option<f64>,
    pub average_tps: Option<f64>,
    pub ttft_sample_count: u64,
    pub tps_sample_count: u64,
    pub active_models: u64,
    pub active_shares: u64,
    pub window_end: i64,
    pub window_secs: i64,
    pub substitution_success_rate: Option<f64>,
    pub retried_requests: u64,
    pub failover_success_rate: Option<f64>,
    pub cache_hit_rate: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricEvent {
    pub id: Option<i64>,
    pub timestamp: i64,
    pub severity: String,
    pub kind: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy: Option<crate::notification_compose::AlertCopy>,
    pub details: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricsSeriesResponse {
    pub range: String,
    pub step: String,
    pub clock: Vec<ClockMetricsPoint>,
    pub host: Vec<HostMetricsPoint>,
    pub router: Vec<RouterMetricsPoint>,
    pub clients: Vec<ClientMetricsPoint>,
    pub llm: Vec<LlmMetricsPoint>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClockMetricsPoint {
    pub timestamp: i64,
    pub offset_ms: Option<f64>,
    pub uncertainty_ms: Option<f64>,
    pub valid_sources: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMetricsPoint {
    pub disks: Option<Vec<DiskUsage>>,
    pub process_cpu_percent: Option<f64>,
    pub timestamp: i64,
    pub cpu_percent: Option<f64>,
    pub memory_usage_percent: Option<f64>,
    pub disk_usage_percent: Option<f64>,
    pub fd_usage_percent: Option<f64>,
    pub rx_bytes_per_sec: Option<f64>,
    pub tx_bytes_per_sec: Option<f64>,
    pub process_rss_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouterMetricsPoint {
    pub process_id: Option<String>,
    pub http_connections: Option<crate::http_listener::HttpConnectionStatus>,
    pub listener_fd_errors: Option<crate::fd::ListenerFdErrors>,
    pub timestamp: i64,
    pub active_routes: Option<u64>,
    pub forward_listeners: Option<u64>,
    pub proxy_inflight: Option<u64>,
    pub proxy_upstream_errors_total: Option<u64>,
    pub health_probe_failures_total: Option<u64>,
    pub db_errors_total: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientMetricsPoint {
    pub timestamp: i64,
    pub total: Option<u64>,
    pub online: Option<u64>,
    pub recovering: Option<u64>,
    pub offline: Option<u64>,
    pub unknown: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmMetricsPoint {
    pub service: ServiceWindow,
    pub usage: UsageCoverage,
    pub timestamp: i64,
    pub rpm: f64,
    pub tpm: Option<f64>,
    pub input_tpm: Option<f64>,
    pub output_tpm: Option<f64>,
    pub error_rate: Option<f64>,
    pub bucket_secs: i64,
    pub rate_limit_per_minute: f64,
    pub concurrency_per_minute: f64,
    pub rate_limited: u64,
    pub concurrency_limited: u64,
    pub p95_latency_ms: Option<u64>,
    pub p95_ttft_ms: Option<u64>,
    pub average_ttft_ms: Option<f64>,
    pub average_tps: Option<f64>,
    pub ttft_sample_count: u64,
    pub tps_sample_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmTopResponse {
    pub range: String,
    pub by: String,
    pub items: Vec<LlmTopItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmTopItem {
    pub service: ServiceWindow,
    pub usage: UsageCoverage,
    pub key: String,
    pub requests: u64,
    pub total_tokens: Option<u64>,
    pub errors: u64,
    pub error_rate: Option<f64>,
    pub p95_latency_ms: Option<u64>,
    pub average_ttft_ms: Option<f64>,
    pub average_tps: Option<f64>,
    pub ttft_sample_count: u64,
    pub tps_sample_count: u64,
    pub last_request_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearMetricsResponse {
    pub ok: bool,
    pub deleted_rows: HashMap<String, u64>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmReliabilityResponse {
    pub range: String,
    pub total_requests: u64,
    /// Requests whose served model differs from what the caller asked for.
    pub substituted_requests: u64,
    pub substitution_rate: f64,
    /// Fraction of substituted requests that still completed successfully.
    pub substitution_success_rate: Option<f64>,
    pub items: Vec<LlmSubstitutionItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmSubstitutionItem {
    pub requested_model: String,
    pub actual_model: String,
    pub requests: u64,
    pub errors: u64,
    pub error_rate: f64,
}

/// Request-specific observations. Only Router-detected failures which caused the
/// response to end may override a downstream disconnect reported by Server.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceEvidence {
    pub outcome: Option<String>,
    pub failure_kind: Option<String>,
    pub proxy_cause: Option<String>,
    pub ended_at: Option<i64>,
    pub usage_estimated: bool,
    pub cache_usage_observed: bool,
    pub request_kind: Option<String>,
    pub attempt_group: Option<String>,
    pub attempt_number: Option<u32>,
}

pub(crate) fn devin_error_kind(status: u16, code: Option<&str>) -> Option<&'static str> {
    match (status, code?) {
        (400 | 403, code) if crate::models::is_devin_request_rejection(code) => {
            Some("policy_rejected")
        }
        (403, "tokenswitch_devin_model_access_denied") => Some("model_access_denied"),
        (403, "tokenswitch_devin_upstream_forbidden") => Some("upstream_forbidden"),
        (401, "tokenswitch_devin_upstream_unauthenticated") => Some("auth_failed"),
        _ => None,
    }
}

impl ServiceEvidence {
    /// Persist only attributable causes; a generic status-derived machine code cannot
    /// displace a specific cause observed by another reporter for this request.
    pub fn failure_reason(&self) -> Option<&'static str> {
        Some(match self.failure_kind.as_deref()? {
            code if crate::models::is_devin_request_rejection(code) => "policy_rejected",
            "SHARE_CAPABILITY_DISABLED" => "feature_disabled",
            "workspace_held" => "client_moved",
            "price_unavailable" => "price_missing",
            "value_quota_exhausted"
            | "quota_exceeded"
            | "user_quota_exceeded"
            | "tokenswitch_user_quota_exceeded" => "quota_used",
            "tokenswitch_user_concurrency_limit_exceeded"
            | "tokenswitch_share_concurrency_limit_exceeded"
            | "tokenswitch_provider_account_concurrency_limit_exceeded"
            | "tokenswitch_image_concurrency_limit_exceeded"
            | "tokenswitch_free_share_ip_concurrency_limit_exceeded"
            | "value_quota_busy"
            | "resource_policy_required"
            | "tokenswitch_user_identity_required" => "policy_rejected",
            "upstream_auth_rejected"
            | "upstream_auth_failed"
            | "tokenswitch_devin_upstream_unauthenticated" => "upstream_auth",
            "upstream_rate_limit"
            | "upstream_rate_limited"
            | "tokenswitch_upstream_rate_limited"
            | "usage_limit_reached"
            | "credit_balance_exhausted" => "upstream_limit",
            "memory_capacity"
            | "tokenswitch_upstream_capacity_shed"
            | "tokenswitch_request_memory_exhausted" => "capacity",
            "downstream_cancelled" | "client_cancelled" | "request_cancelled" => "cancelled",
            "tokenswitch_invalid_request" | "tokenswitch_user_auth_failed" => "client_error",
            "timeout" | "tokenswitch_timeout" => "timeout",
            "transport_error" => "transport_error",
            "protocol_error" => "protocol_error",
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceWindow {
    pub succeeded: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub rejected: u64,
    pub pending: u64,
    pub unknown: u64,
    pub error_rate: Option<f64>,
    pub reasons: std::collections::BTreeMap<String, u64>,
    pub last_success_at: Option<i64>,
    pub last_failure_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmRequestMetric {
    pub evidence: ServiceEvidence,
    pub timestamp: i64,
    pub request_id: Option<String>,
    pub route_type: String,
    /// Stable external capacity principal. External capacity writers use the
    /// registered Gateway ID; retired email-bound identities are not stored.
    pub gateway_id: Option<String>,
    pub share_id: Option<String>,
    pub subdomain: Option<String>,
    pub app_type: Option<String>,
    pub provider: Option<String>,
    pub requested_model: Option<String>,
    pub actual_model: Option<String>,
    pub status: String,
    pub error_kind: Option<String>,
    pub http_status: Option<u16>,
    pub latency_ms: Option<u64>,
    pub ttft_ms: Option<u64>,
    pub stream_started: bool,
    pub stream_completed: bool,
    pub usage_state: Option<String>,
    pub stream_status: Option<String>,
    pub usage_revision: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub estimated_cost_usd: Option<f64>,
}

impl LlmRequestMetric {
    pub(super) fn timing(&self) -> (Option<u64>, Option<i64>) {
        let mut end = self.evidence.ended_at;
        if !crate::models::missing_request_end(
            self.http_status,
            self.evidence.failure_kind.as_deref(),
            &[
                self.usage_state.as_deref(),
                self.stream_status.as_deref(),
                self.evidence.outcome.as_deref(),
                self.error_kind.as_deref(),
            ],
        ) {
            return (self.latency_ms, end);
        }
        // Preserve the existing service_time bucket when an old sender had no terminal.
        if end.is_none()
            && self.usage_state.as_deref().is_some_and(|s| s != "pending")
            && let Some(ms) = self.latency_ms.filter(|ms| *ms > 0)
        {
            end = Some(
                self.timestamp
                    .saturating_add((ms.min(i64::MAX as u64) / 1000) as i64),
            );
        }
        (Some(0), end)
    }

    pub(super) fn with_measured_latency(mut self) -> Self {
        (self.latency_ms, self.evidence.ended_at) = self.timing();
        self
    }

    pub fn evidence_rank(&self) -> u8 {
        if self.evidence.outcome.as_deref() == Some("not_inference") {
            return 0;
        }
        let stream = self.stream_status.as_deref().unwrap_or("");
        let http = self.http_status.unwrap_or(0);
        let success_http = http == 0 || (200..300).contains(&http);
        let ambiguous_http = matches!(http, 401 | 403 | 408 | 409 | 429 | 499);
        let definite = self.evidence.proxy_cause.is_some()
            || self.evidence.failure_reason().is_some()
            || matches!(
                stream,
                "client_cancelled"
                    | "downstream_cancelled"
                    | "request_cancelled"
                    | "timeout"
                    | "protocol_error"
                    | "transport_error"
                    | "transport_failure"
                    | "provider_failed"
                    | "upstream_error"
                    | "response.failed"
                    | "client_error"
            )
            || (success_http && matches!(stream, "completed" | "success" | "response.completed"))
            || matches!(
                self.evidence.outcome.as_deref(),
                Some("timeout" | "internal_error" | "upstream_error")
            )
            || ((400..600).contains(&http) && !ambiguous_http)
            || self.error_kind.as_deref() == Some("concurrency_limited");
        let reported_success = self.route_type == "direct"
            && success_http
            && !self.stream_started
            && self.status == "success"
            && (stream.is_empty() || stream == "completed")
            && self.usage_state.is_some()
            && self.usage_state.as_deref() != Some("pending");
        if definite || reported_success {
            if self.evidence.outcome.is_some() {
                return 4;
            }
            return if self.usage_state.is_some() && self.route_type == "direct" {
                3
            } else {
                2
            };
        }
        if self.evidence.outcome.is_some() {
            return 1;
        }
        if self.status == "pending"
            || self.usage_state.as_deref() == Some("pending")
            || (self.usage_state.is_none()
                && stream.is_empty()
                && self.http_status.is_some_and(|c| c < 400))
        {
            return 0;
        }
        1
    }
}

#[derive(Debug, Deserialize)]
pub struct MetricsRangeQuery {
    pub share: Option<String>,
    pub model: Option<String>,
    pub domain: Option<String>,
    pub end: Option<i64>,
    pub incident: Option<String>,
    pub range: Option<String>,
    pub step: Option<String>,
    #[serde(rename = "groupBy")]
    pub group_by: Option<String>,
    pub by: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionStatus {
    pub pending: u64,
    pub oldest_pending_at: Option<i64>,
    pub proxy_queue: usize,
    pub proxy_dropped: u64,
    pub backfilling: bool,
    pub failures: u64,
    pub consecutive_failures: u64,
    pub last_success_at: Option<i64>,
    pub last_write_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCoverage {
    pub confirmed: u64,
    pub pending: u64,
    pub estimated: u64,
    pub missing: u64,
    pub unknown: u64,
    pub total_tokens: Option<u64>,
    pub breakdown: u64,
}

impl HostMetricsStatus {
    pub fn busiest_disk(&self) -> Option<&DiskUsage> {
        self.disks
            .iter()
            .filter(|d| d.total_bytes > 0)
            .max_by(|a, b| {
                (a.used_bytes as u128 * b.total_bytes as u128)
                    .cmp(&(b.used_bytes as u128 * a.total_bytes as u128))
            })
    }
}

impl ProjectionStatus {
    /// A successful poll with no work is healthy. Writes only occur with traffic.
    pub fn is_current(&self, now: i64) -> bool {
        self.consecutive_failures == 0
            && self
                .last_success_at
                .is_some_and(|ts| now.saturating_sub(ts) <= 30)
            && !self
                .oldest_pending_at
                .is_some_and(|ts| now.saturating_sub(ts) > 30)
    }
}
