use crate::model_route_traffic::ModelRouteTrafficProgress;
use crate::route_answers::{LARGE_BODY, RouteAnswer};
use crate::token_market::usage_check;
pub(crate) mod base_path;
pub(crate) mod client_connection;
pub(crate) mod limit_reply;
pub(crate) mod model_list;
use model_list::ModelList;
pub(crate) mod long_answer;
mod overflow;
mod overloaded;
mod recovery;
mod refusals;
mod repeated_wait;
pub(crate) use refusals::{Language, LimitCache};
pub(crate) mod responses_trace;
mod responses_ws;
pub(crate) mod tool_refusal;
pub(crate) use overflow::restarting;
pub(crate) use responses_ws::requested as responses_upgrade;
pub(crate) mod share_queue;
use crate::share_daily::concurrency::{Admission as ShareAdmission, Grant as DailyGrant};

#[derive(Clone)]
struct UnifiedIdentity {
    hash: String,
    actor: UserApiTokenPrincipal,
}

pub(crate) mod client_lifecycle;
pub(crate) mod diagnostic;
pub(crate) mod image_previews;
mod web_capacity;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::{Stream, StreamExt};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::net::SocketAddr;
use std::sync::{
    Arc, Mutex as StdMutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify, RwLock, mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use uuid::Uuid;
pub use web_capacity::LaneMetrics;
use web_capacity::Permit as WebPermit;

use crate::ServerState;
use crate::config::{Config, ProxyStreamConfig};
use crate::error::AppError;
use crate::key_errors::{KeyError, KeyLookup, KeySite};
use crate::metrics::models::LlmRequestMetric;
use crate::metrics::{MetricsPermit, MetricsRegistry};
use crate::proxy_request_body::{BodyBudget, BodyContext, BodyFailure};
use crate::proxy_stream::{
    MAX_PROXY_IMAGE_STREAM_EVENT_BYTES, ProxyStreamDetector, ProxyStreamFailure,
    ProxyStreamParseError, ProxyStreamProtocol, StreamOutput,
};
use crate::recent_traffic::RecentTraffic;
use crate::router_log::log_path;
use crate::store::{
    AppStore, IMAGE_GENERATION_REQUEST_LOG_RETAIN_PER_SHARE, NewImageGenerationRequestLog,
    NewShareRequestErrorSnapshot, RouteCandidate, ShareForTest, UserApiTokenPrincipal,
    UserModelRouteResolution, image_result_path, truncate_error_snapshot_body,
};

const TUNNEL_BODY_HEADER: &str = "x-tokenswitch-internal-tunnel-body";
const HEALTH_PROBE_FAILURE_CACHE_TTL: Duration = Duration::from_secs(2);
const CLIENT_WEB_USER_EMAIL_HEADER: &str = "x-tokenswitch-web-user-email";
const CLIENT_WEB_ROLE_HEADER: &str = "x-tokenswitch-web-role";
const CLIENT_WEB_INSTALLATION_ID_HEADER: &str = "x-tokenswitch-installation-id";
const CLIENT_WEB_SUBDOMAIN_HEADER: &str = "x-tokenswitch-client-tunnel-subdomain";
const SHARE_USER_COUNTRY_HEADER: &str = "X-TokenSwitch-User-Country";
const SHARE_USER_COUNTRY_ISO3_HEADER: &str = "X-TokenSwitch-User-Country-Iso3";
const SHARE_DATA_SOURCE_HEADER: &str = "X-TokenSwitch-Data-Source";
const IMAGE_JOB_MAX_RUNNING_PER_SHARE: usize = 1;
const MAX_PROXY_ERROR_RESPONSE_BODY_BYTES: usize = 1024 * 1024;
const SHARE_REQUEST_ERROR_SNAPSHOT_BODY_LIMIT_BYTES: usize =
    crate::store::SHARE_REQUEST_ERROR_SNAPSHOT_BODY_LIMIT_BYTES;
const ROUTE_DRAIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const ROUTE_RECONNECT_WAIT_TIMEOUT: Duration = Duration::from_secs(3);
const ROUTE_RECONNECT_MAX_WAITERS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RouteKind {
    Share,
    ClientWeb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InferenceSurface {
    OpenAi,
    Anthropic,
    Gemini,
}

impl InferenceSurface {
    fn from_app(app: &str) -> Self {
        match app {
            "claude" => Self::Anthropic,
            "gemini" => Self::Gemini,
            _ => Self::OpenAi,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RouteShutdown {
    tx: watch::Sender<bool>,
}

impl RouteShutdown {
    pub(crate) fn new() -> (Self, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        (Self { tx }, rx)
    }

    pub(crate) fn shutdown(&self) {
        let _ = self.tx.send(true);
    }
}

/// Per-subdomain routing info.
#[derive(Debug, Clone)]
pub(crate) struct RouteEntry {
    backend: String,
    route_kind: RouteKind,
    share_id: Option<String>,
    share_name: Option<String>,
    subdomain: String,
    installation_id: Option<String>,
    connection_id: Option<String>,
    is_free_share: bool,
    parallel_limit: i64,
    shutdown: Option<RouteShutdown>,
    generation: u64,
    rotation_id: String,
    transport: Arc<RouteTransportState>,
    web: Option<Arc<web_capacity::Target>>,
}

#[derive(Debug, Default)]
struct RouteTransportState {
    // Learned only on this physical tunnel, never copied on lease rotation.
    tunnel_zstd: AtomicBool,
    responses_session: AtomicBool,
    inflight: AtomicUsize,
    idle: Notify,
    successful_probes: AtomicUsize,
    pending_probes: crate::share_route_probe::Pending,
}

#[derive(Debug)]
struct RouteInflightGuard {
    transport: Arc<RouteTransportState>,
}

/// Direct control RPCs must drain with the transport, including legacy clients.
pub(crate) struct WebControlGuard {
    _slot: Option<WebPermit>,
    _route: RouteInflightGuard,
}

impl Drop for RouteInflightGuard {
    fn drop(&mut self) {
        if self.transport.inflight.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.transport.idle.notify_waiters();
        }
    }
}

#[derive(Debug)]
struct LogicalRoute {
    active: Option<RouteEntry>,
    candidates: BTreeMap<u64, RouteEntry>,
    draining: BTreeMap<u64, RouteEntry>,
    state_since: DateTime<Utc>,
    reconnecting_since: Instant,
    transition: Arc<RouteTransition>,
}

impl Default for LogicalRoute {
    fn default() -> Self {
        Self {
            active: None,
            candidates: BTreeMap::new(),
            draining: BTreeMap::new(),
            state_since: Utc::now(),
            reconnecting_since: Instant::now(),
            transition: Arc::new(RouteTransition::default()),
        }
    }
}

impl LogicalRoute {
    fn mark_active(&mut self, was_active: bool) {
        if !was_active {
            self.state_since = Utc::now();
        }
        self.transition.notify();
    }

    fn mark_reconnecting(&mut self) {
        self.state_since = Utc::now();
        self.reconnecting_since = Instant::now();
        self.transition.notify();
    }

    fn availability(&self, reconnect_grace: Duration) -> RouteAvailabilitySnapshot {
        if self.active.is_some() {
            return RouteAvailabilitySnapshot {
                state: RouteAvailability::Active,
                since: self.state_since,
            };
        }
        if self.reconnecting_since.elapsed() < reconnect_grace {
            return RouteAvailabilitySnapshot {
                state: RouteAvailability::Reconnecting,
                since: self.state_since,
            };
        }
        let grace = chrono::Duration::from_std(reconnect_grace).unwrap_or(chrono::Duration::MAX);
        RouteAvailabilitySnapshot {
            state: RouteAvailability::Offline,
            since: self
                .state_since
                .checked_add_signed(grace)
                .unwrap_or(self.state_since),
        }
    }
}

#[derive(Debug)]
struct RouteTransition {
    revision: watch::Sender<u64>,
    waiters: AtomicUsize,
}

impl Default for RouteTransition {
    fn default() -> Self {
        let (revision, _) = watch::channel(0);
        Self {
            revision,
            waiters: AtomicUsize::new(0),
        }
    }
}

impl RouteTransition {
    fn notify(&self) {
        self.revision.send_modify(|revision| {
            *revision = revision.wrapping_add(1);
        });
    }

    fn try_acquire_waiter(self: &Arc<Self>) -> Option<RouteWaiterGuard> {
        let mut current = self.waiters.load(Ordering::Acquire);
        loop {
            if current >= ROUTE_RECONNECT_MAX_WAITERS {
                return None;
            }
            match self.waiters.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(RouteWaiterGuard {
                        transition: self.clone(),
                    });
                }
                Err(actual) => current = actual,
            }
        }
    }
}

#[derive(Debug)]
struct RouteWaiterGuard {
    transition: Arc<RouteTransition>,
}

impl Drop for RouteWaiterGuard {
    fn drop(&mut self) {
        self.transition.waiters.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug)]
enum RouteLookup {
    Unknown,
    Reconnecting,
    Active(RouteEntry, RouteInflightGuard),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RouteAvailability {
    Active,
    Reconnecting,
    Offline,
}

impl RouteAvailability {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Reconnecting => "reconnecting",
            Self::Offline => "offline",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RouteAvailabilitySnapshot {
    pub state: RouteAvailability,
    pub since: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RouteGenerationError {
    #[error("route generation {generation} is stale; active generation is {active_generation}")]
    StaleGeneration {
        generation: u64,
        active_generation: u64,
    },
    #[error("route generation {generation} is already registered by another connection")]
    GenerationConflict { generation: u64 },
    #[error("route candidate generation {generation} is not ready")]
    CandidateNotReady { generation: u64 },
    #[error("route candidate identity does not match the activation request")]
    CandidateIdentityMismatch,
    #[error("route generation changed: expected {expected_generation}, active {active_generation}")]
    CompareAndSwapConflict {
        expected_generation: u64,
        active_generation: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProxyRouteState {
    pub active_generation: Option<u64>,
    pub active_connection_id: Option<String>,
    pub candidate_generations: Vec<u64>,
    pub draining_generations: Vec<u64>,
}

#[derive(Debug, Clone)]
struct PendingRouteEntry {
    expires_at: Instant,
}

impl RouteEntry {
    #[allow(clippy::too_many_arguments)]
    fn new(
        web_registry: &web_capacity::Registry,
        backend: String,
        route_kind: RouteKind,
        share_id: Option<String>,
        share_name: Option<String>,
        subdomain: String,
        installation_id: Option<String>,
        connection_id: Option<String>,
        is_free_share: bool,
        parallel_limit: i64,
        shutdown: Option<RouteShutdown>,
        generation: u64,
        rotation_id: String,
    ) -> Self {
        let web = installation_id
            .as_deref()
            .filter(|_| route_kind == RouteKind::ClientWeb)
            .map(|id| web_registry.target(id));
        Self {
            web,
            backend,
            route_kind,
            share_id,
            share_name,
            subdomain,
            installation_id,
            connection_id,
            is_free_share,
            parallel_limit,
            shutdown,
            generation,
            rotation_id,
            transport: Arc::new(RouteTransportState::default()),
        }
    }

    /// Only called for authenticated health GETs on this exact SSH lease.
    pub(crate) fn observe_tunnel_encoding(&self, headers: &HeaderMap) {
        if !self.is_share() {
            return;
        }
        let mut advertised = headers
            .get_all(crate::ingress_context::WS_CAPABILITY)
            .iter();
        self.transport.responses_session.store(
            advertised.next().is_some_and(|v| v == "v1") && advertised.next().is_none(),
            Ordering::Release,
        );
        let mut values = headers.get_all(TUNNEL_BODY_HEADER).iter();
        let supported =
            values.next().is_some_and(|value| value == "zstd-v1") && values.next().is_none();
        self.transport
            .tunnel_zstd
            .store(supported, Ordering::Relaxed);
    }

    pub(crate) fn observe_web_capacity(&self, headers: &HeaderMap) {
        if let Some(target) = &self.web {
            target.observe(headers);
            self.record_probe_success();
        }
    }

    pub(crate) fn record_probe_success(&self) {
        self.transport
            .successful_probes
            .fetch_add(1, Ordering::Release);
    }

    pub(crate) fn begin_web_recheck(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        self.web.as_ref()?.recheck()
    }

    pub(crate) fn probe_revision(&self) -> usize {
        self.transport.successful_probes.load(Ordering::Acquire)
    }

    // Scoped to this transport. A replacement never inherits a pending failure.
    pub(crate) fn pending_probes(&self) -> &crate::share_route_probe::Pending {
        &self.transport.pending_probes
    }

    pub(crate) async fn web_probe_slot(
        &self,
        candidate: bool,
    ) -> Result<Option<WebPermit>, AppError> {
        self.web_slot(web_capacity::Kind::Probe, candidate, 0).await
    }

    async fn web_slot(
        &self,
        kind: web_capacity::Kind,
        priority: bool,
        metadata: u32,
    ) -> Result<Option<WebPermit>, AppError> {
        let Some(target) = &self.web else {
            return Ok(None);
        };
        target
            .acquire(kind, priority, metadata)
            .await
            .map_err(|()| {
                debug!(
                    ?kind,
                    generation = self.generation,
                    "Client Web request rejected before forwarding"
                );
                AppError::Coded {
                    status: StatusCode::TOO_MANY_REQUESTS,
                    code: "client_web_busy",
                    message: "Client Web capacity reached".into(),
                    details: serde_json::json!({"retryAfterSeconds":1}),
                }
            })
    }

    fn acquire(&self) -> RouteInflightGuard {
        self.transport.inflight.fetch_add(1, Ordering::AcqRel);
        RouteInflightGuard {
            transport: self.transport.clone(),
        }
    }

    pub(crate) fn is_client_web(&self) -> bool {
        self.route_kind == RouteKind::ClientWeb
    }

    pub(crate) fn is_share(&self) -> bool {
        self.route_kind == RouteKind::Share
    }

    pub(crate) fn share_id(&self) -> Option<&str> {
        self.share_id.as_deref()
    }

    pub(crate) fn subdomain(&self) -> &str {
        &self.subdomain
    }

    pub(crate) fn connection_id(&self) -> Option<&str> {
        self.connection_id.as_deref()
    }

    pub(crate) fn installation_id(&self) -> Option<&str> {
        self.installation_id.as_deref()
    }

    /// Local `host:port` the server proxies into to reach this installation's
    /// tunnelled HTTP server. Used by the control-plane RPC client to call the
    /// client's `/_ctl/*` API over the same reverse SSH forward.
    pub(crate) fn route_target(&self) -> &str {
        &self.backend
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn rotation_id(&self) -> &str {
        &self.rotation_id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConcurrencyLimitExceeded {
    current: usize,
    limit: usize,
}

#[derive(Debug)]
struct ShareConcurrencyPermit {
    registry: Arc<ShareRequestRegistry>,
    lease_id: String,
    started_at: Instant,
    cancellation: CancellationToken,
    watchdog_timeout: Arc<AtomicBool>,
}

impl Drop for ShareConcurrencyPermit {
    fn drop(&mut self) {
        self.release_registry_lease();
    }
}

impl ShareConcurrencyPermit {
    fn text_stream(&self) {
        if let Some(entry) = self.registry.lock().running.get_mut(&self.lease_id) {
            entry.text_stream = true;
        }
    }

    fn persistent_reasoning(&self, enabled: bool) {
        let mut requests = self.registry.lock();
        if let Some(entry) = requests.running.get_mut(&self.lease_id) {
            entry.persistent_reasoning = enabled;
        }
    }

    fn release_registry_lease(&self) -> bool {
        self.registry.release_lease(&self.lease_id).is_some()
    }

    fn register_keyed_permit(&self, permit: &KeyedConcurrencyPermit) {
        self.registry
            .attach_keyed_release(&self.lease_id, permit.release_handle());
    }

    fn mark_response_headers_received(&self) {
        self.registry
            .set_phase(&self.lease_id, ShareRequestPhase::AwaitingFirstEvent);
    }

    fn record_progress(&self) {
        self.registry.record_progress(&self.lease_id);
    }

    fn cancellation_token(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    fn hard_deadline(&self, max_lifetime: Duration) -> tokio::time::Instant {
        tokio::time::Instant::from_std(self.started_at + max_lifetime)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShareRequestPhase {
    AwaitingResponseHeaders,
    AwaitingFirstEvent,
    Streaming,
}

impl ShareRequestPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::AwaitingResponseHeaders => "awaiting_response_headers",
            Self::AwaitingFirstEvent => "awaiting_first_event",
            Self::Streaming => "streaming",
        }
    }
}

#[derive(Debug, Clone)]
struct ShareRequestEntry {
    request_id: String,
    share_id: String,
    app: Option<String>,
    user_email: Option<String>,
    started_at: Instant,
    phase: ShareRequestPhase,
    phase_started_at: Instant,
    last_progress_at: Instant,
    cancellation: CancellationToken,
    watchdog_timeout: Arc<AtomicBool>,
    persistent_reasoning: bool,
    text_stream: bool,
    keyed_releases: Vec<KeyedConcurrencyRelease>,
}

#[derive(Debug, Default)]
struct ShareRequestRegistry {
    requests: StdMutex<share_queue::State>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ShareRequestRegistrySnapshot {
    pub active_requests: usize,
    pub oldest_inflight_age_secs: u64,
    pub oldest_progress_age_secs: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReleasedShareRequest {
    pub lease_id: String,
    pub request_id: String,
    pub share_id: String,
    pub app: Option<String>,
    pub user_email: Option<String>,
    pub phase: String,
    pub age_secs: u64,
    pub progress_age_secs: u64,
    pub reason: String,
}

impl ShareRequestRegistry {
    fn lock(&self) -> std::sync::MutexGuard<'_, share_queue::State> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn try_acquire(
        self: &Arc<Self>,
        request_id: &str,
        share_id: &str,
        app: Option<&str>,
        parallel_limit: i64,
        user_email: Option<&str>,
        attempt: Option<&mut share_queue::Attempt<'_>>,
    ) -> Result<ShareConcurrencyPermit, ConcurrencyLimitExceeded> {
        let app = app
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .filter(|value| matches!(value.as_str(), "claude" | "codex" | "gemini"));
        let user_email = user_email
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_ascii_lowercase);
        let mut requests = self.lock();
        requests.admit(share_id, parallel_limit, attempt)?;
        let now = Instant::now();
        let lease_id = format!("lease_{}", Uuid::new_v4().simple());
        let cancellation = CancellationToken::new();
        let watchdog_timeout = Arc::new(AtomicBool::new(false));
        requests.running.insert(
            lease_id.clone(),
            ShareRequestEntry {
                request_id: request_id.to_string(),
                share_id: share_id.to_string(),
                app,
                user_email,
                started_at: now,
                phase: ShareRequestPhase::AwaitingResponseHeaders,
                phase_started_at: now,
                last_progress_at: now,
                cancellation: cancellation.clone(),
                watchdog_timeout: watchdog_timeout.clone(),
                persistent_reasoning: false,
                text_stream: false,
                keyed_releases: Vec::new(),
            },
        );
        Ok(ShareConcurrencyPermit {
            registry: self.clone(),
            lease_id,
            started_at: now,
            cancellation,
            watchdog_timeout,
        })
    }

    fn release_lease(&self, lease_id: &str) -> Option<ShareRequestEntry> {
        let entry = self.lock().remove(lease_id);
        if let Some(entry) = entry.as_ref() {
            for release in &entry.keyed_releases {
                release.release();
            }
        }
        entry
    }

    fn attach_keyed_release(&self, lease_id: &str, release: KeyedConcurrencyRelease) {
        let attached = {
            let mut requests = self.lock();
            if let Some(entry) = requests.running.get_mut(lease_id) {
                entry.keyed_releases.push(release.clone());
                true
            } else {
                false
            }
        };
        if !attached {
            release.release();
        }
    }

    fn set_phase(&self, lease_id: &str, phase: ShareRequestPhase) {
        let now = Instant::now();
        if let Some(entry) = self.lock().running.get_mut(lease_id)
            && entry.phase != phase
        {
            entry.phase = phase;
            entry.phase_started_at = now;
        }
    }

    fn record_progress(&self, lease_id: &str) {
        let now = Instant::now();
        if let Some(entry) = self.lock().running.get_mut(lease_id) {
            if entry.phase != ShareRequestPhase::Streaming {
                entry.phase = ShareRequestPhase::Streaming;
                entry.phase_started_at = now;
            }
            entry.last_progress_at = now;
        }
    }

    fn force_release_matching(
        &self,
        request_id: Option<&str>,
        share_id: Option<&str>,
        reason: &str,
    ) -> Vec<ReleasedShareRequest> {
        let now = Instant::now();
        let removed = {
            let mut requests = self.lock();
            let lease_ids = requests
                .running
                .iter()
                .filter(|(_, entry)| {
                    request_id.is_some_and(|value| entry.request_id == value)
                        || share_id.is_some_and(|value| entry.share_id == value)
                })
                .map(|(lease_id, _)| lease_id.clone())
                .collect::<Vec<_>>();
            lease_ids
                .into_iter()
                .filter_map(|lease_id| requests.remove(&lease_id).map(|entry| (lease_id, entry)))
                .collect::<Vec<_>>()
        };
        removed
            .into_iter()
            .map(|(lease_id, entry)| {
                for release in &entry.keyed_releases {
                    release.release();
                }
                entry.cancellation.cancel();
                released_share_request(lease_id, entry, now, reason)
            })
            .collect()
    }

    fn release_stale(
        &self,
        config: &crate::config::ProxyStreamConfig,
    ) -> Vec<ReleasedShareRequest> {
        let now = Instant::now();
        let removed = {
            let mut requests = self.lock();
            requests.prune();
            let stale = requests
                .running
                .iter()
                .filter_map(|(lease_id, entry)| {
                    stale_share_request_reason(entry, config, now)
                        .map(|reason| (lease_id.clone(), reason))
                })
                .collect::<Vec<_>>();
            stale
                .into_iter()
                .filter_map(|(lease_id, reason)| {
                    requests.remove(&lease_id).map(|entry| {
                        entry.watchdog_timeout.store(true, Ordering::Release);
                        (lease_id, entry, reason)
                    })
                })
                .collect::<Vec<_>>()
        };
        removed
            .into_iter()
            .map(|(lease_id, entry, reason)| {
                for release in &entry.keyed_releases {
                    release.release();
                }
                entry.cancellation.cancel();
                released_share_request(lease_id, entry, now, reason)
            })
            .collect()
    }

    async fn inflight_by_share(&self) -> HashMap<String, usize> {
        let mut result = HashMap::new();
        let requests = self.lock();
        for entry in requests.running.values() {
            *result.entry(entry.share_id.clone()).or_default() += 1;
        }
        result
    }

    async fn inflight_by_share_app(&self) -> HashMap<String, BTreeMap<String, usize>> {
        let mut result = HashMap::<String, BTreeMap<String, usize>>::new();
        let requests = self.lock();
        for entry in requests.running.values() {
            if let Some(app) = entry.app.as_ref() {
                *result
                    .entry(entry.share_id.clone())
                    .or_default()
                    .entry(app.clone())
                    .or_default() += 1;
            }
        }
        result
    }

    async fn inflight_by_share_user(
        &self,
    ) -> HashMap<String, BTreeMap<String, BTreeMap<String, usize>>> {
        let mut result = HashMap::<String, BTreeMap<String, BTreeMap<String, usize>>>::new();
        let requests = self.lock();
        for entry in requests.running.values() {
            let Some(user_email) = entry.user_email.as_ref() else {
                continue;
            };
            *result
                .entry(entry.share_id.clone())
                .or_default()
                .entry(entry.app.clone().unwrap_or_else(|| "_".to_string()))
                .or_default()
                .entry(user_email.clone())
                .or_default() += 1;
        }
        result
    }

    async fn snapshot(&self) -> ShareRequestRegistrySnapshot {
        let now = Instant::now();
        let requests = self.lock();
        ShareRequestRegistrySnapshot {
            active_requests: requests.running.len(),
            oldest_inflight_age_secs: requests
                .running
                .values()
                .map(|entry| now.duration_since(entry.started_at).as_secs())
                .max()
                .unwrap_or_default(),
            oldest_progress_age_secs: requests
                .running
                .values()
                .map(|entry| now.duration_since(entry.last_progress_at).as_secs())
                .max()
                .unwrap_or_default(),
        }
    }
}

const OPENAI_PERSISTENT_HEADER: &str = "x-tokenswitch-openai-persistent";
const PERSISTENT_START: Duration = Duration::from_secs(600);
const PERSISTENT_IDLE: Duration = Duration::from_secs(900);

// Only provisional until the server confirms the validated wire request.
// Deserialize control fields only, skipping even very large input arrays.
fn persistent_request(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Control {
        model: String,
        reasoning: Reasoning,
        reasoning_effort: Option<serde::de::IgnoredAny>,
        multi_agent: Option<serde::de::IgnoredAny>,
        truncation: Option<serde::de::IgnoredAny>,
        tools: Vec<Tool>,
    }
    #[derive(serde::Deserialize)]
    struct Reasoning {
        experimental: Experimental,
        effort: Option<serde::de::IgnoredAny>,
    }
    #[derive(serde::Deserialize)]
    struct Experimental {
        persistent: Persistent,
    }
    #[derive(serde::Deserialize)]
    struct Persistent {
        deadline: String,
    }
    #[derive(serde::Deserialize)]
    struct Tool {
        r#type: String,
    }
    if !body.windows(10).any(|v| v == b"persistent") {
        return false;
    }
    let Ok(c) = serde_json::from_slice::<Control>(body) else {
        return false;
    };
    c.model == "gpt-6.3-astra"
        && c.reasoning.experimental.persistent.deadline == "24h"
        && c.reasoning.effort.is_none()
        && c.reasoning_effort.is_none()
        && c.truncation.is_none()
        && c.multi_agent.is_none()
        && c.tools.iter().any(|t| t.r#type == "clock")
        && !c.tools.iter().any(|t| t.r#type == "multi_agent")
}

// Codex may send compressed JSON. Use only the bounded inspection copy.
// A failed inspection never extends a timeout or changes the signed bytes.
async fn persistent_candidate_body(
    body: &Bytes,
    headers: &HeaderMap,
    context: &BodyContext,
    config: &ProxyStreamConfig,
    budget: &Arc<BodyBudget>,
) -> bool {
    let Ok(decoded) = context
        .decoded(
            body,
            headers,
            proxy_request_body_limit("/v1/responses", config),
            config,
            budget,
            "responses",
        )
        .await
    else {
        return false;
    };
    persistent_request(&decoded)
}

// Read the model before handing off the request body. Compressed requests
// share the same bounded decode cache as moderation and model selection.
fn responses_request_model<'a>(
    state: &'a ServerState,
    context: &'a BodyContext,
    headers: &'a HeaderMap,
    body: &'a Bytes,
    path: &'a str,
) -> futures_util::future::BoxFuture<'a, Option<String>> {
    Box::pin(async move {
        if body.is_empty()
            || ProxyStreamProtocol::from_path(path) != Some(ProxyStreamProtocol::OpenAiResponses)
        {
            return None;
        }
        if let Some(model) = context.inspected_model.get() {
            return model.clone();
        }
        let config = &state.config.proxy_stream;
        let decoded = context
            .decoded(
                body,
                headers,
                proxy_request_body_limit(path, config),
                config,
                &state.proxy.request_body_budget,
                "responses",
            )
            .await
            .ok()?;
        extract_user_model_request_model("codex", path, &decoded)
    })
}

fn stale_share_request_reason(
    entry: &ShareRequestEntry,
    config: &crate::config::ProxyStreamConfig,
    now: Instant,
) -> Option<&'static str> {
    if now.duration_since(entry.started_at) >= Duration::from_secs(config.max_request_lifetime_secs)
    {
        return Some("hard_lifetime_timeout");
    }
    let budget = |n, floor| {
        if entry.persistent_reasoning {
            Duration::from_secs(n).max(floor)
        } else {
            Duration::from_secs(n)
        }
    };
    let start = |secs| {
        let timeout = budget(secs, PERSISTENT_START);
        if entry.text_stream {
            timeout.max(long_answer::STREAM_START)
        } else {
            timeout
        }
    };
    let phase_age = now.duration_since(entry.phase_started_at);
    match entry.phase {
        ShareRequestPhase::AwaitingResponseHeaders
            if phase_age >= start(config.response_header_timeout_secs) =>
        {
            Some("response_header_timeout")
        }
        ShareRequestPhase::AwaitingFirstEvent
            if phase_age >= start(config.first_event_timeout_secs) =>
        {
            Some("first_event_timeout")
        }
        ShareRequestPhase::Streaming
            if now.duration_since(entry.last_progress_at)
                >= budget(config.idle_timeout_secs, PERSISTENT_IDLE) =>
        {
            Some("business_idle_timeout")
        }
        _ => None,
    }
}

fn released_share_request(
    lease_id: String,
    entry: ShareRequestEntry,
    now: Instant,
    reason: &str,
) -> ReleasedShareRequest {
    ReleasedShareRequest {
        lease_id,
        request_id: entry.request_id,
        share_id: entry.share_id,
        app: entry.app,
        user_email: entry.user_email,
        phase: entry.phase.as_str().to_string(),
        age_secs: now.duration_since(entry.started_at).as_secs(),
        progress_age_secs: now.duration_since(entry.last_progress_at).as_secs(),
        reason: reason.to_string(),
    }
}

#[derive(Debug, Default)]
struct KeyedConcurrencyLimiter {
    counters: StdMutex<HashMap<String, usize>>,
}

#[derive(Debug, Clone)]
struct KeyedConcurrencyRelease {
    limiter: Arc<KeyedConcurrencyLimiter>,
    key: String,
    released: Arc<AtomicBool>,
}

impl KeyedConcurrencyRelease {
    fn release(&self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut counters = self
            .limiter
            .counters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let should_remove = match counters.get_mut(&self.key) {
            Some(inflight) if *inflight > 1 => {
                *inflight -= 1;
                false
            }
            Some(_) => true,
            None => false,
        };
        if should_remove {
            counters.remove(&self.key);
        }
    }
}

#[derive(Debug)]
struct KeyedConcurrencyPermit {
    release: KeyedConcurrencyRelease,
}

impl KeyedConcurrencyPermit {
    fn release_handle(&self) -> KeyedConcurrencyRelease {
        self.release.clone()
    }
}

impl Drop for KeyedConcurrencyPermit {
    fn drop(&mut self) {
        self.release.release();
    }
}

/// Lifecycle guard that flips a recorded `RecentTraffic` event from
/// in-flight to completed when the proxy's response body stream ends. We
/// The async completion is spawned from `Drop` so the closure that owns the
/// guard never has to be `async`.
#[derive(Debug)]
struct RecentTrafficGuard {
    traffic: RecentTraffic,
    request_id: String,
    started: Instant,
    status_code: Option<u16>,
}

impl RecentTrafficGuard {
    fn new(traffic: RecentTraffic, request_id: String) -> Self {
        traffic.activity().begin();
        Self {
            traffic,
            request_id,
            started: Instant::now(),
            status_code: None,
        }
    }

    fn set_status(&mut self, status: StatusCode) {
        self.status_code = Some(status.as_u16());
    }
}

impl Drop for RecentTrafficGuard {
    fn drop(&mut self) {
        self.traffic.activity().end();
        let traffic = self.traffic.clone();
        let request_id = std::mem::take(&mut self.request_id);
        if request_id.is_empty() {
            return;
        }
        let status_code = self.status_code;
        let latency_ms = self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        tokio::spawn(async move {
            traffic
                .complete_with_result(&request_id, status_code, Some(latency_ms))
                .await;
        });
    }
}

#[derive(Clone)]
struct HealthEvidenceStore(AppStore);

impl std::fmt::Debug for HealthEvidenceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HealthEvidenceStore")
    }
}

/// Records a lightweight LLM metric row when a share API proxy request ends.
/// Server-side log sync may later enrich the same `request_id` with token usage.
#[derive(Debug)]
struct ShareLlmProxyMetricsGuard {
    metrics: Arc<MetricsRegistry>,
    /// A completed 2xx request is Share health evidence (`store::request_health`).
    health_store: HealthEvidenceStore,
    request_id: String,
    share_id: String,
    /// Set when a signed-in user called the Share directly.
    caller_email: Option<String>,
    count_service: bool,
    subdomain: String,
    app_type: Option<String>,
    requested_model: Option<String>,
    status: u16,
    error_kind: Option<String>,
    gateway_id: Option<String>,
    terminal: Option<&'static str>,
    attempt: Option<(String, u32)>,
    started_at: i64,
    watchdog_timeout: Option<Arc<AtomicBool>>,
    failure_code: Option<String>,
    started: Instant,
}

#[derive(Clone)]
struct ShareErrorSnapshotContext {
    history_scope: i64,
    store: AppStore,
    share_id: String,
    request_id: Option<String>,
    method: String,
    path: String,
    content_type: Option<String>,
    caller_email: Option<String>,
    status_code: u16,
    is_event_stream: bool,
    request_source: String,
}

impl std::fmt::Debug for ShareErrorSnapshotContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShareErrorSnapshotContext")
            .field("share_id", &self.share_id)
            .field("request_id", &self.request_id)
            .field("status_code", &self.status_code)
            .field("is_event_stream", &self.is_event_stream)
            .finish_non_exhaustive()
    }
}

impl ShareErrorSnapshotContext {
    fn should_capture(&self) -> bool {
        !(200..300).contains(&self.status_code)
    }
}

#[derive(Debug, Default)]
struct ProxyResponseLifecycle {
    answer: Option<Arc<RouteAnswer>>,
    comparison: Option<usage_check::ShareCount>,
    policy: Option<crate::request_moderation::feedback::Observer>,
    _web: Option<WebPermit>,
    _route: Option<RouteInflightGuard>,
    share: Option<ShareConcurrencyPermit>,
    _free_share_ip: Option<KeyedConcurrencyPermit>,
    _image: Option<KeyedConcurrencyPermit>,
    _recent_traffic: Option<RecentTrafficGuard>,
    _share_llm_metrics: Option<ShareLlmProxyMetricsGuard>,
    _metrics: Option<MetricsPermit>,
    error_snapshot: Option<ShareErrorSnapshotContext>,
}

impl ProxyResponseLifecycle {
    fn mark_response_headers_received(&self) {
        if let Some(permit) = self.share.as_ref() {
            permit.mark_response_headers_received();
        }
    }

    fn record_progress(&self) {
        if let Some(permit) = self.share.as_ref() {
            permit.record_progress();
        }
    }

    fn cancellation_token(&self) -> CancellationToken {
        self.share
            .as_ref()
            .map(ShareConcurrencyPermit::cancellation_token)
            .unwrap_or_default()
    }

    fn hard_deadline(&self, max_lifetime: Duration) -> tokio::time::Instant {
        self.share
            .as_ref()
            .map(|permit| permit.hard_deadline(max_lifetime))
            .unwrap_or_else(|| tokio::time::Instant::now() + max_lifetime)
    }
}

fn record_proxy_terminal(lifecycle: &mut Option<ProxyResponseLifecycle>, terminal: &'static str) {
    let Some(lifecycle) = lifecycle.as_mut() else {
        return;
    };
    if let Some(answer) = &lifecycle.answer {
        answer.record(terminal);
    }
    if let Some(guard) = &mut lifecycle._share_llm_metrics {
        // Keep the existing metrics and outage vocabulary.
        guard.terminal = Some(match terminal {
            "hard_lifetime" => "timeout",
            "missing_terminal" | "output_limit" => "incomplete",
            _ => terminal,
        });
    }
}

fn finish_proxy_response_lifecycle(lifecycle: &mut Option<ProxyResponseLifecycle>) -> bool {
    let owns_share_release = lifecycle.as_ref().is_some_and(|lifecycle| {
        lifecycle
            .share
            .as_ref()
            .is_none_or(ShareConcurrencyPermit::release_registry_lease)
    });
    drop(lifecycle.take());
    owns_share_release
}

impl Drop for ShareLlmProxyMetricsGuard {
    fn drop(&mut self) {
        let latency_ms = self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let ended_at = chrono::Utc::now().timestamp();
        self.metrics.llm_finished();
        let terminal = if self
            .watchdog_timeout
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            Some("timeout")
        } else {
            self.terminal
        };
        let success = self.status < 400 && matches!(terminal, None | Some("completed" | "success"));
        crate::share_daily::outage::observe(
            &self.share_id,
            self.caller_email.as_deref(),
            self.status,
            terminal,
            self.failure_code.as_deref(),
            self.count_service,
        );
        if success && (200..300).contains(&self.status) {
            let store = self.health_store.0.clone();
            let evidence = crate::store::request_health::RequestHealthEvidence {
                share_id: self.share_id.clone(),
                at: ended_at,
                request_id: self.request_id.clone(),
                app_type: self.app_type.clone(),
                model: None,
                source: crate::store::request_health::RequestHealthSource::RouterProxy,
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    store.record_share_request_health(evidence).await;
                });
            }
        }
        self.metrics.record_llm_request(LlmRequestMetric {
            evidence: crate::metrics::models::ServiceEvidence {
                ended_at: Some(ended_at),
                proxy_cause: terminal
                    .filter(|s| {
                        matches!(
                            *s,
                            "timeout"
                                | "protocol_error"
                                | "transport_error"
                                | "upstream_error"
                                | "client_error"
                                | "client_cancelled"
                        )
                    })
                    .map(str::to_owned),
                failure_kind: self.failure_code.clone(),
                attempt_group: self.attempt.as_ref().map(|a| a.0.clone()),
                attempt_number: self.attempt.as_ref().map(|a| a.1),
                ..Default::default()
            },
            timestamp: self.started_at,
            request_id: Some(self.request_id.clone()),
            route_type: if self.gateway_id.is_some() {
                "gateway"
            } else {
                "direct"
            }
            .into(),
            gateway_id: self.gateway_id.clone(),
            share_id: Some(self.share_id.clone()),
            subdomain: Some(self.subdomain.clone()),
            app_type: self.app_type.clone(),
            provider: None,
            requested_model: self.requested_model.take(),
            actual_model: None,
            status: if success {
                "success".into()
            } else {
                "error".into()
            },
            error_kind: self.error_kind.clone(),
            http_status: Some(self.status),
            latency_ms: Some(latency_ms),
            ttft_ms: None,
            stream_started: false,
            stream_completed: false,
            usage_state: None,
            stream_status: terminal.map(str::to_string),
            usage_revision: 0,
            input_tokens: None,
            output_tokens: None,
            total_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            estimated_cost_usd: None,
        });
    }
}

fn share_llm_proxy_metrics_guard(
    state: &ServerState,
    route: &RouteEntry,
    request_id: Option<&str>,
    app_type: Option<String>,
    gateway_id: Option<String>,
    inference: bool,
    permit: Option<&ShareConcurrencyPermit>,
) -> Option<ShareLlmProxyMetricsGuard> {
    if !inference {
        return None;
    }
    let request_id = request_id.filter(|id| !id.is_empty())?.to_owned();
    let share_id = route.share_id.clone()?;
    state.metrics.llm_started();
    Some(ShareLlmProxyMetricsGuard {
        metrics: state.metrics.clone(),
        health_store: HealthEvidenceStore(state.store.clone()),
        request_id,
        share_id,
        caller_email: None,
        count_service: false,
        subdomain: route.subdomain.clone(),
        app_type,
        requested_model: None,
        gateway_id,
        attempt: None,
        started_at: chrono::Utc::now().timestamp(),
        status: 499,
        error_kind: None,
        terminal: Some("client_cancelled"),
        watchdog_timeout: permit.map(|permit| permit.watchdog_timeout.clone()),
        failure_code: None,
        started: Instant::now(),
    })
}

impl ShareLlmProxyMetricsGuard {
    fn capture_model(
        &mut self,
        stream_model: Option<&str>,
        context: &BodyContext,
        headers: &HeaderMap,
        body: &Bytes,
        path: &str,
    ) {
        use std::borrow::Cow;

        if !self.metrics.enabled() {
            return;
        }
        // A previous miss is final, including a Responses request with no stream model.
        let model = if let Some(name) = stream_model {
            Some(Cow::Borrowed(name))
        } else if let Some(inspected) = context.inspected_model.get() {
            inspected.as_deref().map(Cow::Borrowed)
        } else if self.app_type.as_deref() == Some("gemini") {
            extract_user_model_request_model("gemini", path, &[]).map(Cow::Owned)
        } else if self.app_type.is_some()
            && ProxyStreamProtocol::from_path(path) != Some(ProxyStreamProtocol::OpenAiResponses)
        {
            context
                .available_body(body, headers)
                .and_then(crate::proxy_request_body::metric_model)
                .map(Cow::Owned)
        } else {
            None
        };
        self.requested_model = model
            .filter(|name| crate::metrics::alert_label(name).is_some())
            .map(Cow::into_owned);
    }

    fn response_headers(&mut self, status: StatusCode, headers: &HeaderMap) {
        self.status = status.as_u16();
        self.error_kind = llm_error_kind(status, headers);
        self.failure_code = share_error_code(status, headers).map(str::to_owned);
        self.terminal = None;
    }
}

fn provider_rejected_model_before_upstream(status: StatusCode, headers: &HeaderMap) -> bool {
    status == StatusCode::FORBIDDEN
        && share_error_code(status, headers) == Some("provider_requested_model_filtered")
        && headers
            .get("x-tokenswitch-error-scope")
            .is_some_and(|v| v == "provider")
        && headers
            .get("x-tokenswitch-upstream-sent")
            .is_some_and(|v| v == "0")
}

fn share_error_code(status: StatusCode, headers: &HeaderMap) -> Option<&str> {
    let code = headers
        .get("x-tokenswitch-error-code")?
        .to_str()
        .ok()
        .filter(|s| s.len() <= 96 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))?;
    if crate::models::is_devin_request_rejection(code)
        && !(matches!(status, StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN)
            && headers
                .get("x-tokenswitch-error-scope")
                .is_some_and(|scope| scope == "request"))
    {
        return None;
    }
    Some(code)
}

fn llm_error_kind(status: StatusCode, headers: &HeaderMap) -> Option<String> {
    let error_code = headers
        .get("x-tokenswitch-error-code")
        .and_then(|value| value.to_str().ok())
        .map(str::trim);
    if let Some(kind) =
        crate::metrics::models::devin_error_kind(status.as_u16(), share_error_code(status, headers))
    {
        return Some(kind.into());
    }
    if error_code.is_some_and(|code| {
        matches!(
            code,
            "tokenswitch_user_concurrency_limit_exceeded"
                | "tokenswitch_share_concurrency_limit_exceeded"
                | "tokenswitch_provider_account_concurrency_limit_exceeded"
                | "tokenswitch_free_share_ip_concurrency_limit_exceeded"
                | "tokenswitch_image_concurrency_limit_exceeded"
        )
    }) {
        return Some("concurrency_limited".into());
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Some("rate_limited".into());
    }
    if status.is_success() {
        None
    } else {
        Some("upstream_error".into())
    }
}

impl KeyedConcurrencyLimiter {
    #[cfg(test)]
    async fn snapshot(&self) -> HashMap<String, usize> {
        self.counters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Increment the in-flight counter for this key. Returns `None` when a
    /// non-negative `parallel_limit` has been reached (caller should reject the
    /// request). A negative `parallel_limit` means unlimited — we still track
    /// the in-flight count so it can be surfaced in the dashboard.
    async fn try_acquire(
        self: &Arc<Self>,
        key: &str,
        parallel_limit: i64,
    ) -> Result<KeyedConcurrencyPermit, ConcurrencyLimitExceeded> {
        let mut counters = self
            .counters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let inflight = counters.entry(key.to_string()).or_insert(0);
        if parallel_limit >= 0 {
            let limit = parallel_limit as usize;
            if *inflight >= limit {
                return Err(ConcurrencyLimitExceeded {
                    current: *inflight,
                    limit,
                });
            }
        }
        *inflight += 1;
        Ok(KeyedConcurrencyPermit {
            release: KeyedConcurrencyRelease {
                limiter: self.clone(),
                key: key.to_string(),
                released: Arc::new(AtomicBool::new(false)),
            },
        })
    }
}

#[derive(Debug, Default)]
pub struct ProxyRegistry {
    diagnostics: diagnostic::Registry,
    pub(crate) image_previews: Arc<image_previews::Sessions>,
    web_registry: web_capacity::Registry,
    request_body_budget: Arc<BodyBudget>,
    repeated_wait: repeated_wait::Registry,
    routes: Arc<RwLock<HashMap<String, LogicalRoute>>>,
    pending_routes: RwLock<HashMap<String, PendingRouteEntry>>,
    health_probe_failures: Mutex<HashMap<String, Instant>>,
    client_requests: StdMutex<HashMap<String, i64>>,
    share_requests: Arc<ShareRequestRegistry>,
    responses_ws_limiter: Arc<KeyedConcurrencyLimiter>,
    responses_traces: responses_trace::Traces,
    free_share_ip_limiter: Arc<KeyedConcurrencyLimiter>,
    image_limiter: Arc<KeyedConcurrencyLimiter>,
}

#[derive(Debug, Clone, Copy)]
pub struct ProxyRegistryCounts {
    pub active_routes: usize,
    pub pending_routes: usize,
    pub health_probe_failure_cache: usize,
}

impl ProxyRegistry {
    pub(crate) fn web_metrics(&self) -> [LaneMetrics; 4] {
        self.web_registry.snapshot()
    }

    pub(crate) fn request_body_metrics(&self) -> crate::proxy_request_body::BodyMetrics {
        self.request_body_budget.snapshot()
    }

    pub(crate) fn configure_request_body_budget(&self, config: &ProxyStreamConfig) {
        self.request_body_budget
            .configure(config.request_memory_budget_bytes());
    }

    pub async fn set_route(
        &self,
        subdomain: String,
        backend: String,
        connection_id: Option<String>,
        share_id: Option<String>,
        share_name: Option<String>,
        is_free_share: bool,
        parallel_limit: i64,
        shutdown: Option<RouteShutdown>,
    ) {
        let route_kind = if share_id.is_some() {
            RouteKind::Share
        } else {
            // `set_route` is retained for compatibility with older local
            // callers; a route without a Share descriptor is a client-web
            // route, never a retired Market route.
            RouteKind::ClientWeb
        };
        self.set_route_with_kind(
            subdomain,
            backend,
            route_kind,
            None,
            connection_id,
            share_id,
            share_name,
            is_free_share,
            parallel_limit,
            shutdown,
        )
        .await;
    }

    pub(crate) async fn set_route_with_kind(
        &self,
        subdomain: String,
        backend: String,
        route_kind: RouteKind,
        installation_id: Option<String>,
        connection_id: Option<String>,
        share_id: Option<String>,
        share_name: Option<String>,
        is_free_share: bool,
        parallel_limit: i64,
        shutdown: Option<RouteShutdown>,
    ) {
        self.pending_routes.write().await.remove(&subdomain);
        let rotation_id = connection_id
            .clone()
            .unwrap_or_else(|| format!("legacy:{}", Uuid::new_v4()));
        let (subdomain, old_route) = {
            let mut routes = self.routes.write().await;
            let slot = routes.entry(subdomain.clone()).or_default();
            let generation = slot
                .active
                .iter()
                .map(|route| route.generation)
                .chain(slot.candidates.keys().copied())
                .chain(slot.draining.keys().copied())
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            let route = RouteEntry::new(
                &self.web_registry,
                backend,
                route_kind,
                share_id,
                share_name,
                subdomain.clone(),
                installation_id,
                connection_id,
                is_free_share,
                parallel_limit,
                shutdown,
                generation,
                rotation_id,
            );
            let was_active = slot.active.is_some();
            let old_route = slot.active.replace(route);
            if let Some(old_route) = old_route.as_ref() {
                slot.draining
                    .insert(old_route.generation, old_route.clone());
            }
            slot.mark_active(was_active);
            (subdomain, old_route)
        };
        if let Some(old_route) = old_route {
            self.schedule_route_drain(subdomain, old_route);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn register_candidate_with_kind(
        &self,
        subdomain: String,
        backend: String,
        route_kind: RouteKind,
        installation_id: Option<String>,
        connection_id: Option<String>,
        share_id: Option<String>,
        share_name: Option<String>,
        is_free_share: bool,
        parallel_limit: i64,
        shutdown: Option<RouteShutdown>,
        generation: u64,
        rotation_id: String,
    ) -> Result<(), RouteGenerationError> {
        let mut routes = self.routes.write().await;
        let slot = routes.entry(subdomain.clone()).or_default();
        let active_generation = slot
            .active
            .as_ref()
            .map(|route| route.generation)
            .unwrap_or(0);
        if generation <= active_generation {
            return Err(RouteGenerationError::StaleGeneration {
                generation,
                active_generation,
            });
        }
        if slot.candidates.contains_key(&generation) {
            return Err(RouteGenerationError::GenerationConflict { generation });
        }
        slot.candidates.insert(
            generation,
            RouteEntry::new(
                &self.web_registry,
                backend,
                route_kind,
                share_id,
                share_name,
                subdomain,
                installation_id,
                connection_id,
                is_free_share,
                parallel_limit,
                shutdown,
                generation,
                rotation_id,
            ),
        );
        Ok(())
    }

    pub(crate) async fn promote_candidate(
        &self,
        subdomain: &str,
        connection_id: &str,
        rotation_id: &str,
        generation: u64,
        expected_generation: u64,
    ) -> Result<ProxyRouteState, RouteGenerationError> {
        let (old_route, stale_candidates, state) = {
            let mut routes = self.routes.write().await;
            let slot = routes.entry(subdomain.to_string()).or_default();
            let active_generation = slot
                .active
                .as_ref()
                .map(|route| route.generation)
                .unwrap_or(0);

            if let Some(active) = slot.active.as_ref() {
                if active.generation == generation
                    && active.connection_id() == Some(connection_id)
                    && active.rotation_id == rotation_id
                {
                    return Ok(proxy_route_state(slot));
                }
            }
            let recovering_persisted_head = active_generation == 0 && expected_generation > 0;
            if active_generation != expected_generation && !recovering_persisted_head {
                return Err(RouteGenerationError::CompareAndSwapConflict {
                    expected_generation,
                    active_generation,
                });
            }

            let candidate = slot
                .candidates
                .remove(&generation)
                .ok_or(RouteGenerationError::CandidateNotReady { generation })?;
            if candidate.connection_id() != Some(connection_id)
                || candidate.rotation_id != rotation_id
            {
                slot.candidates.insert(generation, candidate);
                return Err(RouteGenerationError::CandidateIdentityMismatch);
            }
            if generation <= active_generation {
                slot.candidates.insert(generation, candidate);
                return Err(RouteGenerationError::StaleGeneration {
                    generation,
                    active_generation,
                });
            }

            let was_active = slot.active.is_some();
            let old_route = slot.active.replace(candidate);
            if let Some(old_route) = old_route.as_ref() {
                slot.draining
                    .insert(old_route.generation, old_route.clone());
            }
            let stale_generations = slot
                .candidates
                .range(..=generation)
                .map(|(generation, _)| *generation)
                .collect::<Vec<_>>();
            let stale_candidates = stale_generations
                .into_iter()
                .filter_map(|generation| slot.candidates.remove(&generation))
                .collect::<Vec<_>>();
            slot.mark_active(was_active);
            (old_route, stale_candidates, proxy_route_state(slot))
        };
        self.pending_routes.write().await.remove(subdomain);
        for candidate in stale_candidates {
            if let Some(shutdown) = candidate.shutdown {
                shutdown.shutdown();
            }
        }
        if let Some(old_route) = old_route {
            self.schedule_route_drain(subdomain.to_string(), old_route);
        }
        Ok(state)
    }

    pub(crate) async fn rollback_candidate_promotion(
        &self,
        subdomain: &str,
        connection_id: &str,
        rotation_id: &str,
        generation: u64,
        expected_generation: u64,
    ) {
        let mut routes = self.routes.write().await;
        let Some(slot) = routes.get_mut(subdomain) else {
            return;
        };
        let promoted_matches = slot.active.as_ref().is_some_and(|route| {
            route.generation == generation
                && route.connection_id() == Some(connection_id)
                && route.rotation_id() == rotation_id
        });
        if !promoted_matches {
            return;
        }
        let Some(promoted) = slot.active.take() else {
            return;
        };
        if expected_generation > 0 {
            slot.active = slot.draining.remove(&expected_generation);
        }
        slot.candidates.insert(generation, promoted);
        if slot.active.is_some() {
            slot.transition.notify();
        } else {
            slot.mark_reconnecting();
        }
    }

    pub(crate) async fn route_state(&self, subdomain: &str) -> Option<ProxyRouteState> {
        self.routes
            .read()
            .await
            .get(subdomain)
            .map(proxy_route_state)
    }

    pub(crate) async fn candidate_for_activation(
        &self,
        subdomain: &str,
        connection_id: &str,
        rotation_id: &str,
        generation: u64,
    ) -> Option<RouteEntry> {
        self.routes
            .read()
            .await
            .get(subdomain)
            .and_then(|slot| slot.candidates.get(&generation))
            .filter(|route| {
                route.connection_id() == Some(connection_id) && route.rotation_id() == rotation_id
            })
            .cloned()
    }

    pub(crate) async fn active_generation(&self, subdomain: &str) -> u64 {
        self.routes
            .read()
            .await
            .get(subdomain)
            .and_then(|slot| slot.active.as_ref())
            .map(|route| route.generation)
            .unwrap_or(0)
    }

    pub async fn mark_route_pending(&self, subdomain: String, ttl: Duration) {
        self.declare_known_route(subdomain.clone()).await;
        self.pending_routes.write().await.insert(
            subdomain,
            PendingRouteEntry {
                expires_at: Instant::now() + ttl,
            },
        );
    }

    pub(crate) async fn declare_known_route(&self, subdomain: String) {
        self.routes.write().await.entry(subdomain).or_default();
    }

    pub(crate) async fn declare_known_routes<I>(&self, subdomains: I)
    where
        I: IntoIterator<Item = String>,
    {
        let mut routes = self.routes.write().await;
        for subdomain in subdomains {
            routes.entry(subdomain).or_default();
        }
    }

    pub(crate) async fn route_availability(
        &self,
        subdomain: &str,
        reconnect_grace: Duration,
    ) -> Option<RouteAvailabilitySnapshot> {
        self.routes
            .read()
            .await
            .get(subdomain)
            .map(|slot| slot.availability(reconnect_grace))
    }

    pub(crate) async fn route_availability_snapshots(
        &self,
        reconnect_grace: Duration,
    ) -> HashMap<String, RouteAvailabilitySnapshot> {
        self.routes
            .read()
            .await
            .iter()
            .map(|(subdomain, slot)| (subdomain.clone(), slot.availability(reconnect_grace)))
            .collect()
    }

    pub async fn has_pending_route(&self, subdomain: &str) -> bool {
        let now = Instant::now();
        let mut pending = self.pending_routes.write().await;
        pending.retain(|_, entry| entry.expires_at > now);
        pending.contains_key(subdomain)
    }

    /// A replacement may already own the label. Only retire transports of this installation.
    pub(crate) async fn retire_installation(&self, id: &str) {
        let mut routes = self.routes.write().await;
        routes.retain(|_, slot| {
            let keep = |route: &RouteEntry| {
                if route.installation_id() != Some(id) {
                    return true;
                }
                if let Some(s) = &route.shutdown {
                    s.shutdown()
                }
                false
            };
            let n = slot.candidates.len() + slot.draining.len();
            let retire = slot.active.as_ref().is_some_and(|r| !keep(r));
            if retire {
                slot.active = None;
            }
            slot.candidates.retain(|_, r| keep(r));
            slot.draining.retain(|_, r| keep(r));
            if !retire && n == slot.candidates.len() + slot.draining.len() {
                return true;
            }
            slot.transition.notify();
            slot.active.is_some() || !slot.candidates.is_empty() || !slot.draining.is_empty()
        });
    }

    pub async fn remove_route(&self, subdomain: &str) {
        let old_route = self.routes.write().await.remove(subdomain);
        if let Some(route) = old_route.as_ref() {
            route.transition.notify();
        }
        self.pending_routes.write().await.remove(subdomain);
        shutdown_logical_route(old_route);
    }

    pub async fn remove_route_if_present(&self, subdomain: &str) -> bool {
        let old_route = self.routes.write().await.remove(subdomain);
        let removed = old_route.is_some();
        if let Some(route) = old_route.as_ref() {
            route.transition.notify();
        }
        self.pending_routes.write().await.remove(subdomain);
        shutdown_logical_route(old_route);
        removed
    }

    pub async fn remove_route_if_connection(&self, subdomain: &str, connection_id: &str) -> bool {
        let mut routes = self.routes.write().await;
        let Some(slot) = routes.get_mut(subdomain) else {
            return false;
        };
        let mut removed = Vec::new();
        let mut active_removed = false;
        if slot.active.as_ref().and_then(RouteEntry::connection_id) == Some(connection_id) {
            if let Some(route) = slot.active.take() {
                removed.push(route);
                active_removed = true;
            }
        }
        let candidate_generations = slot
            .candidates
            .iter()
            .filter_map(|(generation, route)| {
                (route.connection_id() == Some(connection_id)).then_some(*generation)
            })
            .collect::<Vec<_>>();
        for generation in candidate_generations {
            if let Some(route) = slot.candidates.remove(&generation) {
                removed.push(route);
            }
        }
        let draining_generations = slot
            .draining
            .iter()
            .filter_map(|(generation, route)| {
                (route.connection_id() == Some(connection_id)).then_some(*generation)
            })
            .collect::<Vec<_>>();
        for generation in draining_generations {
            if let Some(route) = slot.draining.remove(&generation) {
                removed.push(route);
            }
        }
        if active_removed {
            slot.mark_reconnecting();
        }
        drop(routes);
        let should_remove = !removed.is_empty();
        for route in removed {
            if let Some(shutdown) = route.shutdown {
                shutdown.shutdown();
            }
        }
        should_remove
    }

    pub(crate) async fn remove_route_intent_if_connection(
        &self,
        subdomain: &str,
        connection_id: &str,
    ) -> bool {
        let old_route = {
            let mut routes = self.routes.write().await;
            let removable = routes.get(subdomain).is_some_and(|slot| {
                let activatable_routes = slot.active.iter().chain(slot.candidates.values());
                let mut has_snapshot_connection = false;
                let mut has_replacement_connection = false;
                for route in activatable_routes {
                    if route.connection_id() == Some(connection_id) {
                        has_snapshot_connection = true;
                    } else {
                        has_replacement_connection = true;
                    }
                }

                // The old connection may disappear between the cleanup snapshot
                // and the committed database deletion. An empty logical route is
                // still that snapshot's stale intent, while any active/candidate
                // replacement must win the race and remain registered.
                !has_replacement_connection
                    && (has_snapshot_connection
                        || (slot.active.is_none() && slot.candidates.is_empty()))
            });
            removable.then(|| routes.remove(subdomain)).flatten()
        };
        let Some(old_route) = old_route else {
            return false;
        };
        old_route.transition.notify();
        self.pending_routes.write().await.remove(subdomain);
        shutdown_logical_route(Some(old_route));
        true
    }

    // Called after the conditional lease update, before commit. Never wait for
    // routes with the database locked, or hold routes across database I/O.
    pub(crate) fn try_remove_candidate_if_generation(
        &self,
        subdomain: &str,
        connection_id: &str,
        generation: u64,
        expected_generation: u64,
    ) -> Result<bool, AppError> {
        let Ok(mut routes) = self.routes.try_write() else {
            return Ok(false);
        };
        let Some(slot) = routes.get_mut(subdomain) else {
            return Ok(true);
        };
        // Promotion may have won since the issuer checked the route head.
        if let Some(active) = &slot.active
            && active.generation != expected_generation
        {
            return Err(AppError::Conflict(format!(
                "runtime route generation {} differs from persisted head {expected_generation}",
                active.generation
            )));
        }
        if let std::collections::btree_map::Entry::Occupied(entry) =
            slot.candidates.entry(generation)
            && entry.get().connection_id() == Some(connection_id)
            && let Some(shutdown) = entry.remove().shutdown
        {
            shutdown.shutdown();
        }
        Ok(true)
    }

    pub(crate) async fn remove_route_target_if_generation(
        &self,
        subdomain: &str,
        connection_id: &str,
        generation: u64,
    ) -> bool {
        let mut routes = self.routes.write().await;
        let Some(slot) = routes.get_mut(subdomain) else {
            return false;
        };
        let mut removed = None;
        if slot.active.as_ref().is_some_and(|route| {
            route.generation == generation && route.connection_id() == Some(connection_id)
        }) {
            removed = slot.active.take();
            slot.mark_reconnecting();
        } else if slot
            .candidates
            .get(&generation)
            .is_some_and(|route| route.connection_id() == Some(connection_id))
        {
            removed = slot.candidates.remove(&generation);
        } else if slot
            .draining
            .get(&generation)
            .is_some_and(|route| route.connection_id() == Some(connection_id))
        {
            removed = slot.draining.remove(&generation);
        }
        drop(routes);
        if let Some(route) = removed {
            if let Some(shutdown) = route.shutdown {
                shutdown.shutdown();
            }
            true
        } else {
            false
        }
    }

    pub async fn active_route_connections(&self) -> HashMap<String, Option<String>> {
        self.routes
            .read()
            .await
            .iter()
            .filter_map(|(subdomain, slot)| {
                slot.active
                    .as_ref()
                    .map(|route| (subdomain.clone(), route.connection_id.clone()))
            })
            .collect()
    }

    pub(crate) async fn backend_for_host(
        &self,
        host: &str,
        tunnel_domain: &str,
    ) -> Option<RouteEntry> {
        let subdomain = subdomain_for_host(host, tunnel_domain)?;
        self.routes
            .read()
            .await
            .get(&subdomain)
            .and_then(|slot| slot.active.clone())
    }

    async fn route_for_host_request(&self, host: &str, tunnel_domain: &str) -> RouteLookup {
        let Some(subdomain) = subdomain_for_host(host, tunnel_domain) else {
            return RouteLookup::Unknown;
        };
        let routes = self.routes.read().await;
        let Some(slot) = routes.get(&subdomain) else {
            return RouteLookup::Unknown;
        };
        match slot.active.as_ref() {
            Some(route) => RouteLookup::Active(route.clone(), route.acquire()),
            None => RouteLookup::Reconnecting,
        }
    }

    async fn wait_for_active_subdomain_request(
        &self,
        subdomain: &str,
        timeout: Duration,
    ) -> RouteLookup {
        let (mut revision, _waiter) = {
            let routes = self.routes.read().await;
            let Some(slot) = routes.get(subdomain) else {
                return RouteLookup::Unknown;
            };
            if let Some(route) = slot.active.as_ref() {
                return RouteLookup::Active(route.clone(), route.acquire());
            }
            let Some(waiter) = slot.transition.try_acquire_waiter() else {
                return RouteLookup::Reconnecting;
            };
            (slot.transition.revision.subscribe(), waiter)
        };

        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            {
                let routes = self.routes.read().await;
                let Some(slot) = routes.get(subdomain) else {
                    return RouteLookup::Unknown;
                };
                if let Some(route) = slot.active.as_ref() {
                    return RouteLookup::Active(route.clone(), route.acquire());
                }
            }
            match tokio::time::timeout_at(deadline, revision.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => return RouteLookup::Reconnecting,
            }
        }
    }

    pub(crate) async fn route_by_share_id(&self, share_id: &str) -> Option<RouteEntry> {
        self.routes
            .read()
            .await
            .values()
            .filter_map(|slot| slot.active.as_ref())
            .find(|route| route.share_id.as_deref() == Some(share_id))
            .cloned()
    }

    pub(crate) async fn share_probe_target(
        &self,
        subdomain: &str,
    ) -> Option<(RouteEntry, impl Drop)> {
        let routes = self.routes.read().await;
        let route = routes
            .get(subdomain)?
            .active
            .as_ref()
            .filter(|r| r.is_share())?;
        Some((route.clone(), route.acquire()))
    }

    pub(crate) async fn current_web_target(&self, route: &RouteEntry) -> bool {
        self.current_transport(&route.subdomain, route).await
    }

    pub(crate) async fn current_transport(&self, physical: &str, route: &RouteEntry) -> bool {
        let routes = self.routes.read().await;
        routes
            .get(physical)
            .and_then(|slot| slot.active.as_ref())
            .is_some_and(|active| Arc::ptr_eq(&active.transport, &route.transport))
    }

    pub(crate) async fn web_control(
        &self,
        route: &RouteEntry,
    ) -> Result<Option<WebControlGuard>, AppError> {
        if !route.is_client_web() {
            return Ok(None);
        }
        let permit = route.web_slot(web_capacity::Kind::Short, true, 0).await?;
        let routes = self.routes.read().await;
        let active = routes
            .get(route.subdomain())
            .and_then(|slot| slot.active.as_ref())
            .filter(|current| Arc::ptr_eq(&current.transport, &route.transport))
            .ok_or_else(|| {
                AppError::ServiceUnavailable("Client route changed while waiting".into())
            })?;
        Ok(Some(WebControlGuard {
            _slot: permit,
            _route: active.acquire(),
        }))
    }

    fn record_client_request(&self, route: &RouteEntry, source: &str) {
        if source == "user"
            && route.is_client_web()
            && let Some(id) = route.installation_id()
        {
            self.client_requests
                .lock()
                .unwrap()
                .insert(id.to_owned(), Utc::now().timestamp());
        }
    }

    pub(crate) fn last_client_request(&self, id: &str) -> Option<i64> {
        self.client_requests.lock().unwrap().get(id).copied()
    }

    pub(crate) async fn active_client_route(&self, subdomain: &str) -> Option<RouteEntry> {
        self.routes
            .read()
            .await
            .get(subdomain)
            .and_then(|slot| slot.active.as_ref())
            .filter(|route| route.is_client_web())
            .cloned()
    }

    pub(crate) async fn active_client_route_for_installation(
        &self,
        installation_id: &str,
    ) -> Option<RouteEntry> {
        self.routes
            .read()
            .await
            .values()
            .filter_map(|slot| slot.active.as_ref())
            .find(|route| {
                route.is_client_web() && route.installation_id.as_deref() == Some(installation_id)
            })
            .cloned()
    }

    pub(crate) async fn active_client_installation_ids(&self) -> Vec<String> {
        self.routes
            .read()
            .await
            .values()
            .filter_map(|slot| slot.active.as_ref())
            .filter(|route| route.is_client_web())
            .filter_map(|route| route.installation_id.clone())
            .collect()
    }

    // Bell history is a synchronous database read. Never wait for a route
    // update under that snapshot. A later heartbeat can also prove recovery.
    pub(crate) fn connected_clients_in(&self, ids: &HashSet<&str>) -> HashSet<String> {
        let Ok(routes) = self.routes.try_read() else {
            return HashSet::new();
        };
        routes
            .values()
            .filter_map(|slot| slot.active.as_ref())
            .filter(|route| route.is_client_web())
            .filter_map(|route| route.installation_id.as_deref())
            .filter(|id| ids.contains(id))
            .map(str::to_owned)
            .collect()
    }

    async fn route_for_share_request(
        &self,
        share_id: &str,
    ) -> Option<(RouteEntry, RouteInflightGuard)> {
        let routes = self.routes.read().await;
        let route = routes
            .values()
            .filter_map(|slot| slot.active.as_ref())
            .find(|route| route.share_id.as_deref() == Some(share_id))?;
        Some((route.clone(), route.acquire()))
    }

    pub async fn active_subdomains(&self) -> Vec<String> {
        self.routes
            .read()
            .await
            .iter()
            .filter_map(|(subdomain, slot)| slot.active.as_ref().map(|_| subdomain.clone()))
            .collect()
    }

    pub async fn counts(&self) -> ProxyRegistryCounts {
        let now = Instant::now();
        let mut pending = self.pending_routes.write().await;
        pending.retain(|_, entry| entry.expires_at > now);
        let mut failures = self.health_probe_failures.lock().await;
        failures.retain(|_, expires_at| *expires_at > now);
        ProxyRegistryCounts {
            active_routes: self
                .routes
                .read()
                .await
                .values()
                .filter(|slot| slot.active.is_some())
                .count(),
            pending_routes: pending.len(),
            health_probe_failure_cache: failures.len(),
        }
    }

    fn schedule_route_drain(&self, subdomain: String, route: RouteEntry) {
        let routes = self.routes.clone();
        tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + ROUTE_DRAIN_TIMEOUT;
            loop {
                if route.transport.inflight.load(Ordering::Acquire) == 0 {
                    break;
                }
                if tokio::time::timeout_at(deadline, route.transport.idle.notified())
                    .await
                    .is_err()
                {
                    warn!(
                        subdomain = %subdomain,
                        generation = route.generation,
                        connection_id = route.connection_id().unwrap_or("-"),
                        inflight = route.transport.inflight.load(Ordering::Acquire),
                        "route drain deadline reached; closing old transport"
                    );
                    break;
                }
            }
            let mut routes = routes.write().await;
            if let Some(slot) = routes.get_mut(&subdomain) {
                let matches = slot.draining.get(&route.generation).is_some_and(|current| {
                    current.connection_id == route.connection_id
                        && current.rotation_id == route.rotation_id
                });
                if matches {
                    slot.draining.remove(&route.generation);
                    if let Some(shutdown) = route.shutdown.as_ref() {
                        shutdown.shutdown();
                    }
                }
            }
        });
    }

    /// Snapshot of in-flight request counts per share_id. Share IDs absent from
    /// the map have zero in-flight requests.
    pub async fn inflight_by_share(&self) -> HashMap<String, usize> {
        self.share_requests.inflight_by_share().await
    }

    /// Snapshot of in-flight request counts per share_id and app_type. Unknown
    /// app requests are intentionally omitted from this app-level view while
    /// still counted by `inflight_by_share`.
    pub async fn inflight_by_share_app(&self) -> HashMap<String, BTreeMap<String, usize>> {
        self.share_requests.inflight_by_share_app().await
    }

    /// Snapshot of in-flight request counts per share, app, and user email.
    /// Keys are `{share_id}:{app}:{email}`; unknown app is stored as `_`.
    pub async fn inflight_by_share_user(
        &self,
    ) -> HashMap<String, BTreeMap<String, BTreeMap<String, usize>>> {
        self.share_requests.inflight_by_share_user().await
    }

    pub async fn share_request_registry_snapshot(&self) -> ShareRequestRegistrySnapshot {
        self.share_requests.snapshot().await
    }

    pub fn release_stale_share_requests(
        &self,
        config: &crate::config::ProxyStreamConfig,
    ) -> Vec<ReleasedShareRequest> {
        self.share_requests.release_stale(config)
    }

    pub fn force_release_share_requests(
        &self,
        request_id: Option<&str>,
        share_id: Option<&str>,
        reason: &str,
    ) -> Vec<ReleasedShareRequest> {
        self.share_requests
            .force_release_matching(request_id, share_id, reason)
    }

    pub(crate) async fn has_cached_health_probe_failure(&self, subdomain: &str) -> bool {
        let now = Instant::now();
        let mut failures = self.health_probe_failures.lock().await;
        failures.retain(|_, expires_at| *expires_at > now);
        failures.contains_key(subdomain)
    }

    pub(crate) async fn record_health_probe_failure(&self, subdomain: String) {
        self.health_probe_failures
            .lock()
            .await
            .insert(subdomain, Instant::now() + HEALTH_PROBE_FAILURE_CACHE_TTL);
    }

    pub(crate) async fn clear_health_probe_failure(&self, subdomain: &str) {
        self.health_probe_failures.lock().await.remove(subdomain);
    }

    #[cfg(test)]
    pub async fn set_share_inflight_for_test(&self, share_id: &str, count: usize) {
        for index in 0..count {
            if let Ok(permit) = self
                .try_acquire_share_permit(
                    &format!("test:{share_id}:{index}:{}", Uuid::new_v4()),
                    share_id,
                    None,
                    -1,
                    None,
                )
                .await
            {
                std::mem::forget(permit);
            }
        }
    }

    async fn try_acquire_share_permit(
        &self,
        request_id: &str,
        share_id: &str,
        app_type: Option<&str>,
        parallel_limit: i64,
        user_email: Option<&str>,
    ) -> Result<ShareConcurrencyPermit, ConcurrencyLimitExceeded> {
        self.share_requests.try_acquire(
            request_id,
            share_id,
            app_type,
            parallel_limit,
            user_email,
            None,
        )
    }

    async fn try_acquire_free_share_ip_permit(
        &self,
        user_ip: &str,
        parallel_limit: i64,
    ) -> Result<KeyedConcurrencyPermit, ConcurrencyLimitExceeded> {
        self.free_share_ip_limiter
            .try_acquire(user_ip, parallel_limit)
            .await
    }

    async fn try_acquire_image_permit(
        &self,
        share_id: &str,
        parallel_limit: i64,
    ) -> Result<KeyedConcurrencyPermit, ConcurrencyLimitExceeded> {
        self.image_limiter
            .try_acquire(share_id, parallel_limit)
            .await
    }
}

fn proxy_route_state(slot: &LogicalRoute) -> ProxyRouteState {
    ProxyRouteState {
        active_generation: slot.active.as_ref().map(|route| route.generation),
        active_connection_id: slot
            .active
            .as_ref()
            .and_then(|route| route.connection_id.clone()),
        candidate_generations: slot.candidates.keys().copied().collect(),
        draining_generations: slot.draining.keys().copied().collect(),
    }
}

fn shutdown_logical_route(route: Option<LogicalRoute>) {
    let Some(route) = route else {
        return;
    };
    for route in route
        .active
        .into_iter()
        .chain(route.candidates.into_values())
        .chain(route.draining.into_values())
    {
        if let Some(shutdown) = route.shutdown {
            shutdown.shutdown();
        }
    }
}

pub async fn gateway_proxy_handler(
    State(state): State<ServerState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut req: Request,
) -> Response {
    let context = BodyContext::attach(&mut req, peer);
    context.finish(gateway_proxy_handler_inner(state, peer, req).await)
}

async fn gateway_proxy_handler_inner(
    state: ServerState,
    peer: SocketAddr,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let display_agent = request_display_agent(&state, &parts);
    let body_context = parts.extensions.get::<Arc<BodyContext>>().unwrap().clone();
    let method = parts.method.clone();
    let host = parts
        .headers
        .get("host")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let path = parts.uri.path().to_string();
    if path.starts_with("/_ctl/") || path == "/_ctl" {
        return simple_response(StatusCode::NOT_FOUND, "not-found");
    }
    let query = parts
        .uri
        .query()
        .map(|query| format!("?{query}"))
        .unwrap_or_default();
    let client_metadata = crate::client_meta::extract_client_metadata(&parts.headers, peer);
    let user_ip = client_metadata
        .ip
        .clone()
        .unwrap_or_else(|| peer.ip().to_string());
    let user_country = client_metadata.country_code.as_deref().unwrap_or("-");
    let user_asn = trusted_asn_header(&parts.headers, peer);
    let user_agent = header_str(&parts.headers, "user-agent");
    // Gateway prefixes must not accidentally select the ordinary text limit
    // for an image/video submission.
    let body_limit_path = path
        .strip_prefix("/_gateway/proxy/")
        .and_then(|rest| rest.split_once('/'))
        .map(|(_, path)| path)
        .unwrap_or(&path);
    let body_bytes = match read_proxy_request_body(
        &state,
        &body_context,
        &parts.headers,
        body,
        body_limit_path,
        "gateway",
    )
    .await
    {
        Ok(bytes) => bytes,
        Err(error) => return body_context.error_response(&error, false),
    };
    let body_hash = crate::api::sha256_hex(&body_bytes);
    let gateway = match authenticate_gateway_proxy(&state, &parts.headers, &body_hash).await {
        Ok(gateway) => gateway,
        Err(err) => {
            warn!(
                method = %method,
                host = %host,
                path = %path,
                client_ip = %user_ip,
                client_country = %user_country,
                client_asn = %user_asn,
                user_agent = %user_agent,
                error = %err,
                "gateway proxy authentication failed"
            );
            return simple_response(StatusCode::UNAUTHORIZED, "invalid-gateway-signature");
        }
    };

    let Some(rest) = path.strip_prefix("/_gateway/proxy/") else {
        return simple_response(StatusCode::NOT_FOUND, "invalid-gateway-proxy-path");
    };
    let (share_id, forwarded_path) = match rest.split_once('/') {
        Some((share_id, forwarded_path)) if !share_id.is_empty() => {
            (share_id.to_string(), format!("/{forwarded_path}"))
        }
        _ if !rest.is_empty() => (rest.to_string(), "/".to_string()),
        _ => return simple_response(StatusCode::NOT_FOUND, "missing-share-id"),
    };
    let path_and_query = format!("{forwarded_path}{query}");
    if is_inference(&method, &forwarded_path) {
        crate::shutdown::mark_inference();
    }
    let text_inference = is_text_metric_request(&method, &forwarded_path);
    let admission_request_id = format!("req_gwrouter_{}", Uuid::new_v4().simple());
    let error_capture = ShareErrorCapture {
        history_scope: None,
        store: state.store.clone(),
        share_id: Some(share_id.clone()),
        skip: true,
        method: method.as_str().to_string(),
        path: path_and_query.clone(),
        request_id: Some(admission_request_id.clone()),
        caller_email: None,
        request_source: "gateway".into(),
    };
    let simple_response = |status: StatusCode, reason: &str| error_capture.simple(status, reason);
    let Some(request_app) = infer_share_request_app_with_headers(&path_and_query, &parts.headers)
    else {
        return simple_response(StatusCode::BAD_REQUEST, "unsupported-share-api-path");
    };

    // A signed gateway names a single Share. Its nonce has been consumed,
    // so recheck the live credential and scope without replaying the signature.
    if is_llm_inference_request(&method, &forwarded_path)
        && let Some(label) = state.recovering(&share_id)
        && state.proxy.route_by_share_id(&share_id).await.is_none()
        && let Err(response) = recovery::signed_gateway(
            &state,
            &gateway,
            &request_app,
            &share_id,
            label,
            &forwarded_path,
        )
        .await
    {
        return response;
    }

    let active_subdomains = state.proxy.active_subdomains().await.into_iter().collect();
    let inflight_by_share = state.proxy.inflight_by_share().await;
    let authorized = match state
        .store
        .list_gateway_shares_for_app(
            &gateway,
            "main",
            &active_subdomains,
            &inflight_by_share,
            &request_app,
        )
        .await
    {
        Ok(shares) => shares.into_iter().any(|share| share.share_id == share_id),
        Err(err) => {
            warn!(error = %err, "gateway proxy share authorization lookup failed");
            return simple_response(StatusCode::SERVICE_UNAVAILABLE, "share-lookup-failed");
        }
    };
    if !authorized {
        return simple_response(StatusCode::FORBIDDEN, "share-not-authorized-for-gateway");
    }

    if request_app == "gemini" {
        match state
            .store
            .gemini_share_allows(&share_id, gemini_action(&forwarded_path))
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return simple_response(
                    StatusCode::BAD_REQUEST,
                    "unsupported-gemini-binding-or-method",
                );
            }
            Err(error) => return error.into_response(),
        }
    }
    // Request moderation: judged and recorded, but a Gateway request belongs
    // to no user, so it never counts toward anyone's violations.
    if method == axum::http::Method::POST && state.request_moderation.is_on() {
        let decoded = match inspect_proxy_request_body(
            &state,
            &body_context,
            &parts.headers,
            &body_bytes,
            &forwarded_path,
            "gateway_moderation",
        )
        .await
        {
            Ok(decoded) => decoded,
            Err(error) => return body_context.error_response(&error, false),
        };
        let model = policy_model(&body_context, &request_app, &forwarded_path, &decoded);
        if let Some(blocked) = crate::request_moderation::hook::check(
            &state.request_moderation,
            crate::request_moderation::hook::Ingested {
                request_id: &body_context.request_id,
                ingress: crate::request_moderation::Ingress::Gateway,
                app: &request_app,
                method: method.as_str(),
                path: &forwarded_path,
                content_type: parts
                    .headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok()),
                body: &decoded,
                model,
                user_id: None,
                gateway_id: Some(gateway.id.as_str()),
                share_id: Some(share_id.as_str()),
                share_name: None,
            },
        )
        .await
        {
            return blocked;
        }
    }
    if state.store.share_has_requested_model_blocks(&share_id) {
        let decoded = match inspect_proxy_request_body(
            &state,
            &body_context,
            &parts.headers,
            &body_bytes,
            &forwarded_path,
            "gateway_model_block",
        )
        .await
        {
            Ok(decoded) => decoded,
            Err(error) => return body_context.error_response(&error, false),
        };
        if let Some(requested_model) =
            policy_model(&body_context, &request_app, &forwarded_path, &decoded)
            && state
                .store
                .is_requested_model_blocked(&share_id, &request_app, requested_model)
        {
            return requested_model_blocked_response(&request_app, requested_model);
        }
    }

    let Some((route, route_inflight_guard)) = state.proxy.route_for_share_request(&share_id).await
    else {
        if is_llm_inference_request(&method, &forwarded_path) {
            return overflow::offline(
                &forwarded_path,
                false,
                "",
                None,
                StatusCode::SERVICE_UNAVAILABLE,
            );
        }
        return simple_response(StatusCode::NOT_FOUND, "share-offline");
    };
    let backend = route.backend.clone();
    let target = format!("http://{backend}{path_and_query}");

    let metrics_permit = state.metrics.proxy_request_started();
    let share_permit = match state
        .proxy
        .try_acquire_share_permit(
            &admission_request_id,
            &share_id,
            Some(&request_app),
            route.parallel_limit,
            None,
        )
        .await
    {
        Ok(permit) => permit,
        Err(exceeded) => {
            warn!(
                method = %method,
                host = %host,
                path = %log_path(&path_and_query),
                share_id = %share_id,
                parallel_limit = route.parallel_limit,
                client_ip = %user_ip,
                client_country = %user_country,
                client_asn = %user_asn,
                user_agent = %user_agent,
                "gateway proxy rejected: share concurrency limit exceeded"
            );
            if text_inference {
                record_llm_admission_rejection(
                    &state,
                    &route,
                    &admission_request_id,
                    &request_app,
                    "gateway",
                    Some(gateway.id.as_str()),
                    StatusCode::CONFLICT,
                );
            }
            return llm_concurrency_response(
                &request_app,
                "tokenswitch_share_concurrency_limit_exceeded",
                "share",
                exceeded,
                false,
                &admission_request_id,
                format!(
                    "Share concurrency limit has been reached ({}/{}). Wait for an in-flight request to finish.",
                    exceeded.current, exceeded.limit
                ),
                Some(&error_capture),
            );
        }
    };
    let free_share_ip_permit = if route.is_free_share && state.config.free_share_ip_limit_enabled()
    {
        match state
            .proxy
            .try_acquire_free_share_ip_permit(&user_ip, state.config.free_share_ip_parallel_limit)
            .await
        {
            Ok(permit) => Some(permit),
            Err(exceeded) => {
                if text_inference {
                    record_llm_admission_rejection(
                        &state,
                        &route,
                        &admission_request_id,
                        &request_app,
                        "gateway",
                        Some(gateway.id.as_str()),
                        StatusCode::CONFLICT,
                    );
                }
                return llm_concurrency_response(
                    &request_app,
                    "tokenswitch_free_share_ip_concurrency_limit_exceeded",
                    "free_share_ip",
                    exceeded,
                    false,
                    &admission_request_id,
                    format!(
                        "Free Share IP concurrency limit has been reached ({}/{}). Wait for an in-flight request to finish.",
                        exceeded.current, exceeded.limit
                    ),
                    Some(&error_capture),
                );
            }
        }
    } else {
        None
    };
    if let Some(permit) = free_share_ip_permit.as_ref() {
        share_permit.register_keyed_permit(permit);
    }

    let mut builder = state.proxy_http.request(method.clone(), target);
    let connection_listed_headers = connection_listed_header_names(&parts.headers);
    for (name, value) in &parts.headers {
        let n = name.as_str();
        if n.eq_ignore_ascii_case("host")
            || is_sensitive_upstream_credential_header(n)
            || is_internal_share_context_header(n)
            || is_hop_by_hop_header(n)
            || connection_listed_headers.contains(n)
        {
            continue;
        }
        builder = builder.header(name, value);
    }
    builder = builder.header("X-TokenSwitch-Share-Id", share_id.as_str());
    builder = builder.header("X-TokenSwitch-Share-Subdomain", route.subdomain.as_str());
    builder = builder.header(SHARE_DATA_SOURCE_HEADER, "gateway");
    builder = with_share_user_country_headers(builder, client_metadata.country_code.as_deref());

    let live_request_id = admission_request_id;
    builder = builder.header("X-TokenSwitch-Request-Id", live_request_id.as_str());
    let share_cancellation = share_permit.cancellation_token();
    let Some(signed_builder) = await_share_request_or_cancel(
        &share_cancellation,
        with_signed_ingress_context(
            &state,
            builder,
            &route,
            format!("{}.{}", route.subdomain, state.config.tunnel_domain),
            &live_request_id,
            None,
            client_metadata.country_code.clone(),
            &method,
            &body_bytes,
            Some(&error_capture),
        ),
    )
    .await
    else {
        return simple_response(StatusCode::SERVICE_UNAVAILABLE, "share-request-cancelled");
    };
    builder = match signed_builder {
        Ok(builder) => builder,
        Err(response) => return response,
    };
    if await_share_request_or_cancel(
        &share_cancellation,
        state.recent_traffic.record_with_id(
            live_request_id.clone(),
            share_id.clone(),
            route.share_name.clone(),
            Some(route.subdomain.clone()),
            client_metadata.country_code.clone(),
            None,
            display_agent,
        ),
    )
    .await
    .is_none()
    {
        return simple_response(StatusCode::SERVICE_UNAVAILABLE, "share-request-cancelled");
    }
    let mut recent_traffic_guard =
        RecentTrafficGuard::new(state.recent_traffic.clone(), live_request_id.clone());

    let mut gateway_metric = if text_inference {
        if let Err(err) = state
            .store
            .bind_gateway_metric(&live_request_id, &gateway.id, &share_id)
            .await
        {
            warn!(%err,"could not bind Gateway request");
            return simple_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "gateway-request-unavailable",
            );
        }
        share_llm_proxy_metrics_guard(
            &state,
            &route,
            Some(&live_request_id),
            Some(request_app.clone()),
            Some(gateway.id.clone()),
            true,
            Some(&share_permit),
        )
    } else {
        None
    };
    let stream_model = responses_request_model(
        &state,
        &body_context,
        &parts.headers,
        &body_bytes,
        &forwarded_path,
    )
    .await;
    if let Some(guard) = &mut gateway_metric {
        guard.capture_model(
            stream_model.as_deref(),
            &body_context,
            &parts.headers,
            &body_bytes,
            &forwarded_path,
        );
    }
    let upstream = match send_proxy_upstream_request(
        builder.body(reqwest::Body::from(body_bytes)),
        Duration::from_secs(state.config.proxy_stream.response_header_timeout_secs),
        Some(share_permit.cancellation_token()),
        None,
    )
    .await
    {
        Ok(response) => response,
        Err(ProxyUpstreamRequestError::ResponseHeaderTimeout) => {
            if let Some(guard) = &mut gateway_metric {
                guard.status = 504;
                guard.terminal = Some("timeout");
            }
            recent_traffic_guard.set_status(StatusCode::GATEWAY_TIMEOUT);
            if share_permit.release_registry_lease() {
                state.metrics.record_proxy_response_header_timeout();
                warn!(method = %method, host = %host, path = %log_path(&path_and_query), backend = %backend, share_id = %share_id, "gateway proxy upstream response headers timed out");
            }
            return simple_response(
                StatusCode::GATEWAY_TIMEOUT,
                "upstream-response-header-timeout",
            );
        }
        Err(ProxyUpstreamRequestError::Cancelled) => {
            if let Some(guard) = &mut gateway_metric {
                guard.terminal = Some("interrupted");
            }
            recent_traffic_guard.set_status(StatusCode::SERVICE_UNAVAILABLE);
            return simple_response(StatusCode::SERVICE_UNAVAILABLE, "share-request-cancelled");
        }
        Err(ProxyUpstreamRequestError::Request(err)) => {
            if let Some(guard) = &mut gateway_metric {
                guard.status = 503;
                guard.terminal = Some("transport_error");
            }
            recent_traffic_guard.set_status(StatusCode::SERVICE_UNAVAILABLE);
            state.metrics.record_proxy_upstream_error(false);
            warn!(
                method = %method,
                host = %host,
                path = %log_path(&path_and_query),
                backend = %backend,
                share_id = %share_id,
                client_ip = %user_ip,
                client_country = %user_country,
                client_asn = %user_asn,
                user_agent = %user_agent,
                error = %logged_request_error(&err),
                "gateway proxy upstream request failed"
            );
            if is_llm_inference_request(&method, &forwarded_path) {
                return overflow::offline(
                    &forwarded_path,
                    false,
                    "",
                    None,
                    StatusCode::SERVICE_UNAVAILABLE,
                );
            }
            return simple_response(
                StatusCode::SERVICE_UNAVAILABLE,
                &format!("connection-lost: {err}"),
            );
        }
    };

    share_permit.mark_response_headers_received();
    let status = upstream.status();
    recent_traffic_guard.set_status(status);
    let response_headers = upstream.headers().clone();
    if let Some(guard) = &mut gateway_metric {
        guard.response_headers(status, &response_headers);
    }
    if let Some(response) = ingress_rejection_response(
        &state,
        status,
        &response_headers,
        &route,
        &path_and_query,
        Some(&error_capture),
    ) {
        state.metrics.record_proxy_status(response.status());
        return response;
    }
    state.metrics.record_proxy_status(status);
    let is_event_stream = is_event_stream_response(&response_headers);
    let body_stream = proxy_response_body_stream(
        upstream.bytes_stream(),
        is_event_stream
            .then(|| ProxyStreamProtocol::from_path(&path_and_query))
            .flatten(),
        is_event_stream,
        StreamOutput::new(
            stream_model,
            Language::from(parts.headers.get(header::ACCEPT_LANGUAGE)),
        ),
        ProxyResponseTimeouts::from(&state.config.proxy_stream),
        state.metrics.clone(),
        ProxyResponseLifecycle {
            _route: Some(route_inflight_guard),
            share: Some(share_permit),
            _free_share_ip: free_share_ip_permit,
            _recent_traffic: Some(recent_traffic_guard),
            _share_llm_metrics: gateway_metric,
            _metrics: Some(metrics_permit),
            error_snapshot: None,
            ..Default::default()
        },
    );
    let body = Body::from_stream(body_stream);

    let mut response = Response::new(body);
    *response.status_mut() = status;
    response.headers_mut().clear();
    copy_upstream_response_headers(&response_headers, response.headers_mut());
    if let Ok(id) = live_request_id.parse() {
        response
            .headers_mut()
            .insert("x-tokenswitch-request-id", id);
    }
    if is_event_stream {
        response.headers_mut().remove(header::CONTENT_LENGTH);
    }
    info!(
        method = %method,
        host = %host,
        path = %log_path(&path_and_query),
        gateway_id = %gateway.id,
        share_id = %share_id,
        backend = %backend,
        status = %status.as_u16(),
        client_ip = %user_ip,
        client_country = %user_country,
        client_asn = %user_asn,
        user_agent = %user_agent,
        "gateway proxy request completed"
    );
    response
}

async fn authenticate_gateway_proxy(
    state: &ServerState,
    headers: &HeaderMap,
    body_sha256_hex: &str,
) -> Result<crate::models::GatewayRegistryRecord, crate::error::AppError> {
    let gateway_id = gateway_header(headers, "x-cc-gateway-id")?;
    let timestamp_ms = gateway_header(headers, "x-cc-gateway-timestamp-ms")?
        .parse::<i64>()
        .map_err(|_| crate::error::AppError::Unauthorized("invalid gateway timestamp".into()))?;
    let nonce = gateway_header(headers, "x-cc-gateway-nonce")?;
    let signature = gateway_header(headers, "x-cc-gateway-signature")?;
    state
        .store
        .authenticate_gateway_signed_request(
            gateway_id,
            "gateway:proxy:use",
            "gateway:proxy",
            body_sha256_hex,
            timestamp_ms,
            nonce,
            signature,
        )
        .await
}

fn gateway_header<'a>(
    headers: &'a HeaderMap,
    name: &str,
) -> Result<&'a str, crate::error::AppError> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| crate::error::AppError::Unauthorized(format!("missing {name} header")))
}

pub(crate) fn is_user_model_api_host(host: &str, tunnel_domain: &str) -> bool {
    subdomain_for_host(host, tunnel_domain).as_deref() == Some("api")
}

pub fn user_model_proxy_handler(
    state: State<ServerState>,
    peer: ConnectInfo<SocketAddr>,
    req: Request,
) -> futures_util::future::BoxFuture<'static, Response> {
    Box::pin(user_model_proxy_handler_unboxed(state, peer, req))
}

pub(crate) async fn user_model_proxy_handler_unboxed(
    State(state): State<ServerState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut req: Request,
) -> Response {
    if let Some(corrected) = base_path::corrected(req.uri().path())
        && let Some(uri) = base_path::rewritten_uri(req.uri(), corrected)
    {
        // Runs before authentication, so cap what a stranger can write to the log.
        info!(
            original_path = %format_args!("{:.80}", req.uri().path()),
            new_path = %format_args!("{:.80}", uri.path()),
            "corrected gateway base path"
        );
        *req.uri_mut() = uri;
    }
    let context = BodyContext::attach(&mut req, peer);
    let response = if responses_ws::requested(&req) {
        responses_ws::upgrade(state, peer, req, true).await
    } else {
        long_answer::run(state, peer, req, true).await
    };
    context.finish(with_unified_api_cors(response))
}

fn user_model_proxy_handler_inner(
    state: ServerState,
    peer: SocketAddr,
    req: Request,
) -> futures_util::future::BoxFuture<'static, Response> {
    Box::pin(user_model_proxy_handler_inner_unboxed(state, peer, req))
}

pub(crate) async fn user_model_proxy_handler_inner_unboxed(
    state: ServerState,
    peer: SocketAddr,
    req: Request,
) -> Response {
    let (mut parts, body) = req.into_parts();
    let body_context = parts.extensions.get::<Arc<BodyContext>>().unwrap().clone();
    let method = parts.method.clone();
    let path = parts.uri.path().to_string();
    if is_inference(&method, &path) {
        crate::shutdown::mark_inference();
    }

    if method == axum::http::Method::OPTIONS {
        return unified_api_preflight_response(&parts.headers);
    }
    if path == "/v1/healthz" {
        return simple_response(StatusCode::METHOD_NOT_ALLOWED, "method-not-allowed");
    }

    let client_metadata = crate::client_meta::extract_client_metadata(&parts.headers, peer);
    let user_ip = client_metadata.ip.unwrap_or_else(|| peer.ip().to_string());
    let list = ModelList::request(&parts);
    let verified = match authenticate_user_model_request(
        &state,
        &parts.headers,
        &user_ip,
        &path,
        list.is_some(),
    )
    .await
    {
        Ok(identity) => identity,
        Err(response) => {
            // Authentication failed before the gateway's normal detection.
            return tool_refusal::tag_request(
                response,
                request_display_agent(&state, &parts),
                &parts,
            );
        }
    };

    body_context.stage("unified_auth", None);
    if parts.extensions.get::<responses_ws::Probe>().is_some() {
        return responses_ws::probe_response(Some(verified.actor.user_id));
    }
    let principal = verified.actor.clone();
    long_answer::authenticated(&parts, &verified.hash);
    parts.extensions.insert(verified);

    // Agent detection (plan §4): after authentication, before any routing.
    // Discard the retired routing header before capture or forwarding.
    parts.headers.remove("x-tokenswitch-agent");
    // Preserve the original fingerprint inputs. Catalog defaults are resolved only afterwards.
    let catalog_app = (method == axum::http::Method::GET)
        .then(|| unified_model_list_app(parts.uri.path_and_query()?.as_str(), &parts.headers))
        .flatten();
    let detection_app = catalog_app
        .map(str::to_string)
        .or_else(|| infer_user_model_request_app(&path));
    let request_template = crate::agent_detect::path_template(&path);
    // Use one policy snapshot for detection and layer selection.
    let mode = state.store.agent_detect.mode();
    let detection = crate::agent_detect::detect_agent_with(
        detection_app.as_deref(),
        &request_template,
        &parts.headers,
        mode != crate::agent_detect::policy::DetectionMode::Off,
    );
    state.store.agent_detect.record(&detection);
    long_answer::skip_freehand(&parts, detection.agent);
    // Carry the same detection into the selected Share for display.
    parts
        .extensions
        .insert(crate::agent_detect::DetectedAgent(detection.agent));
    state
        .store
        .agent_audit
        .observe(crate::agent_audit::ObservedRequest {
            user_id: &principal.user_id,
            app_type: detection_app.as_deref(),
            method: method.as_str(),
            path_template: &request_template,
            query: parts.uri.query(),
            headers: &parts.headers,
            detection: &detection,
        });
    let routing_agent = crate::agent_detect::policy::routing_agent(mode, &detection);

    let for_tool = |response| tool_refusal::tag(response, detection.agent, &method, &path);
    let observation_sequence = state.store.model_route_runtime.next_sequence();

    if let Some(list) = list {
        return list
            .unified(state, peer, parts, body, &principal, routing_agent)
            .await;
    }

    let Some(app_type) = infer_user_model_request_app(&path) else {
        return unified_api_error_response(
            StatusCode::NOT_FOUND,
            "user_model_route_path_unsupported",
            &refusals::unsupported_path(&state.config, &parts),
            serde_json::json!({ "path": path }),
        );
    };
    if method != axum::http::Method::POST {
        return unified_api_error_response(
            StatusCode::METHOD_NOT_ALLOWED,
            "user_model_route_method_not_allowed",
            "this inference endpoint requires POST",
            serde_json::json!({ "path": path }),
        );
    }

    let body_bytes = match read_proxy_request_body(
        &state,
        &body_context,
        &parts.headers,
        body,
        &path,
        "unified",
    )
    .await
    {
        Ok(body) => body,
        Err(error) => return body_context.error_response(&error, true),
    };
    body_context.stage("body_received", None);
    let decoded = match inspect_proxy_request_body(
        &state,
        &body_context,
        &parts.headers,
        &body_bytes,
        &path,
        "unified",
    )
    .await
    {
        Ok(bytes) => bytes,
        Err(error) => return body_context.error_response(&error, true),
    };
    let requested_model = match extract_user_model_request_model(&app_type, &path, &decoded) {
        Some(model) => model,
        None => {
            return unified_api_error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "user_model_route_model_required",
                "a non-empty model is required",
                serde_json::json!({ "appType": app_type }),
            );
        }
    };

    // Request moderation, once per request before any route is picked; the
    // marker stops every candidate's direct handler from judging it again.
    let moderation_blocked = if state.request_moderation.is_on() {
        match crate::request_moderation::hook::prepare(
            &state,
            crate::request_moderation::hook::Ingested {
                request_id: &body_context.request_id,
                ingress: crate::request_moderation::Ingress::Unified,
                app: &app_type,
                method: method.as_str(),
                path: &path,
                content_type: parts
                    .headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok()),
                body: &decoded,
                model: Some(requested_model.as_str()),
                user_id: Some(&principal.user_id),
                gateway_id: None,
                share_id: None,
                share_name: None,
            },
            crate::request_moderation::feedback::session(&parts.headers),
        )
        .await
        {
            Ok(moderated) => {
                parts.extensions.insert(moderated);
                None
            }
            Err(response) => Some(response),
        }
    } else {
        None
    };
    drop(decoded);
    let traffic_start = |route: Option<&UserModelRouteResolution>| {
        crate::model_route_traffic::ModelRouteTrafficStart {
            app_type: app_type.clone(),
            requested_model: requested_model.clone(),
            token_count: is_token_count_path(&path),
            route_id: route.map(|route| route.route_id.clone()),
            revision: route.map(|route| route.revision),
            matched_wildcard: route.is_some_and(|route| route.matched_wildcard),
            agent: crate::model_route_traffic::ModelRouteTrafficAgent::new(
                &detection,
                routing_agent,
            )
            .with_layer(
                route.map(UserModelRouteResolution::matched_layer),
                route.is_some_and(|route| route.inherited),
            ),
        }
    };
    let record_rejection = |status: StatusCode, code: &'static str| {
        if let Some(sequence) = observation_sequence {
            state.store.model_route_traffic.rejected(
                &principal.user_id,
                sequence,
                traffic_start(None),
                status.as_u16(),
                code,
            );
        }
    };
    if let Some(blocked) = moderation_blocked {
        record_rejection(
            StatusCode::BAD_REQUEST,
            crate::request_moderation::hook::BLOCKED_CODE,
        );
        return for_tool(blocked);
    }
    let mut resolution = match state
        .store
        .resolve_agent_model_route(
            &principal.user_id,
            &principal.email,
            &app_type,
            &requested_model,
            routing_agent,
            None,
            Some(&principal),
        )
        .await
    {
        Ok(Some(resolution)) => resolution,
        Ok(None) => {
            record_rejection(StatusCode::NOT_FOUND, "user_model_route_not_configured");
            let response = match model_route_not_configured(
                &state,
                &principal.user_id,
                &principal.email,
                &app_type,
                Some(&requested_model),
                routing_agent,
                parts.headers.get(header::ACCEPT_LANGUAGE),
            )
            .await
            {
                crate::error::AppError::Coded {
                    status,
                    code,
                    message,
                    details,
                } => refusals::response(status.into_response(), &app_type, code, message, details),
                error => error.into_response(),
            };
            return for_tool(response);
        }
        Err(crate::error::AppError::Coded {
            status,
            code,
            message,
            details,
        }) => {
            record_rejection(status, code);
            let response = refusals::target(
                &parts,
                status,
                code,
                &message,
                details,
                refusals::Cause::Access,
            );
            return for_tool(Box::pin(refusals::finish(&state, peer, response)).await);
        }
        Err(error) => return error.into_response(),
    };

    if let Some(sequence) = observation_sequence {
        state
            .store
            .begin_user_model_route_observation(&resolution, sequence);
    }
    // Dropped unfinished (caller gone mid-routing) it records an interruption.
    let traffic = observation_sequence.and_then(|sequence| {
        state.store.model_route_traffic.begin(
            &principal.user_id,
            sequence,
            traffic_start(Some(&resolution)),
        )
    });
    if let Some(guard) = &traffic {
        parts.extensions.insert(guard.progress.clone());
    }
    let mut execution = recovery::gateway(
        &state,
        peer,
        parts,
        body_bytes,
        &mut resolution,
        (&app_type, &requested_model),
        routing_agent,
    )
    .await;
    execution.response = Box::pin(refusals::finish(&state, peer, execution.response)).await;
    if let Some(sequence) = observation_sequence {
        state.store.record_user_model_route_observation(
            &resolution,
            sequence,
            execution.observation(&resolution, sequence, "request", None),
        );
    }
    for_tool(match traffic {
        Some(traffic) => {
            traffic.headers(crate::model_route_traffic::ModelRouteTrafficHeaders {
                status_code: execution.response.status().as_u16(),
                target_share_id: execution.target_share_id.clone(),
                position: execution.position,
                continued_search: execution.continued_search,
                attempts: execution.attempts.clone(),
            });
            traffic.attach(execution.response)
        }
        None => execution.response,
    })
}

#[derive(Default)]
struct DispatchProgress {
    // Keep the ordering fence and the async header timer on their own clocks.
    started: std::sync::OnceLock<(Instant, tokio::time::Instant)>,
    wait: std::sync::OnceLock<Duration>,
    traffic: Option<(
        Arc<ModelRouteTrafficProgress>,
        Vec<crate::models::ModelRouteAttempt>,
    )>,
}

#[derive(Clone)]
struct ModelRouteDispatch {
    answer: Arc<RouteAnswer>,
    // The unified handler already extracted the requested model before choosing a Share.
    metric_model: Option<Arc<str>>,
    ordered_at: Instant,
    /// A token count can succeed while answers hang, so it neither claims the
    /// trial of a silent Share nor proves that it answers again.
    counts_tokens: bool,
    track_stop: bool,
    group: String,
    number: u32,
    retry: bool,
    /// Same-Share retries must also charge preparation time to the failover clock.
    overload_deadline: Option<tokio::time::Instant>,
    progress: Arc<DispatchProgress>,
    has_next: bool,
    /// Per-attempt override for a probe, failover or the last usable stream target.
    header_timeout: Option<Duration>,
}

/// Another request claimed the trial while this one was preparing to send.
/// Internal only. Nothing was forwarded, so the queue can still be reordered.
#[derive(Clone, Copy)]
struct ReorderBeforeSend;

impl ModelRouteDispatch {
    fn answer(self, status: StatusCode) -> Option<Arc<RouteAnswer>> {
        (status.is_success() && self.progress.started.get().is_some()).then_some(self.answer)
    }

    fn start(
        &self,
        metrics: &MetricsRegistry,
        cancellation: &CancellationToken,
        timeout: &mut Duration,
    ) -> Result<(), ReorderBeforeSend> {
        if let Some(deadline) = self.overload_deadline {
            *timeout =
                (*timeout).min(deadline.saturating_duration_since(tokio::time::Instant::now()));
            if *timeout < MODEL_ROUTE_MIN_FAILOVER_HEADER_WAIT {
                return Err(ReorderBeforeSend);
            }
        }
        if cancellation.is_cancelled() {
            return Ok(());
        }
        let sent = if self.counts_tokens {
            Instant::now()
        } else {
            self.answer
                .start(self.has_next.then_some(self.ordered_at), *timeout)
                .ok_or(ReorderBeforeSend)?
        };
        let timer = tokio::time::Instant::now();
        if self.progress.started.set((sent, timer)).is_ok() {
            if let Some((traffic, attempts)) = &self.progress.traffic {
                traffic.waiting(attempts, timer);
            }
            if self.retry {
                metrics.record_model_route_failover();
            }
        }
        Ok(())
    }

    fn send_finished(&self, result: &Result<reqwest::Response, ProxyUpstreamRequestError>) {
        let Some(&(sent, _)) = self.progress.started.get() else {
            return;
        };
        if result.is_ok() && !self.counts_tokens {
            self.answer.headers(sent);
        }
        if let Some((traffic, _)) = &self.progress.traffic {
            traffic.responded(match result {
                Ok(response) => response.status().as_u16(),
                Err(ProxyUpstreamRequestError::ResponseHeaderTimeout) => 504,
                Err(_) => 503,
            });
        }
    }
}

// Armed only around the header wait. A Router cancellation can race the
// caller leaving before the select below has polled the cancellation token.
struct HeaderWait<'a> {
    dispatch: Option<&'a ModelRouteDispatch>,
    cancellation: &'a CancellationToken,
}

impl Drop for HeaderWait<'_> {
    fn drop(&mut self) {
        if let Some(d) = self.dispatch
            && d.track_stop
            && !d.counts_tokens
            && let Some(&(sent, timer)) = d.progress.started.get()
            && !self.cancellation.is_cancelled()
            && !std::thread::panicking()
        {
            d.answer.stopped(sent, timer.elapsed());
        }
    }
}

struct ResolvedModelRouteExecution {
    response: Response,
    attempts: Vec<crate::models::ModelRouteAttempt>,
    target_share_id: Option<String>,
    position: Option<usize>,
    continued_search: bool,
}
impl ResolvedModelRouteExecution {
    fn observation(
        &self,
        resolution: &UserModelRouteResolution,
        sequence: u64,
        source: &'static str,
        body_state: Option<crate::models::ModelRouteBodyState>,
    ) -> crate::models::ModelRouteRecentResult {
        use crate::models::ModelRouteBodyState;
        crate::models::ModelRouteRecentResult {
            route_id: resolution.route_id.clone(),
            revision: resolution.revision,
            request_sequence: sequence.to_string(),
            observed_at: chrono::Utc::now(),
            source,
            phase: match body_state {
                None => "response_headers",
                Some(ModelRouteBodyState::Complete) => "body_complete",
                _ => "body_incomplete",
            },
            target_share_id: self.target_share_id.clone(),
            position: self.position,
            status_code: self.response.status().as_u16(),
            continued_search: self.continued_search,
            used_backup: self.position.is_some_and(|position| position > 0),
            body_state,
        }
    }
}

/// Use the same header budget for a direct forward and the gateway's failover
/// clock. Apply the remaining budget or a shorter probe *after* the long wait.
fn model_route_header_timeout(
    config: &ProxyStreamConfig,
    long_wait: bool,
    remaining: Option<Duration>,
) -> Duration {
    let mut timeout = Duration::from_secs(config.response_header_timeout_secs);
    if long_wait {
        timeout = timeout
            .max(PERSISTENT_START)
            .min(Duration::from_secs(config.max_request_lifetime_secs));
    }
    remaining.map_or(timeout, |left| left.min(timeout))
}

/// Marks the 504 the Router itself returns when a Share sent no response
/// headers in time, as opposed to a 504 the upstream sent.
#[derive(Clone, Copy, Debug)]
struct RouterHeaderTimeout(Duration);

/// A failover forward is not started with less header wait than this left;
/// a healthy target would only be cut off and blamed for it.
const MODEL_ROUTE_MIN_FAILOVER_HEADER_WAIT: Duration = Duration::from_secs(10);

/// Includes the tunnel upload. Large streaming prompts need the normal
/// header budget. A shortened deadline must never extend a failover budget.
fn probe_header_timeout(remaining: Duration, body_bytes: usize) -> Duration {
    if body_bytes >= 32 * 1024 {
        remaining
    } else {
        remaining.min(Duration::from_secs(30))
    }
}

/// Internal evidence from the transport or the authenticated Client ingress.
/// An actual provider 408/503 without this marker keeps its usual semantics.
#[derive(Clone, Copy)]
struct TunnelFailure;
const TUNNEL_RECOVERY_GRACE: Duration = Duration::from_secs(30);

fn tunnel_failure(mut response: Response, budget: &BodyBudget) -> Response {
    budget.transport_failure();
    response.extensions_mut().insert(TunnelFailure);
    response
}

fn upload_failure(status: StatusCode, headers: &HeaderMap) -> bool {
    let reason = headers
        .get(crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER)
        .and_then(|value| value.to_str().ok());
    matches!(
        (status, reason),
        (
            StatusCode::REQUEST_TIMEOUT,
            Some(
                "request_body_timeout"
                    | "request_body_idle_timeout"
                    | "request_body_first_byte_timeout"
            )
        ) | (
            StatusCode::BAD_REQUEST,
            Some("request_body_read_error" | "invalid_tunnel_encoding")
        )
    )
}

/// Known capacity refusals are neutral in both breakers. Keep unknown codes
/// (including unrelated Share errors) out of the trace.
fn model_route_attempt_reason(
    code: Option<&str>,
    tools: bool,
    request_rejected: bool,
) -> Option<&'static str> {
    if tools {
        return Some("tools");
    }
    if request_rejected {
        return Some("rejected");
    }
    match code? {
        "tokenswitch_user_concurrency_limit_exceeded" => Some("own_limit"),
        "tokenswitch_share_concurrency_limit_exceeded"
        | "tokenswitch_provider_account_concurrency_limit_exceeded"
        | "tokenswitch_image_concurrency_limit_exceeded"
        | "tokenswitch_free_share_ip_concurrency_limit_exceeded"
        | "value_quota_busy" => Some("busy"),
        _ => None,
    }
}

/// Use the reason from model_route_attempt_reason, but exclude quota holds
/// and ambiguous headers. Other 409s can belong to a specific conversation.
fn model_route_concurrency_conflict(response: &Response, reason: Option<&str>) -> bool {
    if response.status() != StatusCode::CONFLICT || !matches!(reason, Some("busy" | "own_limit")) {
        return false;
    }
    let mut codes = response
        .headers()
        .get_all("x-tokenswitch-error-code")
        .iter();
    let Some(code) = codes.next() else {
        return false;
    };
    code != "value_quota_busy"
        && codes.next().is_none()
        && (code != share_queue::FULL || share_queue::unsent(response.headers()))
}

/// Statuses that can move a request on without a specific error code.
fn model_route_status_is_failoverable(status: StatusCode) -> bool {
    matches!(
        status.as_u16(),
        401 | 403 | 408 | 429 | 500 | 502 | 503 | 504 | 520..=524 | 529
    )
}

/// The breaker outcomes of one answered attempt, as (target scope, route scope).
/// Revoked credentials and rate limits are account-level facts every route of
/// the user shares; a rate limit with an explicit wait, or a 401, opens at once.
/// Other failures may depend on the model, so they stay with the route.
fn model_route_breaker_outcomes(
    status: StatusCode,
    did_forward: bool,
    request_rejected: bool,
    retry_after: Option<Duration>,
) -> (
    crate::route_breaker::BreakerOutcome,
    crate::route_breaker::BreakerOutcome,
) {
    use crate::route_breaker::BreakerOutcome::*;
    // A response the Router made up before anything reached the Share (a
    // reconnecting tunnel, a cancelled request) says nothing about the account.
    if !did_forward {
        return (Neutral, Neutral);
    }
    if request_rejected {
        return (Neutral, Neutral);
    }
    if status.is_success() || status.is_redirection() {
        return (Success, Success);
    }
    match status {
        StatusCode::UNAUTHORIZED => (DefinitiveFailure { retry_after }, Neutral),
        StatusCode::TOO_MANY_REQUESTS => (
            RateLimited {
                retry_after,
                shared: None,
            },
            Neutral,
        ),
        // Any other answer proves the account is reachable and not limited.
        StatusCode::FORBIDDEN | StatusCode::REQUEST_TIMEOUT => (Success, Failure { retry_after }),
        _ if status.is_client_error() => (Neutral, Neutral),
        _ => (Success, Failure { retry_after }),
    }
}

/// Client enforces model and Fable cooldowns against the resolved upstream
/// model. Never promote these to an account or wildcard route failure.
fn scoped_rate_limit(
    outcome: crate::route_breaker::BreakerOutcome,
    signal: Option<&crate::route_breaker::claude::Limit>,
) -> crate::route_breaker::BreakerOutcome {
    use crate::route_breaker::{BreakerOutcome, claude::Limit};
    match (outcome, signal) {
        (BreakerOutcome::RateLimited { .. }, Some(Limit::Model | Limit::Request)) => {
            BreakerOutcome::Neutral
        }
        (BreakerOutcome::RateLimited { retry_after, .. }, Some(Limit::Shared(shared))) => {
            BreakerOutcome::RateLimited {
                retry_after,
                shared: Some(*shared),
            }
        }
        _ => outcome,
    }
}

/// `Retry-After` as delta seconds or an HTTP date.
fn retry_after_duration(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let seconds = at.timestamp() - chrono::Utc::now().timestamp();
    Some(Duration::from_secs(seconds.max(0) as u64))
}

type RouteReply = (Response, String, usize);

#[derive(Default)]
struct RouteFailures {
    real: Option<RouteReply>,
    local: Option<RouteReply>,
    retry_soon: bool,
    // A short wait from the ordinary queue (or the first real answer on
    // the last pass) beats every subsequent last-resort failure.
    original_retries: bool,
}

impl RouteFailures {
    fn record(&mut self, reply: RouteReply, real: bool, retry_soon: bool, keep_original: bool) {
        if keep_original && (self.original_retries || !retry_soon) {
            return;
        }
        if !real {
            self.local = Some(reply);
            return;
        }
        if !keep_original {
            self.original_retries = retry_soon;
        }
        // After a short wait wins, no slower failure can be used. Keep
        // just one upstream body, even across several last-resort attempts.
        self.local = None;
        if retry_soon || !self.retry_soon {
            self.real = Some(reply);
            self.retry_soon = retry_soon;
        }
    }

    fn preferred(self, last_pass: bool) -> Option<RouteReply> {
        if last_pass || self.retry_soon {
            self.real.or(self.local)
        } else {
            self.local.or(self.real)
        }
    }
}

fn model_route_cooldown_response(
    parts: &axum::http::request::Parts,
    target: &str,
    cooldown: crate::route_breaker::Cooldown,
    retry: u64,
    limit: Option<Option<i64>>,
) -> Response {
    use refusals::Cause;
    // Only adjust the advice after the usual shortest wait has won.
    let now = Utc::now().timestamp_millis();
    let (cause, reset) = match limit {
        Some(at) => (Cause::Limited(at), at),
        None if cooldown.rate_limited() => {
            let at = cooldown.resets_at_ms.filter(|&at| at > now);
            (Cause::Upstream(at), at)
        }
        None => (Cause::Unavailable, None),
    };
    let retry = retry.max(
        reset
            .map_or(0, |at| (at - now).max(0) as u64)
            .div_ceil(1000),
    );
    let mut details = serde_json::json!({
        "targetShareId": target,
        "reason": "breaker_open",
        "scope": cooldown.scope,
        "cause": cooldown.reason,
        "window": cooldown.window,
        "retryAfterSeconds": retry,
    });
    if let Some(at) = reset {
        details["resumesAt"] = at.into();
    }
    let mut response = refusals::target(
        parts,
        StatusCode::SERVICE_UNAVAILABLE,
        "user_model_route_target_unavailable",
        &format!(
            "Gateway {} cooldown ({}). Retry in {retry}s.",
            cooldown.scope, cooldown.reason
        ),
        details,
        cause,
    );
    let headers = response.headers_mut();
    headers.insert(header::RETRY_AFTER, HeaderValue::from(retry));
    if reset.is_some() && !limit_reply::short(reset, now) {
        headers.insert("x-should-retry", HeaderValue::from_static("false"));
    }
    response
}

/// Whether the client asked for a streamed answer.
fn model_route_request_streams(path: &str, body: &[u8]) -> bool {
    if path.contains(":streamGenerateContent") {
        return true;
    }
    #[derive(serde::Deserialize)]
    struct Stream {
        #[serde(default)]
        stream: bool,
    }
    serde_json::from_slice::<Stream>(body).is_ok_and(|request| request.stream)
}

/// The order a request walks the queue in. A client session that already
/// has a target goes there first. A new session on a `balanced` route starts
/// at the usable target with the fewest live sessions. Only `expiring`
/// reorders the entire failover queue.
async fn model_route_queue_order(
    state: &ServerState,
    resolution: &UserModelRouteResolution,
    target_scope: &str,
    session: Option<crate::route_affinity::SessionKey>,
    new_turn: Option<(&str, &str)>,
    candidates: &[&RouteCandidate],
) -> (VecDeque<usize>, Option<usize>) {
    let mut order: VecDeque<usize> = (0..candidates.len()).collect();
    let usable = |index: usize| {
        let target = &candidates[index].target_share_id;
        candidates[index].unavailable.is_none()
            && !state.store.route_breakers.rejects(target_scope, target)
            && !state
                .store
                .route_breakers
                .rejects(&resolution.route_id, target)
    };
    let affinity = &state.store.route_affinity;
    // A pin to a target that is cooling down is ignored: the session is
    // placed again as if new, and may then probe like any other request.
    let sticky = session
        .and_then(|session| affinity.sticky_target(&resolution.route_id, session))
        .and_then(|target| candidates.iter().position(|c| c.target_share_id == target))
        .filter(|index| usable(*index));
    if resolution.strategy == crate::models::ModelRouteStrategy::Expiring
        && sticky.is_none()
        && candidates.len() >= 2
        && let Some((app, model)) = new_turn
        && let Some(scores) = state
            .store
            .model_route_runtime
            .expiry
            .scores(&state.store, resolution, app)
            .await
    {
        let live = state.proxy.routes.read().await;
        order.make_contiguous().sort_by_cached_key(|&index| {
            let id = &candidates[index].target_share_id;
            let domain = &candidates[index].subdomain;
            if usable(index)
                && live.get(domain).is_some_and(|slot| slot.active.is_some())
                && !state.store.is_requested_model_blocked(id, app, model)
            {
                (
                    false,
                    scores
                        .get(id)
                        // A Share that always serves one model spends that model's quota.
                        .map(|s| s.get(candidates[index].fixed_model.as_deref().unwrap_or(model)))
                        .unwrap_or_default()
                        .key(),
                )
            } else {
                (true, Default::default())
            }
        });
    }
    let first = sticky.or_else(|| {
        if resolution.strategy != crate::models::ModelRouteStrategy::Balanced {
            return None;
        }
        let usable: Vec<usize> = (0..candidates.len()).filter(|i| usable(*i)).collect();
        if usable.is_empty() {
            return None;
        }
        let turn = affinity.next_round_robin(&resolution.route_id) as usize;
        if session.is_none() {
            return Some(usable[turn % usable.len()]);
        }
        // Fewest live sessions first; the turn counter breaks ties, so a
        // burst of new sessions does not all land on the same target.
        let counts = affinity.session_counts(&resolution.route_id);
        let n = usable.len();
        usable
            .iter()
            .enumerate()
            .min_by_key(|(position, index)| {
                (
                    counts
                        .get(&candidates[**index].target_share_id)
                        .copied()
                        .unwrap_or(0),
                    (position + n - turn % n) % n,
                )
            })
            .map(|(_, index)| *index)
    });
    if let Some(first) = first {
        order.retain(|index| *index != first);
        order.push_front(first);
    }
    (order, sticky)
}

/// Production and saved-rule diagnostics share this exact candidate loop.
/// Header commitment, probe pacing and ACL/usage attribution are identical.
///
/// Targets run in queue order (`model_route_queue_order`). Only a pinned
/// first choice can repeat, on 529. After one probe, others wait at the tail.
/// Only after those targets run out, and before any purchase, try live
/// Shares held back by failures or sign-in errors without claiming a probe.
/// Both passes share the failover deadline and replace each retried target's
/// earlier `breaker_open` entry with its actual result at the end.
/// A full Share (409 or daily queue timeout) starts no deadline. Keep the
/// last such response ahead of retryable failures and any purchase.
async fn execute_resolved_model_route(
    state: &ServerState,
    peer: SocketAddr,
    parts: axum::http::request::Parts,
    body_bytes: Bytes,
    resolution: &UserModelRouteResolution,
    app_type: &str,
    requested_model: &str,
) -> ResolvedModelRouteExecution {
    use crate::route_breaker::{BreakerOutcome, ScopedPermit};
    use crate::store::ModelRoutePrimaryUnavailable;
    let primary = RouteCandidate {
        target_share_id: resolution.target_share_id.clone(),
        subdomain: resolution.subdomain.clone(),
        fixed_model: resolution.fixed_model.clone(),
        priority: 0,
        unavailable: resolution.primary_unavailable,
    };
    let candidates: Vec<_> = std::iter::once(&primary)
        .chain(&resolution.candidates)
        .filter(|candidate| {
            parts
                .extensions
                .get::<UnifiedIdentity>()
                .is_none_or(|v| v.actor.allows(&candidate.target_share_id))
        })
        .collect();
    if candidates.is_empty() {
        return ResolvedModelRouteExecution {
            response: KeyError::ShareRestricted.response(
                &state.config,
                KeySite::Gateway,
                parts.uri.path(),
            ),
            attempts: Vec::new(),
            target_share_id: None,
            position: None,
            continued_search: false,
        };
    }
    let target_scope = crate::route_breaker::target_scope(&resolution.user_id, app_type);
    let session = crate::route_affinity::SessionKey::from_request(
        &resolution.user_id,
        &parts.headers,
        &body_bytes,
    );
    let socket_turn = parts.extensions.get::<responses_ws::Turn>();
    let (mut queue, mut sticky) = model_route_queue_order(
        state,
        resolution,
        &target_scope,
        session,
        (!socket_turn.is_some_and(|t| t.parent)).then_some((app_type, requested_model)),
        &candidates,
    )
    .await;
    // An opaque parent belongs to one physical upstream. Session affinity is
    // only a preference and may change on breaker, rebalance or lease rotation.
    if let Some(turn) = socket_turn.filter(|t| t.parent) {
        if let Some(target) = turn.pinned() {
            queue.retain(|&i| candidates[i].target_share_id == target);
        } else {
            queue.truncate(1);
        }
    }
    let runtime = &state.store.model_route_runtime;
    let share = |i: usize| candidates[i].target_share_id.as_str();
    let exhausted = runtime
        .quotas
        .deferred(
            &state.store,
            &resolution.user_id,
            queue.iter().copied().map(share),
        )
        .await;
    let maintenance = crate::share_daily::maintenance::snapshot();
    let dispatch_ms = Utc::now().timestamp_millis();
    let order = |queue: &mut VecDeque<usize>, sticky: &mut Option<usize>| {
        let at = runtime.answers.defer(
            &resolution.route_id,
            session,
            queue,
            sticky,
            &exhausted,
            share,
        );
        (at, maintenance.defer(queue, sticky, share, dispatch_ms))
    };
    let (mut ordered_at, mut deferred_for_maintenance) = order(&mut queue, &mut sticky);
    let long_wait = long_answer::wait(&parts).is_some_and(long_answer::Wait::enabled);
    let text_stream = long_answer::stream(&parts);
    let streaming = text_stream.is_some()
        || (!long_wait && model_route_request_streams(parts.uri.path(), &body_bytes));
    let default_header_timeout =
        model_route_header_timeout(&state.config.proxy_stream, long_wait, None);
    // A pinned Share's first 529 starts this same clock before its backoff.
    // A hung primary still leaves the backups one full header wait.
    let mut failover_started: Option<tokio::time::Instant> = None;
    let mut trace = Vec::with_capacity(candidates.len());
    let mut reasons = HashMap::new();
    let mut deferred = vec![false; candidates.len()];
    let mut last_resorts = VecDeque::new();
    let mut last_pass = false;
    let mut probed = false;
    let mut failures = RouteFailures::default();
    let mut inactive = Vec::new();
    let mut pending = None;
    let mut busy = None;
    let mut model_blocked = false;
    let mut runtime_unavailable = false;
    let mut continued_search = false;
    let group = Uuid::new_v4().simple().to_string();
    let mut returning = Vec::new();
    let mut sent_to_client = false;
    let mut forwarded = 0u32;
    let mut previous_forward = false;
    let mut overload: Option<overloaded::Retry> = None;
    let counts_tokens = is_token_count_path(parts.uri.path());
    let metric_model = if state.metrics.enabled()
        && is_text_metric_request(&parts.method, parts.uri.path())
        && ProxyStreamProtocol::from_path(parts.uri.path())
            != Some(ProxyStreamProtocol::OpenAiResponses)
    {
        crate::metrics::alert_label(requested_model).map(Arc::<str>::from)
    } else {
        None
    };
    let cooldown = |id: &str| {
        state
            .store
            .route_breakers
            .scoped_cooldown(&resolution.route_id, &target_scope, id)
    };
    let record_overload = |prev: overloaded::Retry| {
        state.store.record_user_model_route_outcomes(
            resolution,
            app_type,
            share(prev.index),
            None,
            BreakerOutcome::Success,
            BreakerOutcome::Failure {
                retry_after: prev.retry_after,
            },
        )
    };
    use overloaded::Capacity::{MayQueue, RequireFreeSlot};
    let has_backup = async |queue: &VecDeque<usize>, capacity| {
        let backups = queue.iter().filter_map(|&i| {
            let candidate = candidates[i];
            let id = &candidate.target_share_id;
            (candidate.unavailable.is_none()
                && !exhausted.contains(id.as_str())
                && !cooldown(id).is_some_and(|c| c.rejecting)
                && !state
                    .store
                    .is_requested_model_blocked(id, app_type, requested_model))
            .then_some((id.as_str(), candidate.subdomain.as_str()))
        });
        overloaded::has_backup(
            state,
            backups,
            (app_type == "gemini").then(|| parts.uri.path()),
            capacity,
        )
        .await
    };
    let select_failure = |original: Option<RouteReply>,
                          trace: &[crate::models::ModelRouteAttempt],
                          reasons: &HashMap<String, refusals::Cause>,
                          inactive: &[&str],
                          account_state: Option<&crate::db::Connection>| {
        let original = original.map(|(r, id, position)| (r, Some(id), Some(position)));
        if socket_turn.is_some_and(|t| t.parent || original.is_some()) {
            return original;
        }
        let wait = trace
            .iter()
            .filter(|a| a.outcome == "breaker_open")
            .filter_map(|a| {
                let id = a.target_share_id.as_str();
                let c = cooldown(id)?;
                if original.is_some() {
                    let conn = account_state?;
                    if c.remaining_secs > refusals::RETRY_SOON.as_secs()
                        || matches!(c.reason, "offline" | "unauthorized")
                        || inactive.contains(&id)
                        || reasons.contains_key(id)
                    {
                        return None;
                    }
                    let share = crate::share_market::daily::share_tx(conn, id).ok()??;
                    if share.quota_blocked || share.authentication_failed {
                        return None;
                    }
                }
                let limit = match reasons.get(id) {
                    Some(refusals::Cause::Limited(at)) => Some(*at),
                    _ => None,
                };
                let until = limit.flatten().map_or(0, |at| {
                    (at - Utc::now().timestamp_millis() + 999).max(0) as u64 / 1000
                });
                Some((id, c, c.remaining_secs.max(until).max(1), limit))
            })
            .min_by_key(|&(_, _, retry, _)| retry);
        wait.map(|(id, c, retry, limit)| {
            let response = model_route_cooldown_response(&parts, id, c, retry, limit);
            (response, None, None)
        })
        .or(original)
    };
    // Direct returns may never have looked up a skipped Share. Read only
    // reported account state, never a purchase grant.
    let account_state = async |retry_soon: bool, trace: &[crate::models::ModelRouteAttempt]| {
        if !retry_soon && socket_turn.is_none() && trace.iter().any(|a| a.outcome == "breaker_open")
        {
            Some(state.store.conn.lock().await)
        } else {
            None
        }
    };
    loop {
        // A skipped retry never replaced the previous 529. Settle that answer
        // once, before moving to a different Share, even after a local refusal.
        if let Some(prev) = overload.take_if(|p| queue.front() != Some(&p.index)) {
            record_overload(prev).await;
            if long_answer::committed(&parts) {
                break;
            }
            continued_search = true;
        }
        if queue.is_empty() && !last_resorts.is_empty() {
            last_pass = true;
            queue = std::mem::take(&mut last_resorts);
        }
        let Some(index) = queue.pop_front() else {
            break;
        };
        let RouteCandidate {
            target_share_id,
            subdomain,
            priority,
            unavailable,
            fixed_model,
        } = candidates[index];
        let same_share = overload.is_some();
        if same_share {
            let pinned = session.and_then(|key| {
                state
                    .store
                    .route_affinity
                    .sticky_target(&resolution.route_id, key)
            });
            if pinned.as_ref() != Some(target_share_id) {
                if let Some(at) = queue
                    .iter()
                    .position(|&i| Some(share(i)) == pinned.as_deref())
                {
                    let next = queue.remove(at).unwrap();
                    queue.push_front(next);
                }
                continue;
            }
            if !overloaded::early(&parts, Duration::ZERO)
                || !has_backup(&queue, RequireFreeSlot).await
            {
                continue;
            }
        }
        let retry = deferred[index] || last_pass;
        if retry {
            // Share IDs are unique within a route.
            trace.retain(|attempt: &crate::models::ModelRouteAttempt| {
                attempt.target_share_id != *target_share_id
            });
        }
        // Until a new send actually starts, keep the previous status and time.
        let retries = overload.map(|prev| prev.retries);
        let mut skipped = |attempt| {
            if !same_share {
                trace.push(attempt);
            }
        };
        let started = tokio::time::Instant::now();
        let mut attempt = crate::models::ModelRouteAttempt {
            target_share_id: target_share_id.clone(),
            answer_model: None,
            position: *priority,
            outcome: "response",
            reason: None,
            status_code: None,
            retries,
            duration_ms: 0,
        };
        if let Some(reason) = unavailable {
            attempt.outcome = match reason {
                ModelRoutePrimaryUnavailable::Missing => "missing",
                ModelRoutePrimaryUnavailable::AppUnavailable => "app_unavailable",
                ModelRoutePrimaryUnavailable::Unauthorized => "unauthorized",
            };
            skipped(attempt);
            continue;
        }
        // A full backup can still queue after failover. Only a same-Share
        // overload retry needs another Share with a free slot right now.
        let has_backup_now = if text_stream.is_some() {
            has_backup(&queue, MayQueue).await || has_backup(&last_resorts, MayQueue).await
        } else {
            !queue.is_empty()
        };
        let mut remaining = failover_started
            .map(|started| default_header_timeout.saturating_sub(started.elapsed()));
        if let Some(stream) = text_stream
            && !has_backup_now
        {
            remaining = Some(stream.last_budget(&state.config.proxy_stream, remaining));
        }
        // Preparation can consume the stream budget even before the first send.
        if remaining.is_some_and(|left| left < MODEL_ROUTE_MIN_FAILOVER_HEADER_WAIT) {
            attempt.outcome = "budget_exhausted";
            skipped(attempt);
            continue;
        }
        if state
            .store
            .is_requested_model_blocked(target_share_id, app_type, requested_model)
        {
            model_blocked = true;
            attempt.outcome = "model_blocked";
            skipped(attempt);
            continue;
        }
        if app_type == "gemini" {
            match state
                .store
                .gemini_share_allows(target_share_id, gemini_action(parts.uri.path()))
                .await
            {
                Ok(true) => {}
                Ok(false) => {
                    attempt.outcome = "app_unavailable";
                    skipped(attempt);
                    continue;
                }
                Err(error) => {
                    attempt.outcome = "app_unavailable";
                    skipped(attempt);
                    failures.local =
                        Some((error.into_response(), target_share_id.clone(), *priority));
                    continue;
                }
            }
        }
        // A session pinned to a working target does not spend its request on
        // probing another one; it only probes after everything else failed.
        let may_probe = !same_share
            && !counts_tokens
            && (retry || (!probed && sticky.is_none_or(|pinned| pinned == index)));
        let active = state
            .proxy
            .route_by_share_id(target_share_id)
            .await
            .is_some_and(|route| {
                route.subdomain() == *subdomain && (!same_share || !overloaded::maintained(&route))
            });
        if same_share && !active {
            continue;
        }
        if !active
            && state.recovering(target_share_id) == Some(subdomain.as_str())
            && parts.extensions.get::<UnifiedIdentity>().is_some()
            && !dashboard_test(peer, &parts.headers)
        {
            // No probe permit and no offline breaker outcome for this gap.
            runtime_unavailable = true;
            attempt.outcome = "offline";
            skipped(attempt);
            returning.push((target_share_id.clone(), subdomain.clone()));
            continue;
        }
        let breakers = &state.store.route_breakers;
        let acquire = || {
            breakers.acquire_scoped(
                &resolution.route_id,
                &target_scope,
                target_share_id,
                may_probe,
            )
        };
        let cooldowns =
            || breakers.scoped_cooldowns(&resolution.route_id, &target_scope, target_share_id);
        let mut skip_cooldown =
            |mut attempt: crate::models::ModelRouteAttempt,
             current: Option<crate::route_breaker::Cooldown>| {
                attempt.outcome = "breaker_open";
                if !active || current.is_some_and(|c| c.reason == "offline") {
                    reasons.insert(target_share_id.clone(), refusals::Cause::Offline(false));
                } else if current.is_some_and(|c| c.rate_limited()) {
                    attempt.reason = Some("rate_limited");
                }
                skipped(attempt);
            };
        if !active {
            inactive.push(target_share_id.as_str());
        }
        let (guard, last_resort) = if last_pass {
            // Another request may have cleared the wait or hit a rate limit
            // since this Share was skipped. Never take a probe on this pass.
            let current = cooldowns();
            if !active || (current.wait.is_some() && current.last_resort.is_none()) {
                skip_cooldown(attempt, current.rules_view);
                continue;
            }
            // With the wait already cleared, this is an ordinary attempt.
            (None, current.last_resort)
        } else {
            let mut permit = acquire();
            if same_share && !matches!(permit, ScopedPermit::Allowed { .. }) {
                continue;
            }
            if matches!(permit, ScopedPermit::Rejected)
                && active
                && breakers.tunnel_restored(&target_scope, target_share_id)
            {
                permit = acquire();
            }
            // Counts can use a due Share without taking the conversation's probe.
            // A deferred account probe returned before checking the rule.
            if counts_tokens && matches!(permit, ScopedPermit::ProbeDeferred) {
                permit = if breakers.rejects(&resolution.route_id, target_share_id) {
                    ScopedPermit::Rejected
                } else {
                    ScopedPermit::Allowed { guard: None }
                };
            }
            match permit {
                ScopedPermit::Allowed { guard } => (guard, None),
                ScopedPermit::Rejected | ScopedPermit::ProbeDeferred => {
                    runtime_unavailable = true;
                    if matches!(permit, ScopedPermit::ProbeDeferred) {
                        attempt.outcome = "breaker_open";
                        skipped(attempt);
                        deferred[index] = true;
                        queue.push_back(index);
                    } else {
                        let current = active.then(cooldowns);
                        skip_cooldown(attempt, current.as_ref().and_then(|c| c.rules_view));
                        if current.is_some_and(|c| c.last_resort.is_some()) {
                            last_resorts.push_back(index);
                        }
                    }
                    continue;
                }
            }
        };
        let probing = guard.is_some();
        if !active {
            runtime_unavailable = true;
            attempt.outcome = "offline";
            skipped(attempt);
            // Replacing an SSH lease is a short transport transition. A
            // sustained absence still participates in the offline breaker.
            if state
                .proxy
                .route_availability(subdomain, TUNNEL_RECOVERY_GRACE)
                .await
                .is_some_and(|snapshot| snapshot.state == RouteAvailability::Reconnecting)
            {
                drop(guard);
                continue;
            }
            state
                .store
                .record_user_model_route_outcomes(
                    resolution,
                    app_type,
                    target_share_id,
                    guard,
                    BreakerOutcome::Offline,
                    BreakerOutcome::Neutral,
                )
                .await;
            continue;
        }
        attempt.answer_model = fixed_model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty() && *model != requested_model.trim())
            .map(str::to_owned);
        let attempt_resolution = UserModelRouteResolution {
            target_share_id: target_share_id.clone(),
            subdomain: subdomain.clone(),
            fixed_model: fixed_model.clone(),
            primary_unavailable: None,
            candidates: Vec::new(),
            ..resolution.clone()
        };
        let mut header_timeout = remaining.unwrap_or(default_header_timeout);
        if probing && streaming {
            header_timeout = probe_header_timeout(header_timeout, body_bytes.len());
        }
        let mut attempt_parts = parts.clone();
        let traffic = parts
            .extensions
            .get::<Arc<ModelRouteTrafficProgress>>()
            .map(|progress| {
                let mut attempts = trace.clone();
                if same_share {
                    attempts.pop();
                }
                attempts.push(crate::models::ModelRouteAttempt {
                    outcome: "waiting",
                    duration_ms: overload.map_or(0, |p| p.first_sent.elapsed().as_millis() as u64),
                    ..attempt.clone()
                });
                (progress.clone(), attempts)
            });
        let dispatched = Arc::new(DispatchProgress {
            traffic,
            ..Default::default()
        });
        let answer = RouteAnswer::new(&state.store, &attempt_resolution, session);
        attempt_parts.extensions.insert(ModelRouteDispatch {
            answer: answer.clone(),
            metric_model: metric_model.clone(),
            ordered_at,
            counts_tokens,
            track_stop: streaming && app_type != "gemini" && body_bytes.len() < LARGE_BODY,
            group: group.clone(),
            number: forwarded + 1,
            retry: previous_forward && !same_share,
            overload_deadline: overload
                .and(failover_started)
                .map(|start| start + default_header_timeout),
            progress: dispatched.clone(),
            has_next: has_backup_now,
            header_timeout: (header_timeout != default_header_timeout).then_some(header_timeout),
        });
        let mut response = forward_to_selected_share(
            state.clone(),
            peer,
            attempt_parts,
            Body::from(body_bytes.clone()),
            &attempt_resolution,
        )
        .await;
        let answered = tokio::time::Instant::now();
        let sent = dispatched.started.get().map(|&(sent, _)| sent);
        // Waiting is published only on dispatch. Keep the final trace free of
        // model names for local refusals and skips before the upstream call.
        let answer_model = attempt.answer_model.take();
        // Some pre-upstream refusals skip the normal forwarded counter.
        sent_to_client |= sent.is_some();
        let waited = dispatched.wait.get().copied().unwrap_or_default();
        let first_sent = overload.map(|p| p.first_sent).or(sent);
        let ingress_rejected = response.extensions().get::<KeyError>().is_some()
            || response
                .extensions()
                .get::<crate::proxy_request_body::LocalIngressFailure>()
                .is_some();
        let duration_ms = if let Some(prev) = overload {
            if sent.is_none() {
                // A local refusal leaves the last real answer in place.
                if !ingress_rejected {
                    continue;
                }
                record_overload(prev).await;
                attempt.retries = trace.last().unwrap().retries;
            }
            overload = None;
            trace.pop();
            reasons.remove(target_share_id);
            prev.first_sent.elapsed().as_millis() as u64
        } else {
            if let Some(start) = failover_started.as_mut() {
                *start += waited;
            }
            started.elapsed().saturating_sub(waited).as_millis() as u64
        };
        if response.extensions().get::<ReorderBeforeSend>().is_some() {
            drop(guard);
            queue.push_front(index);
            (ordered_at, deferred_for_maintenance) = order(&mut queue, &mut sticky);
            continue;
        }
        if ingress_rejected {
            // No backend saw this request. Router memory/decode failures must
            // not trip a Share breaker or trigger cross-account retries.
            drop(guard);
            attempt.outcome = "ingress_rejected";
            attempt.status_code = Some(response.status().as_u16());
            attempt.duration_ms = duration_ms;
            trace.push(attempt);
            return ResolvedModelRouteExecution {
                response,
                attempts: trace,
                target_share_id: None,
                position: None,
                continued_search,
            };
        }
        if response
            .extensions()
            .get::<LocalRequestedModelBlocked>()
            .is_some()
            || (socket_turn.is_none()
                && provider_rejected_model_before_upstream(response.status(), response.headers()))
        {
            if same_share && sent.is_some() {
                forwarded += 1;
                continued_search = true;
            }
            model_blocked = true;
            attempt.outcome = "model_blocked";
            attempt.status_code = Some(response.status().as_u16());
            attempt.duration_ms = duration_ms;
            trace.push(attempt);
            drop(guard);
            continue;
        }
        let did_forward = sent.is_some();
        forwarded += u32::from(did_forward);
        // An offline or locally refused probe cost nothing, so it does not count.
        probed |= probing && did_forward;
        let status = response.status();
        attempt.status_code = Some(status.as_u16());
        attempt.duration_ms = duration_ms;
        let timed_out = response.extensions().get::<RouterHeaderTimeout>().copied();
        let router_timeout = timed_out.is_some();
        if let Some(RouterHeaderTimeout(actual)) = timed_out {
            attempt.reason = Some(crate::route_answers::NO_RESPONSE);
            let cut_short = if text_stream.is_some() {
                (!has_backup_now || actual < default_header_timeout)
                    && actual
                        < Duration::from_secs(
                            crate::config::DEFAULT_PROXY_RESPONSE_HEADER_TIMEOUT_SECS,
                        )
            } else {
                actual < default_header_timeout
            };
            if streaming
                && !counts_tokens
                && !cut_short
                && let Some(sent) = sent
            {
                answer.no_response(sent, body_bytes.len());
            }
        }
        refusals::note(&mut reasons, target_share_id, &response);
        // A quota continuation is tagged before Pending. An outage can also
        // carry a purchase grant, but its refusal is still an outage.
        let quota = overflow::refused(status, response.headers())
            || matches!(reasons.get(target_share_id), Some(refusals::Cause::Quota));
        if quota {
            attempt.reason = Some("quota");
            runtime
                .quotas
                .refused(
                    &state.store,
                    &resolution.user_id,
                    target_share_id,
                    refusals::quota_reset_ms(&mut response),
                )
                .await;
        } else if status.is_success()
            && !counts_tokens
            && let Some(sent) = sent
        {
            // A token count spends nothing, so it proves nothing about the quota.
            runtime
                .quotas
                .success(&resolution.user_id, target_share_id, sent);
        }
        let code = share_error_code(status, response.headers());
        let tools = refusals::tools(status, response.headers());
        let request_rejected = did_forward
            && (response
                .extensions()
                .get::<crate::request_moderation::feedback::Signal>()
                .is_some()
                || code.is_some_and(crate::models::is_devin_request_rejection));
        if attempt.reason.is_none() {
            attempt.reason = model_route_attempt_reason(code, tools, request_rejected);
        }
        let has_next = !queue.is_empty()
            || !last_resorts.is_empty()
            || (!sent_to_client && !returning.is_empty());
        let queued = response.extensions().get::<share_queue::Busy>().is_some();
        let full = queued || model_route_concurrency_conflict(&response, attempt.reason);
        // Neither full Shares nor token counts feed the Owner's failover alert.
        previous_forward |= did_forward && !full && !counts_tokens;
        if full {
            // Neither Router nor Client sent this upstream. Even a WS turn
            // can move here. A turn with a parent has only its pinned Share.
            drop(guard);
            if queued {
                attempt.outcome = "busy";
            }
            trace.push(attempt);
            busy = Some((response, target_share_id.clone(), *priority));
            continued_search |= has_next;
            continue;
        }
        let purchase = response.extensions().get::<overflow::Pending>().is_some();
        let capacity = matches!(attempt.reason, Some("busy" | "own_limit"));
        let quota_busy = status == StatusCode::TOO_MANY_REQUESTS
            && code == Some("value_quota_busy")
            && response
                .headers()
                .get_all("x-tokenswitch-error-code")
                .iter()
                .count()
                == 1
            && response
                .headers()
                .get("x-tokenswitch-upstream-sent")
                .is_none_or(|v| v == "0");
        let transport = response.extensions().get::<TunnelFailure>().is_some()
            || response
                .extensions()
                .get::<long_answer::Failure>()
                .is_some();
        let refusal = if did_forward && !purchase && !transport && attempt.reason.is_none() {
            refusals::queue_refusal(&parts, &mut response).await
        } else {
            None
        };
        attempt.reason = attempt.reason.or(refusal);
        // Presentation only. Never let a body code change capacity, failover
        // or the account outcome, and never wait for a body before failover.
        if status == StatusCode::TOO_MANY_REQUESTS
            && attempt.reason.is_none()
            && refusals::busy_limit(&mut response).await
        {
            attempt.reason = Some("busy");
        }
        if did_forward {
            attempt.answer_model = answer_model;
        }
        trace.push(attempt);
        let retry_after = retry_after_duration(response.headers());
        // Beyond capacity refusals, only an explicit HTTP model or history
        // refusal can move a dispatched WS turn without a parent.
        let failoverable = if refusal.is_some() {
            socket_turn.is_none_or(|turn| !turn.parent)
        } else {
            !request_rejected
                && !(socket_turn.is_some() && did_forward)
                && model_route_status_is_failoverable(status)
        };
        let real = did_forward && !transport && !router_timeout;
        let retry_soon = real
            && socket_turn.is_none()
            && failoverable
            && !purchase
            && refusals::retry_soon(&response, retry_after, reasons.get(target_share_id));
        if retry_soon
            && !queue.is_empty()
            && let Some(first_sent) = first_sent
            && let Some(delay) = overloaded::delay(
                &parts,
                &response,
                retry_after,
                retries.unwrap_or(0),
                default_header_timeout
                    .saturating_sub(failover_started.unwrap_or(answered).elapsed()),
                sticky == Some(index) && trace.len() == 1,
                !counts_tokens && !probing && !last_pass && !capacity && !quota,
            )
            && has_backup(&queue, RequireFreeSlot).await
        {
            drop(guard);
            failover_started.get_or_insert(answered);
            failures.record(
                (response, target_share_id.clone(), *priority),
                true,
                true,
                false,
            );
            overload = Some(overloaded::Retry {
                index,
                first_sent,
                retries: retries.unwrap_or(0) + 1,
                retry_after,
            });
            overloaded::wait(failures.real.as_mut().unwrap().0.body_mut(), delay).await;
            queue.push_front(index);
            continue;
        }
        let (target_outcome, route_outcome) = if counts_tokens
            || transport
            || router_timeout
            || tools
            || quota
            || capacity
            || refusal.is_some()
        {
            (BreakerOutcome::Neutral, BreakerOutcome::Neutral)
        } else {
            model_route_breaker_outcomes(status, did_forward, request_rejected, retry_after)
        };
        let mut target_outcome = if app_type == "claude" {
            scoped_rate_limit(target_outcome, response.extensions().get())
        } else {
            target_outcome
        };
        if matches!(target_outcome, BreakerOutcome::RateLimited { .. })
            && let Some((_, probe)) = &guard
            && let Some(at) = probe.resets_at_ms
        {
            response.extensions_mut().insert(refusals::ProbeReset(at));
        }
        // A reset advances just one probe. A real upstream failure (e.g.
        // 403 or 5xx) must back off again. Local refusals, redirects and
        // model-only limits cannot confirm account recovery.
        if !status.is_success()
            && target_outcome == BreakerOutcome::Success
            && guard.as_ref().is_some_and(|(_, g)| g.reset_probe)
        {
            target_outcome = match route_outcome {
                BreakerOutcome::Failure { .. } => route_outcome,
                _ => BreakerOutcome::Neutral,
            };
        }
        if let Some(seen) = last_resort {
            // Ordinary 403/408/5xx responses count as account successes.
            // Here only a real 2xx or an explicit account wait can write.
            if !counts_tokens
                && (status.is_success()
                    || matches!(target_outcome, BreakerOutcome::RateLimited { .. }))
            {
                breakers.record_last_resort(
                    &resolution.route_id,
                    &target_scope,
                    target_share_id,
                    seen,
                    crate::route_breaker::RecordFence::Route {
                        user_id: &resolution.user_id,
                        revision: resolution.revision,
                    },
                    target_outcome,
                );
            }
        } else if !purchase {
            state
                .store
                .record_user_model_route_outcomes(
                    resolution,
                    app_type,
                    target_share_id,
                    guard,
                    target_outcome,
                    route_outcome,
                )
                .await;
        }
        // Only early JSON restricts failover. An SSE comment has not
        // selected an upstream, even after a 429, 403 or 529.
        let stop = long_answer::committed(&parts)
            && did_forward
            && !status.is_success()
            && !quota
            && !quota_busy
            && refusal.is_none();
        // A malformed late 2xx can already have used quota. Never replay it.
        let failoverable = failoverable
            && !stop
            && response
                .extensions()
                .get::<long_answer::Failure>()
                .is_none();
        if stop {
            response.extensions_mut().remove::<overflow::Pending>();
        } else if purchase {
            pending.get_or_insert(response);
            continued_search |= has_next;
            continue;
        }
        if let Some(original) = deferred_for_maintenance
            && !stop
            && did_forward
            && (status.is_success() || status.is_redirection())
        {
            maintenance.redirected(
                &candidates[original].target_share_id,
                target_share_id,
                &resolution.user_id,
                dispatch_ms,
            );
        }
        if let Some(session) = session
            && !counts_tokens
            && !stop
            && did_forward
            && (status.is_success() || status.is_redirection())
        {
            state.store.route_affinity.assign(
                &resolution.route_id,
                &resolution.user_id,
                session,
                target_share_id,
            );
        }
        let (mut response, target_share_id, position) = if failoverable {
            let keep_original = last_pass && failures.real.is_some();
            // The last pass still owes an offline or rate-limited Share its
            // purchase check, as if the cooling Share had been skipped.
            let search = has_next || busy.is_some() || pending.is_some() || last_pass;
            if search && !keep_original {
                if did_forward {
                    failover_started.get_or_insert_with(tokio::time::Instant::now);
                }
                continued_search |= has_next || pending.is_some();
            }
            failures.record(
                (response, target_share_id.clone(), *priority),
                real,
                retry_soon,
                keep_original,
            );
            if search {
                continue;
            }
            // The final ordinary attempt returns here, before any purchase lookup.
            let conn = account_state(failures.retry_soon, &trace).await;
            select_failure(
                failures.preferred(false),
                &trace,
                &reasons,
                &inactive,
                conn.as_deref(),
            )
            .unwrap()
        } else {
            (response, Some(target_share_id.clone()), Some(*priority))
        };
        refusals::summarize(&mut response, &trace, &reasons, Some(resolution));
        return ResolvedModelRouteExecution {
            response,
            attempts: trace,
            target_share_id,
            position,
            continued_search,
        };
    }
    if !sent_to_client && !returning.is_empty() && !long_answer::committed(&parts) {
        // A local refusal can still own an unconsumed response body.
        let full = busy.take().is_some();
        drop((std::mem::take(&mut failures), pending.take()));
        let restart = tokio::time::Instant::now();
        let back = parts.extensions.get::<recovery::Waited>().is_none()
            && state.wait_for_shares(returning).await;
        if let Some(wait) = long_answer::wait(&parts) {
            wait.exclude(restart.elapsed());
        }
        // Still gone: fall through to the buyer's pay-as-you-go. A Share that
        // is only full never leads to a purchase.
        if back || full {
            let mut response = restarting(parts.uri.path());
            if back {
                response
                    .extensions_mut()
                    .insert(recovery::Resume(parts, body_bytes));
            }
            return ResolvedModelRouteExecution {
                response,
                attempts: trace,
                target_share_id: None,
                position: None,
                continued_search,
            };
        }
    }
    let retry_soon = failures.retry_soon;
    let mut last_response = failures.preferred(last_pass);
    // Only consider an offline or rate-limited purchase after both passes.
    if busy.is_none()
        && pending.is_none()
        && !long_answer::committed(&parts)
        && parts.extensions.get::<UnifiedIdentity>().is_some()
        && !dashboard_test(peer, &parts.headers)
        && parts.extensions.get::<responses_ws::Turn>().is_none()
        && is_llm_inference_request(&parts.method, parts.uri.path())
    {
        let ip = crate::client_meta::extract_client_metadata(&parts.headers, peer)
            .ip
            .unwrap_or_else(|| peer.ip().to_string());
        for attempt in trace
            .iter()
            .filter(|a| matches!(a.outcome, "offline" | "breaker_open"))
        {
            let Some(RouteCandidate {
                target_share_id: id,
                subdomain,
                ..
            }) = candidates
                .iter()
                .find(|candidate| candidate.target_share_id == attempt.target_share_id)
            else {
                continue;
            };
            if crate::online_client_market::rental_label(subdomain) {
                continue;
            }
            let Some(binding) = overflow::binding(state, subdomain).await else {
                continue;
            };
            if binding.id != *id {
                continue;
            }
            let Some(response) = Box::pin(overflow::unavailable(
                state,
                &parts,
                body_bytes.clone(),
                &ip,
                binding,
                if attempt.outcome == "breaker_open" {
                    cooldown(id).map(|c| c.reason)
                } else {
                    None
                },
            ))
            .await
            else {
                continue;
            };
            refusals::note(&mut reasons, id, &response);
            if response.extensions().get::<overflow::Pending>().is_some() {
                pending = Some(response);
                break;
            }
            if last_response.is_none() {
                last_response = Some((response, id.clone(), attempt.position));
            }
        }
    }
    if busy.is_none() && pending.is_none() && last_response.is_none() {
        let waits: Vec<_> = trace
            .iter()
            .filter(|a| a.outcome == "breaker_open")
            .map(|a| a.target_share_id.as_str())
            .filter(|id| !inactive.contains(id))
            .filter_map(|id| Some((id, cooldown(id)?)))
            .filter(|(_, c)| !matches!(c.reason, "offline" | "unauthorized"))
            .map(|(id, c)| (id, c.remaining_secs))
            .collect();
        Box::pin(refusals::note_limits(state, &parts, &mut reasons, &waits)).await;
    }
    let (mut response, target_share_id, position) = if let Some((response, target, position)) = busy
    {
        (response, Some(target), Some(position))
    } else if let Some(response) = pending {
        (response, None, None)
    } else if let Some(selected) = {
        let conn = account_state(retry_soon || last_response.is_none(), &trace).await;
        select_failure(last_response, &trace, &reasons, &inactive, conn.as_deref())
    } {
        selected
    } else if socket_turn.is_some_and(|t| t.parent) {
        (responses_ws::unavailable(), None, None)
    } else if let Some(stream) = text_stream
        && !sent_to_client
        && trace.iter().any(|a| a.outcome == "budget_exhausted")
    {
        (stream.exhausted(&parts), None, None)
    } else if !runtime_unavailable && model_blocked {
        (
            requested_model_blocked_response(app_type, requested_model),
            None,
            None,
        )
    } else {
        (
            refusals::target(
                &parts,
                StatusCode::SERVICE_UNAVAILABLE,
                "user_model_route_target_unavailable",
                "configured target Share is offline or reconnecting",
                serde_json::json!({ "targetShareId": resolution.target_share_id }),
                if trace.first().is_some_and(|a| a.outcome == "offline") {
                    refusals::Cause::Offline(false)
                } else {
                    refusals::Cause::Unavailable
                },
            ),
            None,
            None,
        )
    };
    if trace.len() > 1
        && let Some(identity) = parts.extensions.get::<UnifiedIdentity>()
    {
        let local = if response.extensions().get::<share_queue::Busy>().is_some() {
            Some(refusals::Cause::Busy)
        } else if response
            .extensions()
            .get::<LocalRequestedModelBlocked>()
            .is_some()
        {
            Some(refusals::Cause::Blocked)
        } else {
            None
        };
        if let Some(cause) = local {
            let actor = &identity.actor;
            let id = target_share_id
                .as_deref()
                .unwrap_or(&trace[0].target_share_id);
            response = refusals::tag(response, &parts, (id, &actor.user_id, &actor.email), cause);
        }
    }
    // Direct returns above always follow a real answer, which is never settled.
    Box::pin(refusals::settle(
        state,
        &mut response,
        candidates
            .iter()
            .map(|c| (c.target_share_id.as_str(), c.subdomain.as_str())),
        &trace,
        &inactive,
        cooldown,
    ))
    .await;
    refusals::summarize(&mut response, &trace, &reasons, Some(resolution));
    ResolvedModelRouteExecution {
        response,
        attempts: trace,
        target_share_id,
        position,
        continued_search,
    }
}

/// Hands a request to the selected Share exactly as a direct connection would.
///
/// The inference path and the passthrough catalog path both go through here, so
/// the two cannot drift apart: same Host rewrite, same cookie strip, same
/// `proxy_handler`. Past this point nothing distinguishes the request from one
/// that arrived on the Share's own subdomain — same route, same backend, same
/// edge ACL, same IngressContext, same response scrubbing.
async fn forward_to_selected_share(
    state: ServerState,
    peer: SocketAddr,
    mut parts: axum::http::request::Parts,
    body: Body,
    resolution: &UserModelRouteResolution,
) -> Response {
    let selected_host = format!("{}.{}", resolution.subdomain, state.config.tunnel_domain);
    let Ok(selected_host) = HeaderValue::from_str(&selected_host) else {
        return unified_api_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "user_model_route_target_unavailable",
            "configured target Share has an invalid host",
            serde_json::json!({ "targetShareId": resolution.target_share_id }),
        );
    };
    parts.headers.insert(header::HOST, selected_host);
    // The regional Router session cookie is scoped to the tunnel domain. The
    // unified inference host is API-key-only, so never let an explicitly
    // credentialed browser request carry that session into a selected Share.
    parts.headers.remove(header::COOKIE);
    let mut request = Request::from_parts(parts, body);
    let context = BodyContext::attach(&mut request, peer);
    context.stage("share_selected", None);
    context.finish(proxy_handler_inner(state, peer, request).await)
}

async fn lookup_account_key(
    state: &ServerState,
    client_ip: &str,
    token: &str,
    hash: &str,
    catalog: bool,
) -> Result<KeyLookup<UserApiTokenPrincipal>, AppError> {
    // Not a lookup: the same key is valid at another address, so its verdict
    // here must never be remembered.
    if let Err(reason) = KeySite::Gateway.check_type(token) {
        return Ok(Err(reason));
    }
    state
        .abuse
        .lookup(
            client_ip,
            hash,
            state
                .store
                .lookup_key_for_request(hash, "share:invoke", catalog),
        )
        .await
}

async fn authenticate_user_model_request(
    state: &ServerState,
    headers: &HeaderMap,
    client_ip: &str,
    path: &str,
    catalog: bool,
) -> Result<UnifiedIdentity, Response> {
    let reject = |reason: KeyError| reason.response(&state.config, KeySite::Gateway, path);
    let Some(token) = crate::api::extract_router_api_token(headers) else {
        return Err(reject(KeyError::Missing));
    };
    let hash = crate::store::hash_token(token);
    match lookup_account_key(state, client_ip, token, &hash, catalog).await {
        Ok(Ok(actor)) if actor.client_binding.is_some() => Err(reject(KeyError::ShareRestricted)),
        Ok(Ok(actor)) => Ok(UnifiedIdentity { actor, hash }),
        Ok(Err(reason)) => Err(reject(reason)),
        Err(crate::error::AppError::Unauthorized(_)) => Err(unified_api_error_response(
            StatusCode::FORBIDDEN,
            "user_api_token_scope_forbidden",
            "This key cannot use Shares. 这把 Key 无法调用 Share。",
            serde_json::json!({}),
        )),
        Err(error) => Err(error.into_response()),
    }
}

fn policy_model<'a>(
    context: &'a BodyContext,
    app: &str,
    path: &str,
    decoded: &[u8],
) -> Option<&'a str> {
    context
        .inspected_model
        .get_or_init(|| extract_user_model_request_model(app, path, decoded))
        .as_deref()
}

pub(crate) fn extract_user_model_request_model(
    app_type: &str,
    path: &str,
    body: &[u8],
) -> Option<String> {
    if app_type == "gemini" {
        let encoded_model = path
            .split('?')
            .next()
            .unwrap_or(path)
            .split_once("/models/")?
            .1
            .split(':')
            .next()
            .unwrap_or_default()
            .trim();
        let model = percent_encoding::percent_decode_str(encoded_model)
            .decode_utf8()
            .ok()?;
        return normalize_extracted_user_model(&model);
    }
    crate::proxy_request_body::json_model(&crate::proxy_request_body::json_fields(body)?)
}

fn normalize_extracted_user_model(model: &str) -> Option<String> {
    let model = model.trim();
    (!model.is_empty() && model.chars().count() <= 200 && !model.chars().any(char::is_control))
        .then(|| model.to_string())
}

fn gemini_action(path: &str) -> Option<&str> {
    path.split('?')
        .next()?
        .rsplit_once(':')
        .map(|(_, action)| action)
}

/// The Agent shown on the live ticker and stored on the request log for this
/// request (display only; see [`crate::agent_detect::display_agent`]).
fn request_display_agent(
    state: &ServerState,
    parts: &axum::http::request::Parts,
) -> Option<crate::agent_detect::AgentKey> {
    let path = parts.uri.path();
    crate::agent_detect::display_agent(
        &parts.extensions,
        infer_model_api_app(path).as_deref(),
        path,
        &parts.headers,
        state.store.agent_detect.mode() != crate::agent_detect::policy::DetectionMode::Off,
    )
}

// Direct Share display, CORS and inference accounting also cover these
// legacy paths. They are not routable through the unified gateway.
fn infer_model_api_app(path: &str) -> Option<String> {
    infer_user_model_request_app(path).or_else(|| {
        let path = path.split('?').next()?.trim_matches('/');
        matches!(path, "v1/completions" | "v1/embeddings").then(|| "codex".into())
    })
}

fn infer_user_model_request_app(path: &str) -> Option<String> {
    let path = path
        .split('?')
        .next()
        .unwrap_or(path)
        .trim_start_matches('/')
        .trim_end_matches('/');
    match path {
        // count_tokens carries a mandatory `model` in its body, so it routes by
        // exactly the same rule as an inference call. Claude CLIs call it before
        // sending a request; leaving it out made the unified host 404 where a
        // direct Share connection succeeds.
        "v1/messages" | "v1/messages/count_tokens" => return Some("claude".to_string()),
        "v1/responses" | "v1/chat/completions" | "v1/images/generations" => {
            return Some("codex".to_string());
        }
        _ => {}
    }
    let model_action = [
        "v1beta/models/",
        "gemini/v1beta/models/",
        "gemini/v1/models/",
        "v1/models/",
    ]
    .into_iter()
    .find_map(|prefix| path.strip_prefix(prefix))?;
    let (model, action) = model_action.rsplit_once(':')?;
    if model.is_empty()
        || !matches!(
            action,
            "generateContent"
                | "streamGenerateContent"
                | "countTokens"
                | "embedContent"
                | "batchEmbedContents"
        )
    {
        return None;
    }
    Some("gemini".to_string())
}

fn unified_model_list_app(path: &str, headers: &HeaderMap) -> Option<&'static str> {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    match path.trim_end_matches('/') {
        "/v1/models" => {
            for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
                if key == "app" {
                    match value.as_ref() {
                        "claude" => return Some("claude"),
                        "codex" => return Some("codex"),
                        "gemini" => return Some("gemini"),
                        _ => {}
                    }
                }
            }
            Some(if headers.contains_key("anthropic-version") {
                "claude"
            } else {
                "codex"
            })
        }
        "/v1beta/models" | "/gemini/v1beta/models" | "/gemini/v1/models" => Some("gemini"),
        _ => None,
    }
}

const USER_MODEL_ROUTE_TEST_BODY_LIMIT: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct UserModelRouteTestProbe {
    pub app_type: String,
    pub requested_model: String,
    pub path: String,
    pub body: String,
    /// Test the rule this Agent's requests would hit; `None` is the default
    /// layer. Set by the caller after building the probe.
    pub agent: Option<crate::agent_detect::AgentKey>,
}

impl UserModelRouteTestProbe {
    pub fn for_agent(mut self, agent: Option<crate::agent_detect::AgentKey>) -> Self {
        use crate::agent_detect::AgentKey;
        self.agent = agent;
        if self.app_type == "codex"
            && matches!(agent, Some(AgentKey::CodeBuddy | AgentKey::WorkBuddy))
        {
            self.path = "/v1/chat/completions".into();
            self.body = serde_json::json!({
                "model": self.requested_model,
                "messages": [{"role":"user","content":"Hello"}],
                "max_tokens": 32,
            })
            .to_string();
        }
        self
    }
}

pub fn build_user_model_route_test_probe(
    app_type: &str,
    requested_model: &str,
) -> Result<UserModelRouteTestProbe, AppError> {
    let app_type = match app_type.trim().to_ascii_lowercase().as_str() {
        "claude" | "codex" | "gemini" => app_type.trim().to_ascii_lowercase(),
        _ => return Err(AppError::BadRequest("unsupported Share App".into())),
    };
    let requested_model = requested_model.trim();
    if requested_model.is_empty() {
        return Err(AppError::BadRequest("a non-empty model is required".into()));
    }
    if requested_model == "*" {
        return Err(AppError::BadRequest(
            "test model must be a callable model name, not *".into(),
        ));
    }
    if requested_model.chars().count() > 200 || requested_model.chars().any(char::is_control) {
        return Err(AppError::BadRequest(
            "model must be 200 characters or fewer and contain no control characters".into(),
        ));
    }
    let requested_model = requested_model.to_string();
    let (path, body) = match app_type.as_str() {
        "claude" => (
            "/v1/messages".to_string(),
            serde_json::json!({
                "model": requested_model,
                "max_tokens": 32,
                "messages": [{ "role": "user", "content": "Hello" }],
            })
            .to_string(),
        ),
        "gemini" => {
            let encoded = percent_encoding::utf8_percent_encode(
                &requested_model,
                percent_encoding::NON_ALPHANUMERIC,
            )
            .to_string();
            (
                format!("/v1beta/models/{encoded}:generateContent"),
                serde_json::json!({
                    "contents": [{ "parts": [{ "text": "Hello" }] }],
                    "generationConfig": { "maxOutputTokens": 32 },
                })
                .to_string(),
            )
        }
        _ => (
            "/v1/responses".to_string(),
            serde_json::json!({
                "model": requested_model,
                "input": "Hello",
                "max_output_tokens": 32,
            })
            .to_string(),
        ),
    };
    Ok(UserModelRouteTestProbe {
        app_type,
        requested_model,
        path,
        body,
        agent: None,
    })
}

fn shell_quote_for_curl(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

pub fn unified_model_test_curl(base_url: &str, probe: &UserModelRouteTestProbe) -> String {
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}{}", probe.path);
    let auth = match probe.app_type.as_str() {
        "claude" => "x-api-key: <YOUR_API_KEY>",
        "gemini" => "x-goog-api-key: <YOUR_API_KEY>",
        _ => "Authorization: Bearer <YOUR_API_KEY>",
    };
    let mut lines = vec![
        "curl -sS \\".to_string(),
        format!("  {} \\", shell_quote_for_curl(&url)),
        format!("  -H {} \\", shell_quote_for_curl(auth)),
    ];
    if probe.app_type == "claude" {
        lines.push(format!(
            "  -H {} \\",
            shell_quote_for_curl("anthropic-version: 2023-06-01")
        ));
    }
    lines.push(format!(
        "  -H {} \\",
        shell_quote_for_curl("content-type: application/json")
    ));
    lines.push(format!("  -d {}", shell_quote_for_curl(&probe.body)));
    lines.join("\n")
}

pub async fn execute_user_model_route_test(
    state: ServerState,
    peer: SocketAddr,
    user_id: &str,
    user_email: &str,
    probe: &UserModelRouteTestProbe,
    mode: crate::models::ModelRouteTestMode,
    expected_revision: Option<u64>,
    deadline: tokio::time::Instant,
) -> Result<UserModelRouteTestOutcome, AppError> {
    execute_user_model_route_test_inner(
        state,
        peer,
        user_id,
        user_email,
        probe,
        mode,
        expected_revision,
        deadline,
    )
    .await
}

/// 404 `user_model_route_not_configured`. For an Agent layer the details also
/// carry `agentKey` and `strict` (plan §5.4 item 4): `strict` is true when the
/// layer has its own rules for this protocol, so the UI can say the default
/// layer was skipped on purpose. Read only here, on the error path.
/// `requested_model` is `None` for the model catalog, which names no model.
pub(crate) async fn model_route_not_configured(
    state: &ServerState,
    user_id: &str,
    email: &str,
    app_type: &str,
    requested_model: Option<&str>,
    agent: Option<crate::agent_detect::AgentKey>,
    language: Option<&HeaderValue>,
) -> AppError {
    let mut details = serde_json::json!({ "appType": app_type });
    if let Some(model) = requested_model {
        details["requestedModel"] = serde_json::json!(model);
    }
    let c = state.store.conn.lock().await;
    if let Some(agent) = agent {
        details["agentKey"] = serde_json::json!(agent.as_str());
        match crate::store::agent_layer_owns_app(&c, user_id, agent, app_type) {
            Ok(strict) => details["strict"] = serde_json::json!(strict),
            Err(error) => return error,
        }
    }
    let count = AppStore::eligible_model_route_share_count(&c, user_id, email, app_type)
        .unwrap_or_default();
    refusals::no_route(state, c, user_id, app_type, count, language, details).await
}

pub(crate) fn model_route_test_timeout() -> AppError {
    AppError::Coded {
        status: StatusCode::GATEWAY_TIMEOUT,
        code: "user_model_route_test_timeout",
        message: "unified model test timed out; result unknown and usage may have occurred".into(),
        details: serde_json::json!({ "incomplete": true, "mayHaveUsage": true }),
    }
}

async fn execute_user_model_route_test_inner(
    state: ServerState,
    peer: SocketAddr,
    user_id: &str,
    user_email: &str,
    probe: &UserModelRouteTestProbe,
    mode: crate::models::ModelRouteTestMode,
    expected_revision: Option<u64>,
    deadline: tokio::time::Instant,
) -> Result<UserModelRouteTestOutcome, AppError> {
    use crate::models::{ModelRouteBodyState, ModelRouteTestMode};
    if tokio::time::Instant::now() >= deadline {
        return Err(model_route_test_timeout());
    }
    let started = Instant::now();
    let sequence = state.store.model_route_runtime.next_sequence();
    if mode == ModelRouteTestMode::SavedRoute && expected_revision.is_none() {
        return Err(AppError::UnprocessableEntity(
            "saved_route requires expectedRevision".into(),
        ));
    }
    let (resolution, mut execution) = tokio::time::timeout_at(deadline, async {
        let resolution = match state
            .store
            .resolve_agent_model_route(
                user_id,
                user_email,
                &probe.app_type,
                &probe.requested_model,
                probe.agent,
                expected_revision,
                None,
            )
            .await?
        {
            Some(resolution) => resolution,
            None => {
                return Err(model_route_not_configured(
                    &state,
                    user_id,
                    user_email,
                    &probe.app_type,
                    Some(&probe.requested_model),
                    probe.agent,
                    None,
                )
                .await);
            }
        };
        if mode == ModelRouteTestMode::Primary {
            if let Some(reason) = resolution.primary_unavailable {
                return Err(reason.error(&resolution.target_share_id, &probe.app_type));
            }
            let target_active = state
                .proxy
                .route_by_share_id(&resolution.target_share_id)
                .await
                .is_some_and(|route| route.subdomain() == resolution.subdomain);
            if !target_active {
                return Err(AppError::Coded {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    code: "user_model_route_target_unavailable",
                    message: "configured target Share is offline or reconnecting".into(),
                    details: serde_json::json!({ "targetShareId": resolution.target_share_id }),
                });
            }
        }

        let mut parts = axum::http::Request::new(Body::from(probe.body.clone()))
            .into_parts()
            .0;
        parts.method = axum::http::Method::POST;
        parts.uri = probe
            .path
            .parse()
            .map_err(|_| AppError::Internal("invalid unified model test path".into()))?;
        parts.headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        parts
            .extensions
            .insert(DashboardProbe(user_email.to_owned()));
        if probe.app_type == "claude" {
            parts.headers.insert(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static("2023-06-01"),
            );
        }

        if tokio::time::Instant::now() >= deadline {
            return Err(model_route_test_timeout());
        }
        if mode == ModelRouteTestMode::SavedRoute {
            state
                .store
                .model_route_runtime
                .admit_diagnostic(user_id)
                .map_err(|retry_after_secs| AppError::RateLimited {
                    message: "saved route diagnostic limit reached".into(),
                    retry_after_secs,
                })?;
            if let Some(sequence) = sequence {
                state
                    .store
                    .begin_user_model_route_observation(&resolution, sequence);
            }
        }
        let execution = if mode == ModelRouteTestMode::SavedRoute {
            execute_resolved_model_route(
                &state,
                peer,
                parts,
                Bytes::from(probe.body.clone()),
                &resolution,
                &probe.app_type,
                &probe.requested_model,
            )
            .await
        } else {
            let response = forward_to_selected_share(
                state.clone(),
                peer,
                parts,
                Body::from(probe.body.clone()),
                &resolution,
            )
            .await;
            ResolvedModelRouteExecution {
                response,
                attempts: vec![],
                target_share_id: Some(resolution.target_share_id.clone()),
                position: Some(0),
                continued_search: false,
            }
        };
        Ok::<_, AppError>((resolution, execution))
    })
    .await
    .map_err(|_| model_route_test_timeout())??;
    let response = std::mem::replace(&mut execution.response, Response::new(Body::empty()));
    let status = response.status();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            Some([name.as_str().to_string(), value.to_str().ok()?.to_string()])
        })
        .collect::<Vec<_>>();
    let (raw, body_state) = read_model_route_test_preview(response.into_body(), deadline).await;
    let body_truncated = body_state != ModelRouteBodyState::Complete;
    let body_text = String::from_utf8_lossy(&raw).into_owned();
    if mode == ModelRouteTestMode::SavedRoute {
        if let Some(sequence) = sequence {
            let mut observation =
                execution.observation(&resolution, sequence, "diagnostic", Some(body_state));
            observation.status_code = status.as_u16();
            // Pure memory bookkeeping also records body timeouts after deadline.
            state
                .store
                .record_user_model_route_observation(&resolution, sequence, observation);
        }
    }
    let duration_ms = started.elapsed().as_millis() as u64;
    Ok(UserModelRouteTestOutcome {
        success: status.is_success() && !body_truncated,
        matched_agent: resolution.agent_key,
        inherited: resolution.inherited,
        target_share_id: execution.target_share_id,
        revision: resolution.revision,
        route_id: resolution.route_id,
        attempts: execution.attempts,
        body_state,
        matched_wildcard: resolution.matched_wildcard,
        status_code: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or("").to_string(),
        headers,
        body_text,
        body_truncated,
        duration_ms,
        error: if body_truncated {
            Some("response incomplete; usage may have occurred".into())
        } else if status.is_success() {
            None
        } else {
            Some(format!(
                "upstream returned {status} {}",
                status.canonical_reason().unwrap_or("")
            ))
        },
    })
}

async fn read_model_route_test_preview(
    body: Body,
    deadline: tokio::time::Instant,
) -> (Vec<u8>, crate::models::ModelRouteBodyState) {
    use crate::models::ModelRouteBodyState;
    let mut stream = body.into_data_stream();
    let mut preview = Vec::new();
    loop {
        match tokio::time::timeout_at(deadline, stream.next()).await {
            Err(_) => return (preview, ModelRouteBodyState::Timeout),
            Ok(None) => return (preview, ModelRouteBodyState::Complete),
            Ok(Some(Err(_))) => return (preview, ModelRouteBodyState::ReadError),
            Ok(Some(Ok(chunk))) => {
                let remaining = USER_MODEL_ROUTE_TEST_BODY_LIMIT - preview.len();
                preview.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                if chunk.len() > remaining {
                    return (preview, ModelRouteBodyState::Truncated);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct UserModelRouteTestOutcome {
    pub success: bool,
    /// The layer of the rule that matched; `None` is the default layer.
    pub matched_agent: Option<crate::agent_detect::AgentKey>,
    pub inherited: bool,
    pub target_share_id: Option<String>,
    pub revision: u64,
    pub route_id: String,
    pub attempts: Vec<crate::models::ModelRouteAttempt>,
    pub body_state: crate::models::ModelRouteBodyState,
    pub matched_wildcard: bool,
    pub status_code: u16,
    pub status_text: String,
    pub headers: Vec<[String; 2]>,
    pub body_text: String,
    pub body_truncated: bool,
    pub duration_ms: u64,
    pub error: Option<String>,
}

fn unified_api_error_response(
    status: StatusCode,
    code: &'static str,
    message: &str,
    details: Value,
) -> Response {
    let mut response = json_response(
        status,
        serde_json::json!({
            "message": message,
            "code": code,
            "details": details,
            "error": {
                "message": message,
                "type": code,
                "code": code,
            }
        }),
    );
    response
        .headers_mut()
        .insert("x-share-router-error", HeaderValue::from_static("true"));
    response
}

pub(crate) fn with_unified_api_cors(mut response: Response) -> Response {
    response.headers_mut().remove(header::SET_COOKIE);
    response
        .headers_mut()
        .remove(header::ACCESS_CONTROL_ALLOW_CREDENTIALS);
    // A kept-open answer must also stay uncompressed on its way out, or a proxy
    // in front may hold back the blanks that keep it alive.
    let cache = if response.extensions().get::<long_answer::Open>().is_some() {
        long_answer::CACHE
    } else {
        "no-store"
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response.headers_mut().insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static(
            "x-request-id, x-tokenswitch-request-id, x-tokenswitch-ingress-request-id, x-tokenswitch-error-code, x-tokenswitch-error-scope, x-share-router-error, retry-after",
        ),
    );
    if response.headers().contains_key("x-tokenswitch-billing") {
        response.headers_mut().append(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("x-tokenswitch-billing, x-tokenswitch-order-id"),
        );
    }
    response
}

pub(crate) fn unified_api_preflight_response(request_headers: &HeaderMap) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NO_CONTENT;
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    let allow_headers = request_headers
        .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
        .cloned()
        .unwrap_or_else(|| {
            HeaderValue::from_static(
                "authorization, content-type, x-api-key, x-goog-api-key, anthropic-version",
            )
        });
    response
        .headers_mut()
        .insert(header::ACCESS_CONTROL_ALLOW_HEADERS, allow_headers);
    response.headers_mut().insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
    response.headers_mut().append(
        header::VARY,
        HeaderValue::from_static("Access-Control-Request-Headers"),
    );
    response
}

fn is_browser_share_model_api_path(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    if matches!(*method, Method::GET | Method::OPTIONS) && model_list::is_path(path) {
        return true;
    }
    matches!(*method, Method::POST | Method::OPTIONS) && infer_model_api_app(path).is_some()
}

pub(crate) async fn is_direct_share_host(state: &ServerState, host: &str) -> bool {
    let Some(subdomain) = subdomain_for_host(host, &state.config.tunnel_domain) else {
        return false;
    };
    if subdomain == "api" {
        return false;
    }
    if let Some(route) = state
        .proxy
        .backend_for_host(host, &state.config.tunnel_domain)
        .await
    {
        return route.is_share();
    }
    // Offline/reconnecting Share errors must be readable too. This indexed
    // existence query is only used when no active route can classify the host.
    state
        .store
        .has_share_api_subdomain(&subdomain)
        .await
        .unwrap_or(false)
}

pub(crate) async fn is_direct_share_model_api_request(
    state: &ServerState,
    host: &str,
    method: &axum::http::Method,
    path: &str,
) -> bool {
    if !is_browser_share_model_api_path(method, path) {
        return false;
    }
    is_direct_share_host(state, host).await
}

pub fn proxy_handler(
    state: State<ServerState>,
    peer: ConnectInfo<SocketAddr>,
    req: Request,
) -> futures_util::future::BoxFuture<'static, Response> {
    Box::pin(proxy_handler_unboxed(state, peer, req))
}

pub(crate) async fn proxy_handler_unboxed(
    State(state): State<ServerState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut req: Request,
) -> Response {
    let context = BodyContext::attach(&mut req, peer);
    if responses_ws::requested(&req) {
        return context.finish(responses_ws::upgrade(state, peer, req, false).await);
    }
    context.finish(long_answer::run(state, peer, req, false).await)
}

/// A Token order already has a dispatch. It must never re-enter the WebSocket
/// upgrade or the outer handler that can start a new order.
pub(crate) async fn forward_market(
    state: ServerState,
    peer: SocketAddr,
    mut req: Request,
) -> Response {
    let context = BodyContext::attach(&mut req, peer);
    context.finish(proxy_handler_inner(state, peer, req).await)
}

#[derive(Clone)]
struct DashboardProbe(String);

// Use the same binding, abuse checks and live ACL for an active tunnel and
// a Share that only has its database registration left.
async fn authenticate_share(
    state: &ServerState,
    parts: &axum::http::request::Parts,
    body: &mut Body,
    user_ip: &str,
    (share_id, installation, subdomain): (&str, Option<&str>, &str),
    error_capture: &StdMutex<ShareErrorCapture>,
    shared: bool,
) -> Result<(UserApiTokenPrincipal, Option<i64>, ShareAdmission), Response> {
    let path = parts.uri.path();
    let path_and_query = parts.uri.path_and_query().map_or(path, |v| v.as_str());
    let simple_response = |status, reason: &str| {
        error_capture
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .simple(status, reason)
    };
    let reject = |reason: KeyError| reason.response(&state.config, KeySite::Share, path);
    let probe = parts.extensions.get::<DashboardProbe>();
    let Some(user_token) =
        crate::api::extract_router_api_token(&parts.headers).or_else(|| probe.map(|_| ""))
    else {
        return Err(reject(KeyError::Missing));
    };
    let hash = crate::store::hash_token(user_token);
    let verified = parts
        .extensions
        .get::<UnifiedIdentity>()
        .filter(|v| v.hash == hash);
    let resolution = if let Some(probe) = probe {
        state.store.probe_actor(&probe.0).await
    } else if user_token.starts_with(diagnostic::PREFIX) {
        if parts.headers.contains_key("content-encoding")
            || parts.extensions.get::<ModelRouteDispatch>().is_some()
        {
            return Err(simple_response(StatusCode::FORBIDDEN, "diagnostic-scope"));
        }
        let Some(grant) = state
            .proxy
            .diagnostics
            .take(user_token, share_id, path_and_query)
            .await
        else {
            return Err(simple_response(
                StatusCode::UNAUTHORIZED,
                "diagnostic-expired",
            ));
        };
        if let Some(email) = grant.probe_email {
            state.store.probe_actor(&email).await
        } else {
            if parts.method != axum::http::Method::POST {
                return Err(simple_response(StatusCode::FORBIDDEN, "diagnostic-scope"));
            }
            let body_context = parts.extensions.get::<Arc<BodyContext>>().unwrap();
            let bytes = match read_proxy_request_body(
                state,
                body_context,
                &parts.headers,
                std::mem::take(body),
                path,
                "diagnostic",
            )
            .await
            {
                Ok(bytes) => bytes,
                Err(error) => return Err(body_context.error_response(&error, false)),
            };
            if !grant.matches(&bytes) {
                return Err(simple_response(StatusCode::FORBIDDEN, "diagnostic-model"));
            }
            *body = Body::from(bytes);
            state
                .store
                .lookup_user_api_token_hash(&grant.parent, "share:invoke")
                .await
        }
    } else if let Some(verified) = verified {
        Ok(Ok(verified.actor.clone()))
    } else if let Some(encoded) = user_token.strip_prefix(client_connection::SHARE_KEY_PREFIX) {
        // A derived key is only valid for its original Share binding.
        let scoped = client_connection::bound_hash(
            &hash,
            installation.unwrap_or_default(),
            share_id,
            subdomain,
        );
        state
            .abuse
            .lookup(
                user_ip,
                &scoped,
                client_connection::invocation_principal(
                    state,
                    installation,
                    subdomain,
                    share_id,
                    encoded,
                    &scoped,
                ),
            )
            .await
    } else {
        lookup_account_key(
            state,
            user_ip,
            user_token,
            &hash,
            parts.extensions.get::<ModelList>().is_some(),
        )
        .await
    };
    let mut principal = match resolution {
        Ok(Ok(principal)) => principal,
        Ok(Err(reason @ (KeyError::DailyLimit(_) | KeyError::ShareRestricted))) => {
            return Err(reject(reason));
        }
        Ok(Err(_)) if user_token.starts_with(diagnostic::PREFIX) => {
            return Err(simple_response(
                StatusCode::UNAUTHORIZED,
                "invalid-router-api-token",
            ));
        }
        Ok(Err(reason)) => return Err(reject(reason)),
        Err(err) => {
            warn!(method=%parts.method, path=%log_path(path_and_query), share_id, client_ip=user_ip, error=%err, "proxy request rejected: router api token authentication failed");
            return Err(simple_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "router-api-token-lookup-failed",
            ));
        }
    };
    if !principal.allows(share_id) {
        return Err(reject(KeyError::ShareRestricted));
    }
    if let Some(binding) = &principal.client_binding {
        let Some(installation) = installation else {
            return Err(reject(KeyError::Inactive));
        };
        if binding != &client_connection::binding(installation, share_id, subdomain)
            || !client_connection::active_owner(
                state,
                installation,
                &principal.email,
                share_id,
                subdomain,
            )
            .await
        {
            return Err(reject(KeyError::Inactive));
        }
    }
    let access = state
        .store
        .share_invocation_access_checked(
            &principal.email,
            share_id,
            share_request_app(parts).as_deref(),
            verified.map(|v| {
                (
                    v.hash.as_str(),
                    v.actor.user_id.as_str(),
                    &mut principal.has_daily_limit,
                    parts.extensions.get::<ModelList>().is_some(),
                )
            }),
            shared,
        )
        .await;
    let access = match access {
        Ok(Err(reason)) => return Err(reject(reason)),
        Ok(Ok(access)) => Ok(access),
        Err(e) => Err(e),
    };
    if let Ok((_, scope, _)) = &access {
        let mut capture = error_capture.lock().unwrap_or_else(|p| p.into_inner());
        capture.history_scope = *scope;
        capture.caller_email = Some(principal.email.clone());
        capture.skip = !is_llm_inference_request(&parts.method, path);
    }
    match access {
        Ok((true, scope, admission)) => {
            long_answer::authenticated(parts, &hash);
            Ok((principal, scope, admission))
        }
        Ok((false, _, _)) => {
            // A rented-out account goes on to the refusal below, which names
            // the rental only to people who may know about this Share.
            if let Err(error) = state
                .store
                .ensure_not_blocked(share_id, &principal.email)
                .await
                && error.code() != Some(crate::share_daily::whole::RENTED)
            {
                if let AppError::Coded {
                    status,
                    code,
                    message,
                    details,
                } = error
                {
                    let mut response = unified_api_error_response(status, code, &message, details);
                    response
                        .headers_mut()
                        .insert("x-tokenswitch-error-code", HeaderValue::from_static(code));
                    response.headers_mut().insert(
                        "x-tokenswitch-error-scope",
                        HeaderValue::from_static("share"),
                    );
                    return Err(response);
                }
                return Err(error.into_response());
            }
            Err(refusals::tag(
                simple_response(StatusCode::FORBIDDEN, "share-not-authorized-for-user"),
                parts,
                (share_id, &principal.user_id, &principal.email),
                refusals::Cause::Access,
            ))
        }
        Err(AppError::Unauthorized(_)) if verified.is_some() => {
            Err(KeyError::Invalid.response(&state.config, KeySite::Gateway, path))
        }
        Err(err @ AppError::Unauthorized(_)) => Err(err.into_response()),
        Err(err) => {
            warn!(method=%parts.method, path=%log_path(path_and_query), share_id, user_email=%principal.email, error=%err, "proxy request rejected: share acl lookup failed");
            Err(simple_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "share-acl-lookup-failed",
            ))
        }
    }
}

async fn check_share_policy(
    state: &ServerState,
    parts: &axum::http::request::Parts,
    share_id: &str,
    user_ip: &str,
    error_capture: &StdMutex<ShareErrorCapture>,
) -> Result<(), Response> {
    let path = parts.uri.path();
    if share_request_app(parts).as_deref() == Some("gemini") {
        match state
            .store
            .gemini_share_allows(share_id, gemini_action(path))
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return Err(error_capture
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .simple(
                        StatusCode::BAD_REQUEST,
                        "unsupported-gemini-binding-or-method",
                    ));
            }
            Err(error) => return Err(error.into_response()),
        }
    }
    if parts
        .extensions
        .get::<crate::token_market::Dispatch>()
        .is_none()
        && (is_abuse_tracked_api_path(path) || parts.extensions.get::<ModelList>().is_some())
        && let Some(remaining) = state.share_abuse.ban_remaining(share_id, user_ip).await
    {
        warn!(
            method = %parts.method, path,
            share_id,
            client_ip = %user_ip,
            ban_remaining_secs = remaining.as_secs(),
            "proxy request rejected: client banned from Share"
        );
        let capture = error_capture
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        return Err(client_banned_response(remaining, &capture));
    }
    Ok(())
}

async fn check_request_secrets(
    state: &ServerState,
    parts: &axum::http::request::Parts,
    body: &mut Body,
    user: &str,
    share: &str,
) -> Result<Option<crate::secret_protection::Exposure>, Response> {
    let content = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if parts.method != axum::http::Method::POST
        || !(content.is_empty()
            || content.starts_with("text/")
            || content.contains("json")
            || content.starts_with("application/x-www-form-urlencoded"))
    {
        return Ok(None);
    }
    let path = parts.uri.path();
    let context = parts.extensions.get::<Arc<BodyContext>>().unwrap();
    let raw = read_proxy_request_body(
        state,
        context,
        &parts.headers,
        std::mem::take(body),
        path,
        "direct",
    )
    .await
    .map_err(|e| context.error_response(&e, false))?;
    let config = &state.config.proxy_stream;
    let decoded = context
        .decoded(
            &raw,
            &parts.headers,
            proxy_request_body_limit(path, config),
            config,
            &state.proxy.request_body_budget,
            "direct",
        )
        .await
        .map_err(|e| context.error_response(&e, false))?;
    *body = Body::from(raw);
    crate::secret_protection::share(&state.store, user, share, path, decoded).await
}

async fn check_model_block(
    state: &ServerState,
    parts: &axum::http::request::Parts,
    share: &str,
    body: &mut Body,
) -> Result<(), Response> {
    let path = parts.uri.path();
    if parts.method == axum::http::Method::POST
        && state.store.share_has_requested_model_blocks(share)
        && let Some(app) = infer_share_request_app(path)
    {
        let context = parts.extensions.get::<Arc<BodyContext>>().unwrap();
        let raw = read_proxy_request_body(
            state,
            context,
            &parts.headers,
            std::mem::take(body),
            path,
            "model_block",
        )
        .await
        .map_err(|e| context.error_response(&e, false))?;
        let decoded =
            inspect_proxy_request_body(state, context, &parts.headers, &raw, path, "model_block")
                .await
                .map_err(|e| context.error_response(&e, false))?;
        if let Some(model) = policy_model(context, &app, path, &decoded)
            && state.store.is_requested_model_blocked(share, &app, model)
        {
            return Err(requested_model_blocked_response(&app, model));
        }
        *body = Body::from(raw);
    }
    Ok(())
}

pub(crate) fn chinese(language: Option<&HeaderValue>) -> bool {
    language
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.get(..2))
        .is_some_and(|s| s.eq_ignore_ascii_case("zh"))
}

fn dashboard_test(peer: SocketAddr, headers: &HeaderMap) -> bool {
    peer.ip().is_loopback()
        && headers
            .get("x-tokenswitch-dashboard-test")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn proxy_handler_inner(
    state: ServerState,
    peer: SocketAddr,
    req: Request,
) -> futures_util::future::BoxFuture<'static, Response> {
    Box::pin(proxy_handler_inner_unboxed(state, peer, req))
}

pub(crate) async fn proxy_handler_inner_unboxed(
    state: ServerState,
    peer: SocketAddr,
    req: Request,
) -> Response {
    let (mut parts, body) = req.into_parts();
    let display_agent = request_display_agent(&state, &parts);
    proxy_request(state, peer, &mut parts, body, display_agent).await
}

async fn proxy_request(
    state: ServerState,
    peer: SocketAddr,
    parts: &mut axum::http::request::Parts,
    mut body: Body,
    display_agent: Option<crate::agent_detect::AgentKey>,
) -> Response {
    long_answer::skip_freehand(parts, display_agent);
    let body_context = parts.extensions.get::<Arc<BodyContext>>().unwrap().clone();
    let model_route_dispatch = parts.extensions.get::<ModelRouteDispatch>().cloned();
    let method = parts.method.clone();
    let host = parts
        .headers
        .get("host")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let path = parts.uri.path().to_string();
    if is_inference(&method, &path)
        || parts
            .extensions
            .get::<crate::token_market::Dispatch>()
            .is_some()
    {
        crate::shutdown::mark_inference();
    }
    let move_window = parts
        .extensions
        .get::<crate::online_client_market::moves::Window>();
    if path.starts_with("/web-api/market/move/") && move_window.is_none() {
        return simple_response(StatusCode::NOT_FOUND, "not-found");
    }
    // The `/_ctl/*` namespace is reserved for the server→client control-plane
    // RPC, which the server reaches by connecting directly to the tunnel
    // backend (bypassing this handler). Inbound public traffic must never be
    // proxied into it, otherwise an external caller could try to drive the
    // client's control API. Reject before any routing happens.
    if path.starts_with("/_ctl/") || path == "/_ctl" {
        return simple_response(StatusCode::NOT_FOUND, "not-found");
    }
    // A market request is rebuilt in process, without the buyer's headers.
    let client_metadata = parts
        .extensions
        .get::<crate::token_market::Dispatch>()
        .map(|d| d.origin.clone())
        .unwrap_or_else(|| crate::client_meta::extract_client_metadata(&parts.headers, peer));
    let user_ip = client_metadata
        .ip
        .clone()
        .unwrap_or_else(|| peer.ip().to_string());
    let user_country = client_metadata.country_code.as_deref().unwrap_or("-");
    let user_asn = trusted_asn_header(&parts.headers, peer);
    let user_agent = header_str(&parts.headers, "user-agent");
    let is_internal_share_router_path = is_internal_share_router_path(&path);
    let is_share_router_probe = parts
        .headers
        .get("x-share-router-probe")
        .and_then(|value| value.to_str().ok())
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
        && path == "/_share-router/health";
    let is_dashboard_test = dashboard_test(peer, &parts.headers);
    let request_source = if is_dashboard_test {
        "dashboard_test"
    } else if is_share_router_probe {
        "health_probe"
    } else if is_internal_share_router_path {
        "internal"
    } else {
        "user"
    };
    let error_capture = StdMutex::new(ShareErrorCapture::request(&state, parts, request_source));
    let simple_response = |status: StatusCode, reason: &str| {
        error_capture
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .simple(status, reason)
    };
    if !host_matches_tunnel_domain(&host, &state.config.tunnel_domain) {
        tracing::debug!(
            method = %method,
            host = %host,
            path = %log_path(&path_and_query),
            tunnel_domain = %state.config.tunnel_domain,
            client_ip = %user_ip,
            client_country = %user_country,
            client_asn = %user_asn,
            user_agent = %user_agent,
            "proxy request ignored: host outside tunnel domain"
        );
        return simple_response(StatusCode::NOT_FOUND, "not-found");
    }

    let hostname_label = subdomain_for_host(&host, &state.config.tunnel_domain);
    if let Some(op) = path.strip_prefix("/web-api/lifecycle/operations/") {
        let Some(label) = hostname_label.as_deref() else {
            return simple_response(StatusCode::NOT_FOUND, "invalid-host");
        };
        let proof = parts
            .headers
            .get("x-client-operation")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if method != axum::http::Method::GET || proof.len() != 48 {
            return simple_response(StatusCode::NOT_FOUND, "invalid-operation");
        }
        let mut response = crate::store::client_lifecycle::poll(&state, label, op, proof)
            .await
            .into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        return response;
    }
    let mut alias = if let Some(label) = hostname_label
        .as_deref()
        .filter(|label| crate::online_client_market::rental_label(label))
    {
        match crate::online_client_market::alias(&state, label).await {
            Ok(Some((lease, installation, physical, status))) if status == "active" => {
                Some((lease, installation, physical))
            }
            Ok(Some((_, _, _, status))) if status == "starting" => {
                return crate::error::AppError::coded_conflict(
                    "lease_starting",
                    "Client workspace is starting",
                    serde_json::Value::Null,
                )
                .into_response();
            }
            Ok(Some(_)) => {
                return crate::error::AppError::Coded {
                    status: StatusCode::GONE,
                    code: "lease_ended",
                    message: "Client lease ended".into(),
                    details: serde_json::Value::Null,
                }
                .into_response();
            }
            Ok(None) => None,
            Err(e) => return e.into_response(),
        }
    } else {
        None
    };
    let lookup_host = alias
        .as_ref()
        .map(|(_, _, physical)| format!("{physical}.{}", state.config.tunnel_domain))
        .unwrap_or_else(|| host.clone());
    let route_subdomain = subdomain_for_host(&lookup_host, &state.config.tunnel_domain);
    let socket = parts.extensions.get::<responses_ws::Probe>().is_some()
        || parts.extensions.get::<responses_ws::Turn>().is_some();
    let share_request = request_source == "user"
        && (is_llm_inference_request(&method, &path) || socket)
        && parts
            .extensions
            .get::<crate::token_market::Dispatch>()
            .is_none()
        && (model_route_dispatch.is_none() || parts.extensions.get::<UnifiedIdentity>().is_some())
        && !crate::api::extract_router_api_token(&parts.headers)
            .is_some_and(|t| t.starts_with(diagnostic::PREFIX))
        && !hostname_label
            .as_deref()
            .is_some_and(crate::online_client_market::rental_label);
    let eligible = share_request && !socket;
    let mut lookup = state
        .proxy
        .route_for_host_request(&lookup_host, &state.config.tunnel_domain)
        .await;
    if matches!(lookup, RouteLookup::Reconnecting)
        && is_share_router_probe
        && let Some(subdomain) = route_subdomain.as_deref()
        && state.proxy.has_pending_route(subdomain).await
    {
        return empty_response(StatusCode::NO_CONTENT);
    }
    let mut offline = None;
    if !matches!(lookup, RouteLookup::Active(..))
        && let Some(subdomain) = route_subdomain.as_deref()
    {
        if share_request && is_allowed_direct_share_request(method.as_str(), &path) {
            offline = overflow::binding(&state, subdomain).await;
        }
        lookup = match recovery::lookup(
            &state,
            parts,
            &user_ip,
            &error_capture,
            (&lookup_host, subdomain),
            (lookup, offline.as_ref()),
            socket,
        )
        .await
        {
            Ok(found) => found,
            Err(response) => return response,
        };
    }
    let (mut route, route_inflight_guard) = match (lookup, offline) {
        (RouteLookup::Active(route, guard), _) => (route, guard),
        (_, Some(_)) if socket => {
            return overflow::offline(&path, false, "", None, StatusCode::SERVICE_UNAVAILABLE);
        }
        (_, Some(binding)) => {
            return Box::pin(overflow::no_route(&state, parts, body, &user_ip, binding)).await;
        }
        (RouteLookup::Reconnecting, None) => {
            warn!(method = %method, host = %host, path = %log_path(&path_and_query), client_ip = %user_ip,
                "proxy request deferred: registered tunnel is reconnecting");
            let capture = error_capture.lock().unwrap_or_else(|p| p.into_inner());
            return reconnecting_response(Some(&capture));
        }
        (RouteLookup::Unknown, None) => {
            warn!(method = %method, host = %host, path = %log_path(&path_and_query), client_ip = %user_ip,
                "proxy request rejected: unregistered subdomain");
            let response = simple_response(StatusCode::NOT_FOUND, "unregistered-subdomain");
            return refusals::unknown(&state.config, parts, response);
        }
    };
    let physical_subdomain = route.subdomain.clone();
    if let Some((_, installation, _)) = &alias {
        if !route.is_client_web() || route.installation_id() != Some(installation.as_str()) {
            return simple_response(StatusCode::NOT_FOUND, "lease-route-unavailable");
        }
        route.subdomain = hostname_label.clone().unwrap_or_default();
    }
    // Even a login redirect proves the public host was reached. The physical
    // host and its rent- alias share the same installation ID.
    state.proxy.record_client_request(&route, request_source);
    if route.is_client_web() && alias.is_none() {
        match client_lifecycle::binding(&state, &route, parts).await {
            Ok(Some(response)) => return response,
            Err(e) => return e.into_response(),
            Ok(None) => {}
        }
    }
    error_capture
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .share_id = route.share_id.clone();
    if is_internal_share_router_path
        && method == axum::http::Method::GET
        && !authorize_internal_share_router_get(
            &state,
            &route,
            &parts.headers,
            &path_and_query,
            crate::ctl_client::ControlTime::now,
        )
        .await
    {
        return simple_response(StatusCode::NOT_FOUND, "not-found");
    }
    let backend = route.backend.clone();
    // Automated route probes are operational health checks and stay outside
    // business usage. A user-triggered Share connection test is a real model
    // invocation, so it must be recorded and billed like any other request.
    let is_health_check_request = classify_share_request_as_health_check(is_share_router_probe);
    let is_direct_share_web_request = route.is_share() && is_allowed_direct_share_web_path(&path);
    let skips_share_edge_auth =
        share_route_skips_edge_auth(is_internal_share_router_path, is_direct_share_web_request);
    if let Some(turn) = parts.extensions.get::<responses_ws::Turn>()
        && (!route.is_share()
            || skips_share_edge_auth
            || route.share_id.is_none()
            || (turn.expected.is_some()
                && turn.expected != responses_ws::DirectBinding::from_route(&route)))
    {
        if turn.parent {
            return responses_ws::unavailable();
        }
        return simple_response(StatusCode::CONFLICT, "websocket-share-binding-changed");
    }
    if parts.extensions.get::<responses_ws::Probe>().is_some()
        && (!route.is_share() || skips_share_edge_auth || route.share_id.is_none())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if route.is_share() && !is_allowed_direct_share_request(method.as_str(), &path) {
        debug!(
            method = %method,
            host = %host,
            path = %log_path(&path_and_query),
            client_ip = %user_ip,
            client_country = %user_country,
            client_asn = %user_asn,
            user_agent = %user_agent,
            "proxy request ignored: non-api direct share path"
        );
        if matches!(method, axum::http::Method::GET | axum::http::Method::HEAD) {
            return simple_response(StatusCode::NOT_FOUND, "non-api-path");
        }
        let message =
            refusals::direct_share_unsupported_path(&state.config, parts, &route.subdomain);
        return unified_api_error_response(
            StatusCode::NOT_FOUND,
            "user_model_route_path_unsupported",
            &message,
            serde_json::json!({ "path": path }),
        );
    }
    // Authenticate before admission. Only requests that actually waited
    // repeat these read-only checks. The signed GET nonce was consumed above.
    let mut web_permit = None;
    let mut client_web_session: Option<(String, bool)> = None;
    let mut queued_identity = None;
    let mut check_web = route.is_client_web();
    while check_web {
        // The internal GET health probe was authenticated above with the installation HMAC.
        let signed_health = method == axum::http::Method::GET && path == "/_share-router/health";
        if alias.is_none() && !signed_health {
            if let Some(id) = route.installation_id().map(str::to_owned) {
                use crate::store::client_web_sessions::InstallationLease;
                match state.store.installation_lease(&id).await {
                    // The tenant rents this Client's own subdomain: the host is
                    // the tenant's workspace, gated exactly like a `rent-` alias.
                    Ok(Some(InstallationLease::Physical {
                        lease_id,
                        label,
                        status,
                    })) if hostname_label
                        .as_deref()
                        .is_some_and(|host| host.eq_ignore_ascii_case(&label)) =>
                    {
                        match status.as_str() {
                            "active" => alias = Some((lease_id, id, label)),
                            "starting" => {
                                return crate::error::AppError::coded_conflict(
                                    "lease_starting",
                                    "Client workspace is starting",
                                    Value::Null,
                                )
                                .into_response();
                            }
                            _ => {
                                return crate::error::AppError::Coded {
                                    status: StatusCode::GONE,
                                    code: "lease_ended",
                                    message: "Client lease ended".into(),
                                    details: Value::Null,
                                }
                                .into_response();
                            }
                        }
                    }
                    Ok(Some(_)) => {
                        return crate::error::AppError::coded_forbidden(
                            "workspace_leased",
                            "The Client console is reserved for its current tenant",
                            Value::Null,
                        )
                        .into_response();
                    }
                    Ok(None) => {}
                    Err(error) => return error.into_response(),
                }
            }
        }
        if !signed_health && alias.is_none() {
            if let Some(id) = route.installation_id() {
                let root = method == axum::http::Method::GET
                    && path == "/"
                    && !parts
                        .uri
                        .query()
                        .is_some_and(|q| q.split('&').any(|v| v == "embed=1"));
                let gate = state.store.activation_gate(id, root).await;
                let activation = match gate {
                    Ok(v) => v,
                    Err(e) => return e.into_response(),
                };
                // Every Client sign-in happens on the Router origin. `login=1` is
                // the Client's own sign-in hand-off; `verify-password=1` is the
                // older Clients' password-management hand-off.
                let query = parts.uri.query();
                let password = query == Some("verify-password=1");
                if activation || (root && (password || query == Some("login=1"))) {
                    if root {
                        let url = format!(
                            "{}/client-login/?id={}&client={}{}{}",
                            state.config.web_origin(),
                            url::form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>(),
                            route.subdomain,
                            if activation { "&claim=1" } else { "" },
                            if password { "&password=1" } else { "" },
                        );
                        return (
                            [(header::CACHE_CONTROL, "no-store")],
                            axum::response::Redirect::to(&url),
                        )
                            .into_response();
                    }
                    if path == "/web-api/auth/methods" && method == axum::http::Method::GET {
                        return (
                            [(header::CACHE_CONTROL, "no-store")],
                            axum::Json(
                                serde_json::json!({"methods":["email"],"activationPending":true}),
                            ),
                        )
                            .into_response();
                    }
                    return simple_response(StatusCode::FORBIDDEN, "client-activation-required");
                }
            }
        }
        client_web_session = if let Some(window) = move_window {
            match window
                .principal(
                    &state,
                    alias.as_ref().map(|a| a.0.as_str()),
                    &route.subdomain,
                )
                .await
            {
                Ok(email) => Some((email, false)),
                Err(error) => return error.into_response(),
            }
        } else {
            match state
                .store
                .client_window_principal(
                    &state.config,
                    &parts.headers,
                    alias
                        .as_ref()
                        .map(|a| a.0.as_str())
                        .or(route.installation_id())
                        .unwrap_or_default(),
                    &route.subdomain,
                )
                .await
            {
                Ok(principal) => principal,
                Err(error) => return error.into_response(),
            }
        };
        if alias.is_some() {
            if is_client_web_terminal_request(&path, parts.uri.query()) {
                return crate::error::AppError::coded_forbidden(
                    "tenant_terminal_forbidden",
                    "Web Terminal is closed during rental",
                    serde_json::Value::Null,
                )
                .into_response();
            }
            let open_url = format!(
                "{}/client-market/leases/{}/open",
                state.config.web_origin(),
                alias.as_ref().unwrap().0
            );
            if path == "/web-api/auth/methods" {
                return ([(header::CACHE_CONTROL, "no-store")], axum::Json(serde_json::json!({"methods":[],"workspaceRole":"tenant","openUrl":open_url}))).into_response();
            }
            if is_client_web_auth_required_path(&path) && client_web_session.is_none() {
                return crate::error::AppError::Coded {
                    status: StatusCode::UNAUTHORIZED,
                    code: "tenant_session_required",
                    message: "Open the workspace with your Router account".into(),
                    details: serde_json::json!({"openUrl":open_url}),
                }
                .into_response();
            }
        }
        if !is_internal_share_router_path && !is_allowed_client_web_path(&path) {
            debug!(
                method = %method,
                host = %host,
                path = %log_path(&path_and_query),
                client_ip = %user_ip,
                client_country = %user_country,
                client_asn = %user_asn,
                user_agent = %user_agent,
                "proxy request ignored: disallowed client web path"
            );
            return simple_response(StatusCode::NOT_FOUND, "non-api-path");
        }
        if has_client_web_query_token(parts.uri.query()) {
            warn!(
                method = %method,
                host = %host,
                path = %path,
                client_ip = %user_ip,
                client_country = %user_country,
                client_asn = %user_asn,
                user_agent = %user_agent,
                "proxy request rejected: client web token in query string"
            );
            return simple_response(StatusCode::BAD_REQUEST, "query-token-not-allowed");
        }
        if is_client_web_auth_required_path(&path) && client_web_session.is_none() {
            let owner_email = match state
                .store
                .resolve_client_tunnel_owner_email(
                    &route.subdomain,
                    route.installation_id().as_deref(),
                )
                .await
            {
                Ok(owner_email) => owner_email,
                Err(crate::error::AppError::Unauthorized(_)) => {
                    return simple_response(
                        StatusCode::FORBIDDEN,
                        "router-api-token-scope-forbidden",
                    );
                }
                Err(err) => {
                    warn!(
                        method = %method,
                        host = %host,
                        path = %log_path(&path_and_query),
                        subdomain = %route.subdomain,
                        error = %err,
                        "proxy request rejected: client tunnel owner lookup failed"
                    );
                    return simple_response(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "client-tunnel-lookup-failed",
                    );
                }
            };
            if let Some(owner_email) = owner_email {
                let required_scope = client_web_required_api_token_scope(&path);
                let session = match resolve_client_web_bearer(
                    &state,
                    &parts.headers,
                    &owner_email,
                    required_scope,
                    route.installation_id().as_deref(),
                )
                .await
                {
                    Ok(Some(session)) => session,
                    Ok(None) if client_web_bearer_token(&parts.headers).is_some() => {
                        client_web_session = None;
                        ("".to_string(), false)
                    }
                    Ok(None) => {
                        return simple_response(StatusCode::UNAUTHORIZED, "login-required");
                    }
                    Err(err) => {
                        warn!(
                            method = %method,
                            host = %host,
                            path = %log_path(&path_and_query),
                            client_ip = %user_ip,
                            client_country = %user_country,
                            client_asn = %user_asn,
                            user_agent = %user_agent,
                            error = %err,
                            "proxy request rejected: client web auth lookup failed"
                        );
                        return simple_response(StatusCode::UNAUTHORIZED, "login-required");
                    }
                };
                if !session.0.is_empty() && session.0 != owner_email && !session.1 {
                    return simple_response(StatusCode::FORBIDDEN, "client-web-forbidden");
                }
                if !session.0.is_empty() {
                    client_web_session = Some(session);
                }
            } else if client_web_bearer_token(&parts.headers).is_some() {
                debug!(
                    method = %method,
                    host = %host,
                    path = %log_path(&path_and_query),
                    subdomain = %route.subdomain,
                    installation_id = route.installation_id().unwrap_or("-"),
                    "proxy client web auth passthrough: tunnel owner metadata missing, forwarding bearer to tokenswitch-client"
                );
                client_web_session = None;
            } else {
                return simple_response(StatusCode::UNAUTHORIZED, "login-required");
            }
        }

        if let Some((original_session, original_lease)) = queued_identity {
            if client_web_session != original_session || alias != original_lease {
                return simple_response(StatusCode::FORBIDDEN, "client-web-scope-changed");
            }
            break;
        }
        let kind = web_capacity::Kind::classify(&method, &path, is_share_router_probe);
        let priority = matches!(
            path.as_str(),
            "/web-api/terminal/input"
                | "/web-api/terminal/resize"
                | "/web-api/terminal/session/end"
        );
        web_permit = match route
            .web_slot(
                kind,
                priority,
                web_capacity::metadata_size(&parts.headers, &path_and_query),
            )
            .await
        {
            Ok(slot) => slot,
            Err(error) => return error.into_response(),
        };
        if !state
            .proxy
            .current_transport(&physical_subdomain, &route)
            .await
        {
            return reconnecting_response(None);
        }
        check_web = web_permit.as_ref().is_some_and(WebPermit::waited);
        if !check_web {
            break;
        }
        queued_identity = Some((client_web_session.clone(), alias.clone()));
        // A lease on the physical domain is looked up again at the top of
        // the loop. A rental alias must still name the same physical route.
        if physical_subdomain == route.subdomain {
            alias = None;
            continue;
        }
        if let Some((lease, installation, physical)) = &alias {
            match crate::online_client_market::alias(&state, &route.subdomain).await {
                Ok(Some((l, i, p, status)))
                    if &l == lease
                        && &i == installation
                        && &p == physical
                        && status == "active" => {}
                Err(error) => return error.into_response(),
                _ => {
                    return AppError::Coded {
                        status: StatusCode::GONE,
                        code: "lease_ended",
                        message: "Client lease ended".into(),
                        details: Value::Null,
                    }
                    .into_response();
                }
            }
        }
    }
    if route.is_client_web()
        && matches!(
            path.as_str(),
            "/web-api/auth/password/set" | "/web-api/auth/password/change" | "/api/auth/password"
        )
    {
        let (Some(id), None) = (route.installation_id(), alias.as_ref()) else {
            return simple_response(StatusCode::FORBIDDEN, "client-owner-required");
        };
        if let Some((email, _)) = client_web_session.as_ref() {
            if let Err(e) = state
                .store
                .allow_password_write(&parts.headers, id, email)
                .await
            {
                return e.into_response();
            }
        } else {
            // Keep the original bearer. The Client must validate its live password
            // session again at write time; never turn it into a Router principal.
            let owner = match state
                .store
                .resolve_client_tunnel_owner_email(&route.subdomain, Some(id))
                .await
            {
                Ok(Some(owner)) => owner,
                _ => return simple_response(StatusCode::FORBIDDEN, "client-owner-required"),
            };
            if let Err(e) = Box::pin(client_connection::password_owner(
                &state,
                &route,
                &parts.headers,
                &owner,
            ))
            .await
            {
                return e.into_response();
            }
        }
    }
    if route.is_client_web() && path == "/web-api/owner/backup" {
        if alias.is_some()
            || method != axum::http::Method::POST
            || parts
                .headers
                .get(header::ORIGIN)
                .and_then(|v| v.to_str().ok())
                != Some(state.config.tunnel_url(route.subdomain()).as_str())
        {
            return simple_response(StatusCode::FORBIDDEN, "client-owner-required");
        }
        if let Some((email, _)) = &client_web_session {
            if let Err(e) = state
                .store
                .allow_password_write(
                    &parts.headers,
                    route.installation_id().unwrap_or_default(),
                    email,
                )
                .await
            {
                return e.into_response();
            }
        }
    }
    if route.is_client_web() && path.starts_with("/web-api/lifecycle/") {
        let mut response = Box::pin(client_lifecycle::handle(
            &state,
            &route,
            parts,
            body,
            client_web_session,
            alias.is_some(),
        ))
        .await
        .into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        return response;
    }
    if route.is_client_web() && path == "/web-api/router/share-connection" {
        let mut response = match Box::pin(client_connection::handle(
            &state,
            &route,
            parts,
            body,
            client_web_session,
            alias.is_some(),
        ))
        .await
        {
            Ok(data) => data.into_response(),
            Err(err) => err.into_response(),
        };
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        return response;
    }
    // A refusal here would look like a public address that is down. Anyone can
    // cause a cached failure, so the Router's own check always goes through.
    if is_health_check_request
        && !route.is_client_web()
        && !route.pending_probes().expects(&parts.headers)
        && state
            .proxy
            .has_cached_health_probe_failure(&route.subdomain)
            .await
    {
        state.metrics.record_health_probe_cached_failure();
        debug!(
            method = %method,
            host = %host,
            path = %log_path(&path_and_query),
            backend = %backend,
            client_ip = %user_ip,
            client_country = %user_country,
            client_asn = %user_asn,
            user_agent = %user_agent,
            "proxy health check short-circuited by recent upstream failure"
        );
        return simple_response(StatusCode::SERVICE_UNAVAILABLE, "connection-lost-cached");
    }

    if let Some(id) = route.share_id()
        && parts.extensions.get::<ModelList>().is_none()
        && let Some(list) = ModelList::request(parts)
    {
        if list.app.is_empty() {
            return model_list::invalid_app();
        }
        match list.direct(&state.store, id).await {
            Ok(selected) => {
                parts.extensions.insert(selected);
            }
            Err(e) => return e.into_response(),
        }
    }
    let list = parts.extensions.get::<ModelList>();

    // User-facing credentials terminate at the router. The client only sees
    // the internal share secret registered with this tunnel route.
    let mut api_user_email = None;
    let mut api_user_id: Option<String> = None;
    let mut api_key_id = None;
    let mut history_scope = None;
    // Only the in-process order allocator can construct this extension.
    // Never accept an HTTP header as a replacement for buyer authorization.
    let market = parts.extensions.get::<crate::token_market::Dispatch>();
    let mut admission = ShareAdmission::Immediate;
    let mut allow_overflow = false;
    if let Some(d) = market {
        if skips_share_edge_auth
            || route.is_free_share
            || route.share_id() != Some(d.share.as_str())
            || route.installation_id() != Some(d.installation.as_str())
            || path_and_query != d.api.path(&d.context.model, d.stream)
            || method != axum::http::Method::POST
        {
            return simple_response(StatusCode::CONFLICT, "market-binding-changed");
        }
        if let Err(err) = state
            .store
            .ensure_not_blocked(&d.share, &d.buyer_email)
            .await
        {
            return err.into_response();
        }
        api_user_email = Some(d.email.clone());
        api_user_id = Some(d.buyer.clone());
    } else if !skips_share_edge_auth && let Some(share_id) = route.share_id() {
        let (principal, scope, mode) = match authenticate_share(
            &state,
            parts,
            &mut body,
            &user_ip,
            (share_id, route.installation_id(), route.subdomain()),
            &error_capture,
            route.parallel_limit > 0
                && request_source == "user"
                && is_text_metric_request(&method, &path)
                && !crate::api::extract_router_api_token(&parts.headers)
                    .is_some_and(|t| t.starts_with(diagnostic::PREFIX)),
        )
        .await
        {
            Ok(v) => v,
            Err(response) => return response,
        };
        history_scope = scope;
        admission = match mode {
            ShareAdmission::Ordinary
                if route.is_free_share
                    || !share_request
                    || parts.extensions.get::<DashboardProbe>().is_some()
                    || is_token_count_path(&path) =>
            {
                ShareAdmission::Immediate
            }
            mode => mode,
        };
        allow_overflow = eligible && !principal.has_daily_limit;
        api_key_id = principal.key_id;
        api_user_email = Some(principal.email);
        api_user_id = Some(principal.user_id);
    }
    if let Some(id) = route.share_id()
        && let Err(response) = check_share_policy(&state, parts, id, &user_ip, &error_capture).await
    {
        return response;
    }
    body_context.stage("share_access", None);
    if parts.extensions.get::<responses_ws::Probe>().is_some() {
        if api_user_email.is_some()
            && let Some(binding) = responses_ws::DirectBinding::from_route(&route)
        {
            let mut response = responses_ws::probe_response(api_user_id);
            response.extensions_mut().insert(binding);
            return response;
        }
        return StatusCode::FORBIDDEN.into_response();
    }
    // Model discovery shares only the Client-approved catalog after edge auth and bans.
    if let Some(list) = list
        && let (Some(id), Some(email)) = (route.share_id.as_deref(), api_user_email.as_deref())
        && let Some(response) = state
            .store
            .cached_models(&state.config, id, email, list, &parts.headers)
            .await
    {
        return response;
    }
    let exposure = if market.is_some() {
        parts
            .extensions
            .get::<crate::secret_protection::Exposure>()
            .cloned()
    } else if !is_health_check_request
        && let (Some(user), Some(share)) = (api_user_id.as_deref(), route.share_id())
    {
        match check_request_secrets(&state, parts, &mut body, user, share).await {
            Ok(exposure) => exposure,
            Err(response) => return response,
        }
    } else {
        None
    };
    // Request moderation (docs/routing/router-request-moderation-plan.md): after the
    // caller, ACL and bans are settled, before model blocks, permits and the
    // upstream send. A unified-API candidate was already judged there.
    let mut moderated = parts
        .extensions
        .get::<crate::request_moderation::hook::Moderated>()
        .cloned();
    if route.is_share()
        && !skips_share_edge_auth
        && !is_health_check_request
        && method == axum::http::Method::POST
        && moderated.is_none()
        && state.request_moderation.is_on()
    {
        // Every POST, not only the paths `infer_share_request_app` knows:
        // image edits and video submits are inference too. Non-inference
        // operations are skipped by the extractor itself.
        let app_type = infer_share_request_app(&path).unwrap_or_else(|| "codex".to_string());
        let body_bytes = match read_proxy_request_body(
            &state,
            &body_context,
            &parts.headers,
            body,
            &path,
            "moderation",
        )
        .await
        {
            Ok(body) => body,
            Err(error) => return body_context.error_response(&error, false),
        };
        let decoded = match inspect_proxy_request_body(
            &state,
            &body_context,
            &parts.headers,
            &body_bytes,
            &path,
            "moderation",
        )
        .await
        {
            Ok(bytes) => bytes,
            Err(error) => return body_context.error_response(&error, false),
        };
        let model = policy_model(&body_context, &app_type, &path, &decoded);
        let ingress = if is_image_generation_submit_path(&path)
            || matches!(
                path.trim_start_matches('/'),
                "v1/images/edits" | "images/edits"
            ) {
            crate::request_moderation::Ingress::Image
        } else {
            crate::request_moderation::Ingress::Share
        };
        match crate::request_moderation::hook::prepare(
            &state,
            crate::request_moderation::hook::Ingested {
                request_id: &body_context.request_id,
                ingress,
                app: &app_type,
                method: method.as_str(),
                path: &path,
                content_type: parts
                    .headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok()),
                body: &decoded,
                model,
                user_id: api_user_id.as_deref(),
                gateway_id: None,
                share_id: route.share_id.as_deref(),
                share_name: route.share_name.as_deref(),
            },
            crate::request_moderation::feedback::session(&parts.headers),
        )
        .await
        {
            Ok(context) => moderated = Some(context),
            Err(blocked) => return blocked,
        }
        drop(decoded);
        body = Body::from(body_bytes);
    }
    if route.is_share()
        && !is_health_check_request
        && let Some(share) = route.share_id()
        && let Err(response) = check_model_block(&state, parts, share, &mut body).await
    {
        return response;
    }
    let mut continuation = if eligible
        && let (Some(share), Some(buyer), Some(email)) = (
            route.share_id(),
            api_user_id.as_deref(),
            api_user_email.as_deref(),
        ) {
        match overflow::quota(&state, parts, (share, buyer, email), allow_overflow).await {
            Ok(grant) => grant,
            Err(response) => return response,
        }
    } else {
        None
    };
    if let Some(grant) = continuation.as_ref().filter(|g| g.exhausted) {
        let raw = match read_proxy_request_body(
            &state,
            &body_context,
            &parts.headers,
            body,
            &path,
            "direct",
        )
        .await
        {
            Ok(raw) => raw,
            Err(error) => return body_context.error_response(&error, false),
        };
        return overflow::defer(grant.clone(), parts, raw, route.share_id().unwrap());
    }
    if route.is_share()
        && method == axum::http::Method::POST
        && is_image_generation_submit_path(&path)
    {
        let body_bytes = match read_proxy_request_body(
            &state,
            &body_context,
            &parts.headers,
            body,
            &path,
            "image",
        )
        .await
        {
            Ok(body) => body,
            Err(error) => return body_context.error_response(&error, false),
        };
        let decoded = match inspect_proxy_request_body(
            &state,
            &body_context,
            &parts.headers,
            &body_bytes,
            &path,
            "image",
        )
        .await
        {
            Ok(bytes) => bytes,
            Err(error) => return body_context.error_response(&error, false),
        };
        if image_generation_request_wants_stream(&decoded) {
            let prepared = match body_context.rewrite_image(
                &decoded,
                &parts.headers,
                &state.config.proxy_stream,
                &state.proxy.request_body_budget,
            ) {
                Ok(prepared) => prepared,
                Err(error) => return body_context.error_response(&error, false),
            };
            drop(decoded);
            let response = handle_image_generation_stream_submit(
                &state,
                &route,
                route_inflight_guard,
                prepared,
                exposure,
                api_user_email.clone(),
                history_scope,
                user_ip,
                user_country.to_string(),
                request_source,
                model_route_dispatch,
                display_agent,
            )
            .await;
            if let Some(grant) = continuation
                && overflow::refused(response.status(), response.headers())
            {
                return overflow::defer(grant, parts, Bytes::new(), route.share_id().unwrap());
            }
            return overflow::client(
                &state,
                parts,
                response,
                (
                    route.share_id(),
                    api_user_id.as_deref(),
                    api_user_email.as_deref(),
                ),
                false,
            )
            .await;
        }
        body = Body::from(body_bytes);
    }
    if web_permit.is_some()
        && !state
            .proxy
            .current_transport(&physical_subdomain, &route)
            .await
    {
        return reconnecting_response(None);
    }
    let client_path = list.map(|list| list.client_path(&parts.uri));
    let target = format!(
        "http://{backend}{}",
        client_path.as_deref().unwrap_or(&path_and_query)
    );

    let metrics_permit = list
        .is_none()
        .then(|| state.metrics.proxy_request_started());
    let http = if route.is_client_web() && is_health_check_request {
        match crate::client_web_probe::http() {
            Ok(client) => client,
            Err(error) => return error.into_response(),
        }
    } else {
        &state.proxy_http
    };
    let mut builder = http.request(method.clone(), target);
    if route.is_client_web()
        && (is_health_check_request || route.web.as_ref().is_some_and(|w| w.close_idle()))
    {
        builder = builder.header(header::CONNECTION, "close");
    }
    let negotiate_zstd = route.is_share()
        && market.is_none()
        && !is_health_check_request
        && !skips_share_edge_auth
        && method == axum::http::Method::POST
        && matches!(path.as_str(), "/v1/messages" | "/claude/v1/messages")
        && !parts.headers.contains_key(header::CONTENT_ENCODING)
        && route.transport.tunnel_zstd.load(Ordering::Relaxed);
    let connection_listed_headers = connection_listed_header_names(&parts.headers);
    for (name, value) in &parts.headers {
        let n = name.as_str();
        if list.is_some()
            && matches!(
                n,
                "if-none-match" | "if-modified-since" | "accept-encoding" | "range"
            )
        {
            continue;
        }
        if n.eq_ignore_ascii_case("host")
            || (negotiate_zstd && name == header::CONTENT_LENGTH)
            || n.eq_ignore_ascii_case(responses_ws::HEADER)
            || n.eq_ignore_ascii_case(web_capacity::HEADER)
            || is_hop_by_hop_header(n)
            || connection_listed_headers.contains(n)
        {
            continue;
        }
        // Strip client-supplied user/share credentials on share routes; router
        // authenticates the caller at the edge (user_api_token + email ACL)
        // and the tokenswitch-client tunnel only needs the share id we inject below.
        if should_strip_direct_proxy_internal_header(n, is_internal_share_router_path) {
            continue;
        }
        if route.is_share() && is_sensitive_upstream_credential_header(n) {
            continue;
        }
        if route.is_client_web()
            && (n.eq_ignore_ascii_case(CLIENT_WEB_USER_EMAIL_HEADER)
                || n.eq_ignore_ascii_case(CLIENT_WEB_ROLE_HEADER)
                || n.eq_ignore_ascii_case(CLIENT_WEB_INSTALLATION_ID_HEADER)
                || n.eq_ignore_ascii_case(CLIENT_WEB_SUBDOMAIN_HEADER)
                || (client_web_session.is_some() && n.eq_ignore_ascii_case("authorization"))
                || n.eq_ignore_ascii_case("cookie"))
        {
            continue;
        }
        builder = builder.header(name, value);
    }

    // Inject share id so tokenswitch-client can identify the share on its tunnel side
    // and attribute usage. There is no longer a separate share_token credential —
    // tunnel transport itself is the only authority that we are speaking on
    // behalf of this share.
    if let Some(ref share_id) = route.share_id {
        if parts.extensions.get::<responses_ws::Turn>().is_some() {
            builder = builder.header(responses_ws::HEADER, "1");
        }
        builder = builder.header("X-TokenSwitch-Share-Id", share_id.as_str());
    }
    builder = builder.header("X-TokenSwitch-Share-Subdomain", route.subdomain.as_str());
    if route.is_share() {
        builder = builder.header(SHARE_DATA_SOURCE_HEADER, "direct");
    }
    if let Some(ref email) = api_user_email {
        builder = builder.header("X-TokenSwitch-User-Email", email.as_str());
    }
    if route.is_share() {
        builder = with_share_user_country_headers(builder, client_metadata.country_code.as_deref());
    }
    if let Some((email, is_admin)) = client_web_session.as_ref() {
        builder = builder
            .header(CLIENT_WEB_USER_EMAIL_HEADER, email.as_str())
            .header(
                CLIENT_WEB_ROLE_HEADER,
                if *is_admin { "admin" } else { "owner" },
            )
            .header(
                CLIENT_WEB_INSTALLATION_ID_HEADER,
                route.installation_id().unwrap_or_default(),
            )
            .header(CLIENT_WEB_SUBDOMAIN_HEADER, route.subdomain.as_str());
    }

    let log_share_id = route
        .share_id
        .as_deref()
        .map(mask_token)
        .unwrap_or_else(|| "-".to_string());
    let admission_request_id = (!skips_share_edge_auth && route.is_share()).then(|| {
        if let Some(d) = market {
            d.attempt.clone()
        } else if is_dashboard_test
            && parts
                .headers
                .get("x-tokenswitch-image-test")
                .is_some_and(|v| v == "1")
        {
            format!("req_image_test_{}", Uuid::new_v4().simple())
        } else {
            Uuid::new_v4().to_string()
        }
    });

    let body =
        match read_proxy_request_body(&state, &body_context, &parts.headers, body, &path, "direct")
            .await
        {
            Ok(body) => body,
            Err(error) => return body_context.error_response(&error, false),
        };
    if model_route_dispatch.is_none() {
        body_context.stage("body_received", None);
    }
    let mut queued = None;
    let share_permit = if skips_share_edge_auth || list.is_some() {
        None
    } else if !matches!(admission, ShareAdmission::Immediate) {
        let grant = match &admission {
            ShareAdmission::Daily(g) => Some(g),
            _ => None,
        };
        let email = api_user_email.as_deref().unwrap();
        let app = infer_share_request_app(&path).unwrap();
        let (permit, waited) = match share_queue::acquire(
            &state,
            &route,
            admission_request_id.as_deref().unwrap(),
            &app,
            api_user_id.as_deref().unwrap(),
            email,
            grant,
            parts,
            &error_capture,
            &mut queued,
        )
        .await
        {
            Ok(result) => result,
            Err(response) => return response,
        };
        if waited {
            match share_queue::recheck(
                &state,
                &route,
                parts,
                &body,
                &user_ip,
                &error_capture,
                grant,
                api_user_id.as_deref().unwrap(),
                email,
                eligible,
                &mut allow_overflow,
            )
            .await
            {
                Ok(updated) if grant.is_some() => continuation = updated,
                Ok(_) => {}
                Err(response) => return response,
            }
        }
        Some(permit)
    } else if let Some(share_id) = route.share_id.as_deref() {
        let request_app = infer_share_request_app(&path);
        match state
            .proxy
            .try_acquire_share_permit(
                admission_request_id
                    .as_deref()
                    .expect("Share admission requests always have a request id"),
                share_id,
                request_app.as_deref(),
                route.parallel_limit,
                api_user_email.as_deref(),
            )
            .await
        {
            Ok(permit) => Some(permit),
            Err(exceeded) => {
                warn!(
                    method = %method,
                    host = %host,
                    path = %log_path(&path_and_query),
                    share_id = %share_id,
                    parallel_limit = route.parallel_limit,
                    client_ip = %user_ip,
                    client_country = %user_country,
                    client_asn = %user_asn,
                    user_agent = %user_agent,
                    "proxy request rejected: share concurrency limit exceeded"
                );
                let request_id = admission_request_id
                    .as_deref()
                    .expect("Share admission requests always have a request id");
                let app = request_app.as_deref().unwrap_or("codex");
                if is_text_metric_request(&method, &path) && !is_share_router_probe {
                    record_llm_admission_rejection(
                        &state,
                        &route,
                        request_id,
                        app,
                        "direct",
                        None,
                        StatusCode::CONFLICT,
                    );
                }
                let capture = error_capture
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                return llm_concurrency_response(
                    app,
                    "tokenswitch_share_concurrency_limit_exceeded",
                    "share",
                    exceeded,
                    false,
                    request_id,
                    format!(
                        "Share concurrency limit has been reached ({}/{}). Wait for an in-flight request to finish.",
                        exceeded.current, exceeded.limit
                    ),
                    Some(&capture),
                );
            }
        }
    } else {
        None
    };

    let text_stream = long_answer::stream(parts).filter(|_| share_permit.is_some());
    if text_stream.is_some()
        && let Some(permit) = &share_permit
    {
        permit.text_stream();
    }
    let free_share_ip_permit = if list.is_none()
        && !skips_share_edge_auth
        && route.is_free_share
        && state.config.free_share_ip_limit_enabled()
    {
        match state
            .proxy
            .try_acquire_free_share_ip_permit(&user_ip, state.config.free_share_ip_parallel_limit)
            .await
        {
            Ok(permit) => Some(permit),
            Err(exceeded) => {
                warn!(
                    method = %method,
                    host = %host,
                    path = %log_path(&path_and_query),
                    user_ip = %user_ip,
                    parallel_limit = state.config.free_share_ip_parallel_limit,
                    client_country = %user_country,
                    client_asn = %user_asn,
                    user_agent = %user_agent,
                    "proxy request rejected: free share ip concurrency limit exceeded"
                );
                let request_id = admission_request_id
                    .as_deref()
                    .expect("Share admission requests always have a request id");
                let app = infer_share_request_app(&path).unwrap_or_else(|| "codex".to_string());
                if is_text_metric_request(&method, &path) && !is_share_router_probe {
                    record_llm_admission_rejection(
                        &state,
                        &route,
                        request_id,
                        &app,
                        "direct",
                        None,
                        StatusCode::CONFLICT,
                    );
                }
                let capture = error_capture
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                return llm_concurrency_response(
                    &app,
                    "tokenswitch_free_share_ip_concurrency_limit_exceeded",
                    "free_share_ip",
                    exceeded,
                    false,
                    request_id,
                    format!(
                        "Free Share IP concurrency limit has been reached ({}/{}). Wait for an in-flight request to finish.",
                        exceeded.current, exceeded.limit
                    ),
                    Some(&capture),
                );
            }
        }
    } else {
        None
    };
    if let (Some(share_permit), Some(free_share_ip_permit)) =
        (share_permit.as_ref(), free_share_ip_permit.as_ref())
    {
        share_permit.register_keyed_permit(free_share_ip_permit);
    }
    let share_cancellation = share_permit
        .as_ref()
        .map(ShareConcurrencyPermit::cancellation_token)
        .unwrap_or_default();

    // Generate the downstream identity before signing. Recording happens only after all
    // local request preparation succeeds, so early local failures cannot leak inflight rows.
    let mut live_request_id = if list.is_none() && !skips_share_edge_auth && !is_share_router_probe
    {
        route.share_id.as_ref().map(|_| {
            admission_request_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string())
        })
    } else {
        None
    };
    error_capture
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .request_id = live_request_id.clone();
    let mut retry = None;
    let compressed = if negotiate_zstd {
        state
            .proxy
            .request_body_budget
            .tunnel_zstd(&body, &state.config.proxy_stream)
            .await
    } else {
        None
    };
    if negotiate_zstd {
        builder = builder.header(
            header::CONTENT_LENGTH,
            compressed.as_ref().unwrap_or(&body).len(),
        );
    }
    if route.is_share() || route.is_client_web() {
        let installation_id = route.installation_id().unwrap_or_default();
        let Some(control_secret_result) = await_share_request_or_cancel(
            &share_cancellation,
            state
                .store
                .ingress_control_secret(installation_id, route.share_id()),
        )
        .await
        else {
            return simple_response(StatusCode::SERVICE_UNAVAILABLE, "share-request-cancelled");
        };
        let control_secret = match control_secret_result {
            Ok(Some(secret)) if !secret.trim().is_empty() => secret,
            Ok(_) => {
                return simple_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ingress-control-secret-missing",
                );
            }
            Err(error @ AppError::Forbidden(_)) => return error.into_response(),
            Err(error) => {
                warn!(
                    installation_id,
                    error = %error,
                    "proxy ingress context secret lookup failed"
                );
                return simple_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ingress-control-secret-lookup-failed",
                );
            }
        };
        let route_id = route
            .share_id()
            .map(|share_id| format!("share:{share_id}"))
            .unwrap_or_else(|| format!("client:{installation_id}"));
        let signed_path_and_query = match outbound_request_path_and_query(&builder) {
            Ok(path_and_query) => path_and_query,
            Err(error) => {
                warn!(%error, "proxy ingress outbound request binding failed");
                return simple_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ingress-context-signing-failed",
                );
            }
        };
        let ingress_body_limit =
            proxy_request_body_limit(&signed_path_and_query, &state.config.proxy_stream);
        let mut ingress = crate::ingress_context::IngressContext {
            responses_session: None,
            tunnel_zstd_bytes: compressed.as_ref().map(|_| body.len()),
            token_market: market.map(|d| d.context.clone()),
            protocol_epoch: crate::namespace::PROTOCOL_EPOCH.to_string(),
            router_id: state.config.router_id(),
            route_id,
            installation_id: installation_id.to_string(),
            target_lane_id: installation_id.to_string(),
            public_host: host
                .split(':')
                .next()
                .unwrap_or_default()
                .trim_end_matches('.')
                .to_ascii_lowercase(),
            share_id: route.share_id.clone(),
            request_id: live_request_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            user_email: api_user_email
                .clone()
                .or_else(|| client_web_session.as_ref().map(|(email, _)| email.clone())),
            user_role: client_web_session
                .as_ref()
                .map(|(_, is_admin)| if *is_admin { "admin" } else { "owner" }.to_string()),
            user_country: client_metadata.country_code.clone(),
            is_health_check: is_health_check_request,
            method: method.as_str().to_string(),
            path_and_query: signed_path_and_query,
            body_sha256: crate::ingress_context::body_sha256_hex(&body),
            signature_version: crate::ingress_context::SIGNATURE_VERSION,
            issued_at_ms: state.store.client_clock.issued_at_ms(installation_id),
        };
        if let Some(turn) = parts.extensions.get::<responses_ws::Turn>() {
            turn.bind(&route, &mut ingress);
        }
        builder = builder.header(
            crate::ingress_context::INGRESS_BODY_LIMIT_HEADER,
            ingress_body_limit.to_string(),
        );
        if queued.is_some()
            && let Some(template) = builder.try_clone()
        {
            retry = Some(Box::new(share_queue::Retry {
                template,
                ingress: ingress.clone(),
                secret: control_secret.clone(),
            }));
        }
        builder = match signed_request(builder, ingress, &control_secret) {
            Ok(builder) => builder,
            Err(error) => {
                warn!(error, "proxy ingress context signing failed");
                return simple_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ingress-context-signing-failed",
                );
            }
        };
    }
    if let Some(ref request_id) = live_request_id {
        builder = builder.header("X-TokenSwitch-Request-Id", request_id.as_str());
    }
    // Bind a completion guard to the recorded request id. While this binding
    // lives at function scope it covers the early-return-on-upstream-error
    // path; once the body stream is constructed we move it into the streaming
    // closure so completion fires when the upstream stream actually ends.
    if let (Some(request_id), Some(share_id)) = (live_request_id.as_ref(), route.share_id.as_ref())
    {
        if let (Some(key), Some(installation)) = (api_key_id.as_deref(), route.installation_id())
            && let Err(e) = state
                .store
                .bind_share_key(request_id, key, share_id, installation)
                .await
        {
            return e.into_response();
        }
        if await_share_request_or_cancel(
            &share_cancellation,
            state.recent_traffic.record_with_id(
                request_id.clone(),
                share_id.clone(),
                route.share_name.clone(),
                Some(route.subdomain.clone()),
                client_metadata.country_code.clone(),
                api_user_email.clone(),
                display_agent,
            ),
        )
        .await
        .is_none()
        {
            return simple_response(StatusCode::SERVICE_UNAVAILABLE, "share-request-cancelled");
        }
    }
    let mut recent_traffic_guard = live_request_id
        .as_ref()
        .map(|id| RecentTrafficGuard::new(state.recent_traffic.clone(), id.clone()));
    // A gateway dispatch may still yield to another trial before sending.
    let share_metrics = || {
        if route.is_share()
            && !market.is_some_and(crate::token_market::Dispatch::from_subscription)
            && !is_share_router_probe
            && !skips_share_edge_auth
            && is_allowed_direct_share_api_path(&path)
        {
            share_llm_proxy_metrics_guard(
                &state,
                &route,
                live_request_id.as_deref(),
                infer_share_request_app(&path),
                None,
                is_text_metric_request(&method, &path),
                share_permit.as_ref(),
            )
            .map(|mut guard| {
                guard.caller_email = api_user_email.clone();
                guard.count_service = request_source == "user" && service_request(parts);
                guard
            })
        } else {
            None
        }
    };
    let mut share_llm_metrics_guard = model_route_dispatch.is_none().then(share_metrics).flatten();

    let debug_capture = match (&live_request_id, &route.share_id, &api_user_email) {
        (Some(id), Some(share), Some(email))
            if market.is_none()
                && exposure.is_none()
                && !is_health_check_request
                && is_text_metric_request(&method, &path) =>
        {
            let capture = crate::debug_capture::begin(
                &state.config.data_dir,
                id,
                share,
                email,
                "",
                parts
                    .headers
                    .get(header::USER_AGENT)
                    .and_then(|h| h.to_str().ok())
                    .unwrap_or(""),
            );
            if capture.enabled() {
                capture.input(&body);
                capture.event(
                    "route",
                    serde_json::json!({
                        "shareId":share, "subdomain":route.subdomain, "path":path,
                        "unified":model_route_dispatch.is_some()
                    }),
                );
            }
            capture
        }
        _ => Default::default(),
    };
    let stream_model = if let Some(d) = market {
        Some(d.context.model.clone())
    } else {
        responses_request_model(&state, &body_context, &parts.headers, &body, &path).await
    };
    if let Some(guard) = &mut share_llm_metrics_guard {
        guard.capture_model(
            stream_model.as_deref(),
            &body_context,
            &parts.headers,
            &body,
            &path,
        );
    }
    if let Some(stream) = text_stream {
        let _ = stream.model.set(stream_model.clone());
    }
    let persistent_candidate = market.is_none()
        && share_permit.is_some()
        && model_route_dispatch.is_none()
        && method == axum::http::Method::POST
        && path == "/v1/responses"
        && persistent_candidate_body(
            &body,
            &parts.headers,
            &body_context,
            &state.config.proxy_stream,
            &state.proxy.request_body_budget,
        )
        .await;
    let slow_market = market.is_some_and(|d| d.slow);
    let long_wait = share_permit.is_some()
        && (persistent_candidate
            || slow_market
            || long_answer::wait(parts).is_some_and(long_answer::Wait::enabled));
    let mut header_timeout = model_route_header_timeout(
        &state.config.proxy_stream,
        long_wait,
        model_route_dispatch.as_ref().and_then(|d| d.header_timeout),
    );
    if long_wait && let Some(permit) = &share_permit {
        permit.persistent_reasoning(true);
    }
    if let Some(d) = market {
        if let Err(e) = crate::token_market::authority::permit(&state, d).await {
            let reason = e.code();
            let mut response = e.into_response();
            if let Some(
                code @ ("schedule_closed" | "schedule_changed" | "supply_changed" | "clock_skew"),
            ) = reason
            {
                response
                    .extensions_mut()
                    .insert(crate::token_market::ScheduleRejected(code));
            }
            return response;
        }
        if Utc::now().timestamp_millis() >= d.context.expires_at_ms {
            let mut r = simple_response(StatusCode::CONFLICT, "market permit expired");
            r.extensions_mut()
                .insert(crate::token_market::ScheduleRejected("schedule_closed"));
            return r;
        }
        d.sent.store(true, Ordering::Relaxed);
    }
    // Inspect the final Share request, before transport compression. A
    // diagnostic key can exercise a real grant without being a buyer call.
    let mut comparison = if market.is_none()
        && request_source == "user"
        && !is_health_check_request
        && is_text_metric_request(&method, &path)
        && !crate::api::extract_router_api_token(&parts.headers)
            .is_some_and(|t| t.starts_with(diagnostic::PREFIX))
        && let (Some(id), Some(share), Some(installation), Some(buyer)) = (
            &live_request_id,
            route.share_id(),
            route.installation_id(),
            &api_user_id,
        )
        && let Ok(decoded) = inspect_proxy_request_body(
            &state,
            &body_context,
            &parts.headers,
            &body,
            &path,
            "direct",
        )
        .await
    {
        let (store, path) = (state.store.clone(), path.clone());
        let (id_share, id_client) = (share.to_owned(), installation.to_owned());
        // The request leaves without waiting for its own estimate.
        let input = tokio::task::spawn_blocking(move || {
            let doc = serde_json::from_slice::<serde_json::Value>(&decoded).ok()?;
            let model = doc["model"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| extract_user_model_request_model("gemini", &path, &decoded))
                .unwrap_or_default();
            Some(
                usage_check::Input::for_share(&doc)?
                    .for_model(&store, &id_share, &id_client, &model),
            )
        });
        Some(usage_check::ShareCount {
            conn: state.store.conn.clone(),
            id: id.clone(),
            share: share.into(),
            installation: installation.into(),
            buyer: buyer.clone(),
            input,
        })
    } else {
        None
    };
    if let Some(stream) = text_stream
        && !long_wait
    {
        if let Some(d) = &model_route_dispatch {
            header_timeout = d.header_timeout.unwrap_or(header_timeout);
            if d.number == 1 && !d.has_next {
                // Recheck after admission and signing. The route loop will
                // record budget_exhausted without claiming a trial or sending.
                header_timeout = header_timeout.min(stream.remaining(&state.config.proxy_stream));
                if header_timeout < MODEL_ROUTE_MIN_FAILOVER_HEADER_WAIT {
                    return axum::Extension(ReorderBeforeSend).into_response();
                }
            }
        } else {
            header_timeout = stream.remaining(&state.config.proxy_stream);
            if header_timeout < MODEL_ROUTE_MIN_FAILOVER_HEADER_WAIT {
                if let Some(guard) = &mut recent_traffic_guard {
                    guard.set_status(StatusCode::GATEWAY_TIMEOUT);
                }
                if let Some(guard) = &mut share_llm_metrics_guard {
                    guard.status = 504;
                    guard.terminal = Some("timeout");
                    guard.count_service = false;
                }
                return stream.exhausted(parts);
            }
        }
    }
    if let Some(dispatch) = &model_route_dispatch {
        if let Err(reorder) =
            dispatch.start(&state.metrics, &share_cancellation, &mut header_timeout)
        {
            return axum::Extension(reorder).into_response();
        }
        share_llm_metrics_guard = share_metrics();
        if let Some(guard) = &mut share_llm_metrics_guard {
            guard.requested_model = stream_model
                .as_deref()
                .and_then(crate::metrics::alert_label)
                .or(dispatch.metric_model.as_deref())
                .map(str::to_owned);
            if dispatch.progress.started.get().is_some() {
                guard.attempt = Some((dispatch.group.clone(), dispatch.number));
            }
        }
    }
    body_context.stage("tunnel_send", live_request_id.as_deref());
    let continuation = continuation.map(|grant| (grant, body.clone()));
    let forwarded_probe = is_health_check_request
        && method == axum::http::Method::GET
        && route.pending_probes().forward(&parts.headers);
    let send = async {
        let wire = compressed.unwrap_or(body);
        let retry = retry.map(|r| (r, wire.clone()));
        let mut response = builder
            .body(outgoing_body(&state, exposure, wire))
            .send()
            .await?;
        // One lease, timeout, dispatch and completion guard cover all sends.
        if let (Some((mut retry, wire)), Some(log)) = (retry, queued.as_mut()) {
            for delay in [200, 400, 800] {
                if !share_queue::client_full(response.status(), response.headers()) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(delay)).await;
                let Some((request, id)) = retry
                    .next(&state, &route, parts, api_key_id.as_deref())
                    .await
                else {
                    break;
                };
                if let Some(guard) = recent_traffic_guard.as_mut() {
                    guard
                        .traffic
                        .replace_request_id(&guard.request_id, &id)
                        .await;
                    guard.request_id = id.clone();
                }
                if let Some(permit) = &share_permit
                    && let Some(entry) = permit.registry.lock().running.get_mut(&permit.lease_id)
                {
                    entry.request_id = id.clone();
                }
                if let Some(guard) = share_llm_metrics_guard.as_mut() {
                    guard.request_id = id.clone();
                }
                if let Some(count) = comparison.as_mut() {
                    count.id = id.clone();
                }
                error_capture
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .request_id = Some(id.clone());
                log.request_id.clone_from(&id);
                live_request_id = Some(id);
                log.retries += 1;
                drop(response);
                response = request.body(wire.clone()).send().await?;
            }
        }
        Ok(response)
    };
    let upstream = match wait_for_proxy_headers(
        send,
        header_timeout,
        share_permit
            .as_ref()
            .map(ShareConcurrencyPermit::cancellation_token),
        model_route_dispatch.as_ref(),
    )
    .await
    .map_err(|error| {
        // The watchdog and the send timer can expire on the same tick.
        if matches!(error, ProxyUpstreamRequestError::Cancelled)
            && text_stream.is_some()
            && share_permit
                .as_ref()
                .is_some_and(|p| p.watchdog_timeout.load(Ordering::Acquire))
        {
            ProxyUpstreamRequestError::ResponseHeaderTimeout
        } else {
            error
        }
    }) {
        Ok(response) => response,
        Err(ProxyUpstreamRequestError::ResponseHeaderTimeout) => {
            if let Some(permit) = &web_permit {
                permit.failed();
            }
            if let Some(guard) = recent_traffic_guard.as_mut() {
                guard.set_status(StatusCode::GATEWAY_TIMEOUT);
            }
            let owns_share_release = share_permit
                .as_ref()
                .is_none_or(ShareConcurrencyPermit::release_registry_lease);
            if owns_share_release {
                state.metrics.record_proxy_response_header_timeout();
                warn!(method = %method, host = %host, path = %log_path(&path_and_query), backend = %backend, share_id = %log_share_id, "proxy upstream response headers timed out");
            }
            if let Some(guard) = &mut share_llm_metrics_guard {
                guard.status = 504;
                guard.error_kind = Some("timeout".into());
                guard.terminal = Some("timeout");
            }
            let mut response = simple_response(
                StatusCode::GATEWAY_TIMEOUT,
                "upstream-response-header-timeout",
            );
            if text_stream.is_some() {
                state
                    .metrics
                    .record_proxy_status(StatusCode::GATEWAY_TIMEOUT);
            }
            if long_answer::user_text(parts, peer)
                && let (Some(id), Some(buyer), Some(email)) = (
                    route.share_id(),
                    api_user_id.as_deref(),
                    api_user_email.as_deref(),
                )
            {
                // The original reason was captured above for the seller.
                response = refusals::tag(
                    response,
                    parts,
                    (id, buyer, email),
                    refusals::Cause::Timeout(header_timeout),
                );
            }
            response
                .extensions_mut()
                .insert(RouterHeaderTimeout(header_timeout));
            return tunnel_failure(response, &state.proxy.request_body_budget);
        }
        Err(ProxyUpstreamRequestError::Cancelled) => {
            if let Some(guard) = &mut share_llm_metrics_guard {
                guard.terminal = Some("interrupted");
            }
            if let Some(guard) = recent_traffic_guard.as_mut() {
                guard.set_status(StatusCode::SERVICE_UNAVAILABLE);
            }
            return tunnel_failure(
                simple_response(StatusCode::SERVICE_UNAVAILABLE, "share-request-cancelled"),
                &state.proxy.request_body_budget,
            );
        }
        Err(ProxyUpstreamRequestError::Request(err)) => {
            if let Some(d) = market
                && err.is_connect()
            {
                d.sent.store(false, Ordering::Relaxed);
            }
            if let Some(guard) = recent_traffic_guard.as_mut() {
                guard.set_status(StatusCode::SERVICE_UNAVAILABLE);
            }
            if let Some(permit) = &web_permit {
                permit.failed();
            }
            if is_share_router_probe && state.proxy.has_pending_route(&route.subdomain).await {
                debug!(
                    method = %method,
                    host = %host,
                    path = %log_path(&path_and_query),
                    backend = %backend,
                    share_id = %log_share_id,
                    client_ip = %user_ip,
                    client_country = %user_country,
                    client_asn = %user_asn,
                    user_agent = %user_agent,
                    error = %logged_request_error(&err),
                    "proxy health probe accepted while replacement route registration is pending"
                );
                return empty_response(StatusCode::NO_CONTENT);
            }
            if is_health_check_request && !route.is_client_web() {
                state
                    .proxy
                    .record_health_probe_failure(route.subdomain.clone())
                    .await;
            }
            state
                .metrics
                .record_proxy_upstream_error(is_health_check_request && !route.is_client_web());
            warn!(
                method = %method,
                host = %host,
                path = %log_path(&path_and_query),
                backend = %backend,
                share_id = %log_share_id,
                client_ip = %user_ip,
                client_country = %user_country,
                client_asn = %user_asn,
                user_agent = %user_agent,
                error = %logged_request_error(&err),
                "proxy upstream request failed"
            );
            if let Some(guard) = &mut share_llm_metrics_guard {
                guard.status = 503;
                guard.error_kind = Some("upstream_error".into());
                guard.terminal = Some("transport_error");
            }
            if eligible
                && let (Some(share), Some(buyer), Some(email)) = (
                    route.share_id(),
                    api_user_id.as_deref(),
                    api_user_email.as_deref(),
                )
            {
                overflow::observe_offline(
                    &state,
                    share_llm_metrics_guard.as_mut(),
                    parts,
                    share,
                    email,
                );
                // The ingress context retains the original wire bytes. Only
                // this send error, before headers, may replay them.
                let response = Box::pin(overflow::disconnected(
                    &state,
                    parts,
                    Body::empty(),
                    (share, buyer, email),
                    allow_overflow,
                    &error_capture,
                ))
                .await;
                return tunnel_failure(response, &state.proxy.request_body_budget);
            }
            let mut response = simple_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "share-tunnel-connection-lost",
            );
            if parts.extensions.get::<responses_ws::Turn>().is_some()
                && let (Some(id), Some(buyer), Some(email)) = (
                    route.share_id(),
                    api_user_id.as_deref(),
                    api_user_email.as_deref(),
                )
            {
                response = refusals::tag(
                    response,
                    parts,
                    (id, buyer, email),
                    refusals::Cause::Offline(false),
                );
            }
            return tunnel_failure(response, &state.proxy.request_body_budget);
        }
    };

    if let Some(permit) = share_permit.as_ref() {
        permit.mark_response_headers_received();
    }
    body_context.stage("tunnel_headers", live_request_id.as_deref());
    let upstream_status = upstream.status();
    let mut response_headers = upstream.headers().clone();
    if is_health_check_request && method == axum::http::Method::GET && upstream_status.is_success()
    {
        route.observe_tunnel_encoding(&response_headers);
    }
    response_headers.remove(TUNNEL_BODY_HEADER);
    response_headers.remove(crate::ingress_context::WS_CAPABILITY);
    if let Some(value) = response_headers.remove("x-tokenswitch-internal-responses-transport")
        && let Some(turn) = parts.extensions.get::<responses_ws::Turn>()
    {
        turn.transport(&value);
    }
    if let Some((grant, raw)) = continuation
        && overflow::refused(upstream_status, &response_headers)
    {
        if let Some(guard) = &mut share_llm_metrics_guard {
            guard.response_headers(upstream_status, &response_headers);
        }
        if let Some(guard) = &mut recent_traffic_guard {
            guard.set_status(upstream_status);
        }
        return overflow::defer(grant, parts, raw, route.share_id().unwrap());
    }
    let limit = response_headers
        .remove(crate::route_breaker::claude::HEADER)
        .filter(|_| route.is_share() && upstream_status == StatusCode::TOO_MANY_REQUESTS)
        .and_then(|v| crate::route_breaker::claude::Limit::parse(v.to_str().ok()?));
    let confirmed = response_headers
        .remove(OPENAI_PERSISTENT_HEADER)
        .is_some_and(|v| v == "1")
        && upstream_status.is_success()
        && persistent_candidate;
    let confirmed = confirmed || slow_market;
    if long_wait && let Some(permit) = &share_permit {
        permit.persistent_reasoning(confirmed);
    }
    let mut response_timeouts = if text_stream.is_some() {
        ProxyResponseTimeouts::text_stream(&state.config.proxy_stream)
    } else {
        ProxyResponseTimeouts::from(&state.config.proxy_stream)
    };
    if confirmed {
        response_timeouts.first_event = response_timeouts.first_event.max(PERSISTENT_START);
        response_timeouts.idle = response_timeouts.idle.max(PERSISTENT_IDLE);
    }
    let start_wait = text_stream.map(|_| response_timeouts.first_event);
    let upload_failed = route.is_share() && upload_failure(upstream_status, &response_headers);
    let ingress_rejection = if upload_failed && upstream_status == StatusCode::BAD_REQUEST {
        Some(simple_response(
            StatusCode::BAD_GATEWAY,
            "share-tunnel-upload-failed",
        ))
    } else {
        ingress_rejection_response(
            &state,
            upstream_status,
            &response_headers,
            &route,
            &path_and_query,
            Some(&{
                error_capture
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
            }),
        )
    };
    let status = ingress_rejection
        .as_ref()
        .map(Response::status)
        .unwrap_or(upstream_status);
    let response_length = upstream.content_length();
    let upstream_body = upstream.bytes_stream().inspect({
        let capture = debug_capture.clone();
        let mut timing = body_context.stream_timing(live_request_id.as_deref());
        move |chunk| {
            if let Ok(bytes) = chunk {
                if let Some(timing) = timing.as_mut() {
                    timing.first();
                }
                capture.chunk("client-response", bytes);
            } else {
                capture.incomplete("client_read_error");
            }
        }
    });
    let upstream_body = if status.is_success()
        && let Some(wait) = long_answer::wait(parts)
        && (long_answer::committed(parts) || wait.check_stream(&response_headers))
        && let Some(permit) = &share_permit
    {
        match long_answer::validated(
            &state,
            wait,
            upstream_body,
            &mut response_headers,
            permit,
            &mut response_timeouts,
        )
        .await
        {
            Ok(stream) => futures_util::future::Either::Left(stream),
            Err(failure) => {
                let (status, terminal) = match failure {
                    long_answer::Failure::Invalid => (StatusCode::BAD_GATEWAY, "protocol_error"),
                    long_answer::Failure::Broken => (StatusCode::BAD_GATEWAY, "transport_error"),
                    long_answer::Failure::Timeout => (StatusCode::GATEWAY_TIMEOUT, "timeout"),
                };
                if let Some(guard) = recent_traffic_guard.as_mut() {
                    guard.set_status(status);
                }
                state.metrics.record_proxy_status(status);
                if let Some(guard) = &mut share_llm_metrics_guard {
                    guard.status = status.as_u16();
                    guard.error_kind = Some(terminal.into());
                    guard.terminal = Some(terminal);
                }
                let mut response = simple_response(status, terminal);
                if let Some(wait) = start_wait
                    && matches!(failure, long_answer::Failure::Timeout)
                {
                    if !permit.watchdog_timeout.load(Ordering::Acquire) {
                        state.metrics.record_proxy_stream_first_event_timeout();
                    }
                    let language = Language::from(parts.headers.get(header::ACCEPT_LANGUAGE));
                    response = json_response(
                        status,
                        serde_json::json!({
                            "code":ProxyStreamFailure::FirstEventTimeout.code(),
                            "message":crate::proxy_stream::no_answer(wait, language)
                        }),
                    );
                }
                response.extensions_mut().insert(failure);
                return response;
            }
        }
    } else {
        futures_util::future::Either::Right(upstream_body.map(|r| r.map_err(std::io::Error::other)))
    };
    if let Some(guard) = recent_traffic_guard.as_mut() {
        guard.set_status(status);
    }
    if list.is_none() {
        state.metrics.record_proxy_status(status);
    }
    if let Some(guard) = &mut share_llm_metrics_guard {
        guard.response_headers(status, &response_headers);
    }
    if is_health_check_request && route.is_client_web() {
        // Only the probe coordinator may retire a Web route. One closed
        // channel is ambiguous and must never poison the next generation.
        if method == axum::http::Method::GET && status.is_success() {
            route.observe_web_capacity(&response_headers);
        }
    } else if is_health_check_request {
        if forwarded_probe && status.is_success() {
            route.record_probe_success();
        }
        if status.is_success() || !probe_status_indicts_route(status) {
            state
                .proxy
                .clear_health_probe_failure(&route.subdomain)
                .await;
            if !status.is_success() {
                debug!(
                    host = %host,
                    path = %log_path(&path_and_query),
                    backend = %backend,
                    share_id = %log_share_id,
                    status = status.as_u16(),
                    "proxy health probe refused by the backend, route left healthy"
                );
            }
        } else {
            state
                .proxy
                .record_health_probe_failure(route.subdomain.clone())
                .await;
        }
    }
    // Share owners can read their ban list, addresses included. A market
    // buyer must not appear there; the market has its own limits.
    if ingress_rejection.is_none()
        && market.is_none()
        && is_abuse_tracked_api_path(&path)
        && let Some(share_id) = route.share_id.as_deref()
        && let Some(reason_code) = share_abuse_signal(upstream_status, &response_headers)
        && let Some(decision) = state
            .share_abuse
            .record_violation(share_id, &user_ip, reason_code)
            .await
    {
        match state.store.create_share_client_ban(&decision).await {
            Ok(ban) => {
                state.share_abuse.activate(ban).await;
                warn!(
                    method = %method,
                    host = %host,
                    path = %log_path(&path_and_query),
                    share_id,
                    client_ip = %user_ip,
                    reason_code,
                    failures_10m = decision.failure_count,
                    ban_secs = (decision.banned_until - decision.banned_at).num_seconds(),
                    "proxy client banned from Share: typed abuse threshold reached"
                );
            }
            Err(error) => {
                warn!(
                    share_id,
                    client_ip = %user_ip,
                    reason_code,
                    error = %error,
                    "persist Share client ban failed; enforcement remains fail-open"
                );
            }
        }
    }
    if let Some(mut response) = ingress_rejection {
        if market.is_some() {
            response
                .extensions_mut()
                .insert(crate::token_market::IngressRejected);
        }
        return tunnel_failure(response, &state.proxy.request_body_budget);
    }
    let is_event_stream = is_event_stream_response(&response_headers);
    let encoded_stream = is_event_stream && response_headers.contains_key(header::CONTENT_ENCODING);
    // Token counts are not answers, and an encoded stream hides its last event.
    let answer = model_route_dispatch
        .filter(|_| !is_token_count_path(&path) && !encoded_stream)
        .and_then(|d| d.answer(status));
    let signal = route
        .is_share()
        .then(|| {
            crate::request_moderation::feedback::Signal::headers(upstream_status, &response_headers)
        })
        .flatten();
    let mut policy = moderated
        .and_then(|context| context.0)
        .zip(route.share_id.as_deref())
        .filter(|(s, _)| {
            api_user_id.as_deref() == Some(s.user_id.as_str()) && !is_health_check_request
        })
        .map(|(subject, share)| {
            crate::request_moderation::feedback::Observer::new(
                state.request_moderation.clone(),
                subject,
                share,
                live_request_id.as_deref(),
            )
        });
    if let Some(observer) = &mut policy {
        observer.observe(signal);
    }
    if !is_event_stream {
        drop(policy.take());
    }

    // Stream the response body instead of buffering it entirely.
    // This is critical for SSE (text/event-stream) responses so that
    // downstream clients receive chunks in real time.
    let protocol = is_event_stream
        .then(|| ProxyStreamProtocol::from_path(&path))
        .flatten();
    let language = parts
        .extensions
        .get::<Language>()
        .copied()
        .unwrap_or_else(|| Language::from(parts.headers.get(header::ACCEPT_LANGUAGE)));
    let mut output = StreamOutput::new(stream_model, language);
    output.start_wait = start_wait;
    let delivery = (market.is_some() && protocol == Some(ProxyStreamProtocol::OpenAiResponses))
        .then(|| output.defer_until_delivery());
    // Keep the protocol for terminal accounting, but never split encoded
    // wire bytes at apparent SSE boundaries or append a plaintext error.
    let plain_sse = is_event_stream && !(text_stream.is_some() && encoded_stream);
    let body_stream = proxy_response_body_stream(
        upstream_body,
        protocol,
        plain_sse,
        output,
        response_timeouts,
        state.metrics.clone(),
        ProxyResponseLifecycle {
            answer: answer.clone(),
            comparison: comparison.filter(|_| {
                status.is_success() && !response_headers.contains_key(header::CONTENT_ENCODING)
            }),
            policy,
            _web: web_permit,
            _route: Some(route_inflight_guard),
            share: share_permit,
            _free_share_ip: free_share_ip_permit,
            _recent_traffic: recent_traffic_guard,
            _share_llm_metrics: share_llm_metrics_guard,
            _metrics: metrics_permit,
            error_snapshot: if api_user_email.is_some() && is_llm_inference_request(&method, &path)
            {
                share_error_snapshot_context(
                    &state,
                    route.share_id.as_deref(),
                    history_scope,
                    method.as_str(),
                    &path,
                    live_request_id.as_deref(),
                    api_user_email.as_deref(),
                    status,
                    &response_headers,
                    is_event_stream,
                    request_source,
                )
            } else {
                None
            },
            ..Default::default()
        },
    );
    let preview = if status.is_success() && !response_headers.contains_key(header::CONTENT_ENCODING)
    {
        state.proxy.image_previews.capture(
            route.share_id.as_deref(),
            live_request_id.as_deref(),
            api_user_email.as_deref(),
            &path,
        )
    } else {
        None
    };
    let body = if let Some(capture) = preview {
        Body::from_stream(capture.observe(body_stream, is_event_stream, response_length))
    } else {
        Body::from_stream(body_stream)
    };

    let mut response = Response::new(body);
    *response.status_mut() = status;
    response.headers_mut().clear();
    copy_upstream_response_headers(&response_headers, response.headers_mut());
    if let Some(delivery) = delivery {
        response.extensions_mut().insert(delivery);
    }
    if let Some(answer) = answer {
        response.extensions_mut().insert(answer);
    }
    if let Some(signal) = signal {
        response.extensions_mut().insert(signal);
    }
    if upload_failed {
        response = tunnel_failure(response, &state.proxy.request_body_budget);
    }
    if let Some(limit) = limit {
        response.extensions_mut().insert(limit);
    }
    if is_dashboard_test
        && let Some(id) = live_request_id
            .as_deref()
            .filter(|id| id.starts_with("req_image_test_"))
        && let Ok(id) = HeaderValue::from_str(id)
    {
        response
            .headers_mut()
            .insert("x-tokenswitch-request-id", id);
    }
    if is_event_stream {
        response.headers_mut().remove(header::CONTENT_LENGTH);
    }
    if is_share_router_probe {
        debug!(
            method = %method,
            host = %host,
            path = %log_path(&path_and_query),
            backend = %backend,
            status = %status.as_u16(),
            share_id = %log_share_id,
            client_ip = %user_ip,
            client_country = %user_country,
            client_asn = %user_asn,
            user_agent = %user_agent,
            "proxy health probe completed"
        );
    } else {
        macro_rules! completed {
            ($level:ident) => {
                $level!(
                    method = %method,
                    host = %host,
                    path = %log_path(&path_and_query),
                    backend = %backend,
                    status = %status.as_u16(),
                    share_id = %log_share_id,
                    client_ip = %user_ip,
                    client_country = %user_country,
                    client_asn = %user_asn,
                    user_agent = %user_agent,
                    ingress_id = %body_context.request_id,
                    request_id = live_request_id.as_deref(),
                    "proxy request completed"
                );
            };
        }
        if quiet_internal_read(is_internal_share_router_path, &method, status) {
            completed!(debug);
        } else {
            completed!(info);
        }
    }
    if market.is_some() {
        response
            .extensions_mut()
            .insert(crate::token_market::ClientSignals::read(&response_headers));
        response
            .extensions_mut()
            .insert(crate::token_market::FromClient);
    }
    let response = debug_capture.response(response);
    if let (Some(list), Some(share), Some(email)) =
        (list, route.share_id(), api_user_email.as_deref())
    {
        return list
            .client(&state.store, share, email, &parts.headers, response)
            .await;
    }
    if request_source == "user" {
        return overflow::client(
            &state,
            parts,
            response,
            (
                route.share_id(),
                api_user_id.as_deref(),
                api_user_email.as_deref(),
            ),
            allow_overflow,
        )
        .await;
    }
    response
}

#[derive(Debug, Clone)]
struct LocalRequestedModelBlocked;

fn requested_model_blocked_response(app_type: &str, requested_model: &str) -> Response {
    let mut response = unified_api_error_response(
        StatusCode::FORBIDDEN,
        "share_requested_model_blocked",
        "the requested model is disabled for this Share",
        serde_json::json!({ "appType": app_type, "requestedModel": requested_model }),
    );
    response.headers_mut().insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static("share_requested_model_blocked"),
    );
    response.headers_mut().insert(
        "x-tokenswitch-error-scope",
        HeaderValue::from_static("share"),
    );
    response.extensions_mut().insert(LocalRequestedModelBlocked);
    response
}

/// Whether a non-2xx probe answer is evidence that the *route* is unhealthy.
///
/// A probe that comes back rate limited or malformed reached the backend over
/// the tunnel and got a deliberate answer about *that request* — which is the
/// one thing a health probe exists to establish. Counting those as probe
/// failures poisons the subdomain's failure cache for its whole TTL (every
/// later probe then short-circuits to `connection-lost-cached`) and, on a
/// client-web route, retires a target that was working, so a share sitting in
/// its own account cooldown takes its route down with it.
///
/// Everything else still counts, deliberately including 401 and 403: the caller
/// here is the router presenting the secret registered with this route, so a
/// refusal is evidence the registration is stale, and retiring the route is the
/// cure rather than the damage.
pub(crate) fn probe_status_indicts_route(status: StatusCode) -> bool {
    !matches!(
        status,
        StatusCode::BAD_REQUEST
            | StatusCode::CONFLICT
            | StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::UNPROCESSABLE_ENTITY
            | StatusCode::TOO_MANY_REQUESTS
    )
}

/// A late recheck must never close a draining route (it may still be
/// serving a response), a candidate, or a more recent active transport.
pub(crate) async fn retire_failed_client_web_probe(
    proxy: &ProxyRegistry,
    route: &RouteEntry,
    revision: usize,
) -> bool {
    let mut routes = proxy.routes.write().await;
    let Some(slot) = routes.get_mut(route.subdomain()) else {
        return false;
    };
    if !route.is_client_web()
        || route.connection_id().is_none()
        || !slot.candidates.is_empty()
        || !slot.active.as_ref().is_some_and(|current| {
            Arc::ptr_eq(&current.transport, &route.transport)
                && current.probe_revision() == revision
        })
    {
        return false;
    }
    let removed = slot.active.take().unwrap();
    slot.mark_reconnecting();
    drop(routes);
    if let Some(shutdown) = removed.shutdown {
        shutdown.shutdown();
    }
    warn!(subdomain = %route.subdomain, installation_id = route.installation_id().unwrap_or("-"),
        generation=route.generation, "retired client web route after confirmed backend health failure");
    true
}

fn is_image_generation_submit_path(path: &str) -> bool {
    matches!(
        path.trim_start_matches('/'),
        "v1/images/generations" | "images/generations"
    )
}

fn proxy_request_body_limit(path_and_query: &str, limits: &ProxyStreamConfig) -> usize {
    match path_and_query
        .split_once('?')
        .map_or(path_and_query, |(path, _)| path)
        .trim_start_matches('/')
    {
        "v1/images/generations" | "images/generations" | "v1/images/edits" | "images/edits" => {
            limits.image_request_body_limit_bytes()
        }
        "v1/videos" | "v1/videos/generations" | "videos/generations" => {
            limits.media_request_body_limit_bytes()
        }
        _ => limits.request_body_limit_bytes(),
    }
}

async fn read_proxy_request_body(
    state: &ServerState,
    context: &BodyContext,
    headers: &HeaderMap,
    body: Body,
    path: &str,
    surface: &str,
) -> Result<Bytes, BodyFailure> {
    let result = context
        .collect(
            body,
            headers,
            proxy_request_body_limit(path, &state.config.proxy_stream),
            &state.config.proxy_stream,
            &state.proxy.request_body_budget,
            surface,
        )
        .await;
    if result.as_ref().is_err_and(|error| error.kind.is_timeout()) {
        state.metrics.record_proxy_request_body_timeout();
    }
    if let Ok(wire) = &result
        && let Some(wait) = context.answer_wait.get()
    {
        wait.inspect(state, context, headers, wire, path, surface)
            .await;
    }
    result
}

struct InspectedRequestBody {
    bytes: Bytes,
    _workspace: crate::proxy_request_body::JsonWorkspace,
}
impl std::ops::Deref for InspectedRequestBody {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

async fn inspect_proxy_request_body(
    state: &ServerState,
    context: &BodyContext,
    headers: &HeaderMap,
    wire: &Bytes,
    path: &str,
    surface: &str,
) -> Result<InspectedRequestBody, BodyFailure> {
    let config = &state.config.proxy_stream;
    let budget = &state.proxy.request_body_budget;
    let bytes = context
        .decoded(
            wire,
            headers,
            proxy_request_body_limit(path, config),
            config,
            budget,
            surface,
        )
        .await?;
    let workspace = context.json_workspace(&bytes, headers, config, budget, surface)?;
    Ok(InspectedRequestBody {
        bytes,
        _workspace: workspace,
    })
}

async fn await_share_request_or_cancel<F>(
    cancellation: &CancellationToken,
    future: F,
) -> Option<F::Output>
where
    F: Future,
{
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => None,
        output = future => Some(output),
    }
}

#[derive(Debug)]
enum ProxyUpstreamRequestError {
    ResponseHeaderTimeout,
    Cancelled,
    Request(reqwest::Error),
}

#[derive(Debug)]
enum ProxyUpstreamBodyReadError {
    Timeout,
    Cancelled,
    TooLarge,
    Request(reqwest::Error),
}

fn outgoing_body(
    state: &ServerState,
    exposure: Option<crate::secret_protection::Exposure>,
    body: Bytes,
) -> reqwest::Body {
    match exposure {
        Some(exposure) => exposure.outgoing(state.store.clone(), body),
        None => body.into(),
    }
}

async fn send_proxy_upstream_request(
    request: reqwest::RequestBuilder,
    timeout: Duration,
    cancellation: Option<CancellationToken>,
    dispatch: Option<&ModelRouteDispatch>,
) -> Result<reqwest::Response, ProxyUpstreamRequestError> {
    wait_for_proxy_headers(request.send(), timeout, cancellation, dispatch).await
}

async fn wait_for_proxy_headers(
    send: impl Future<Output = reqwest::Result<reqwest::Response>>,
    timeout: Duration,
    cancellation: Option<CancellationToken>,
    dispatch: Option<&ModelRouteDispatch>,
) -> Result<reqwest::Response, ProxyUpstreamRequestError> {
    let cancellation = cancellation.unwrap_or_default();
    let mut waiting = HeaderWait {
        dispatch,
        cancellation: &cancellation,
    };
    let result = tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(ProxyUpstreamRequestError::Cancelled),
        result = tokio::time::timeout(timeout, send) => match result {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(error)) => Err(ProxyUpstreamRequestError::Request(error)),
            Err(_) => Err(ProxyUpstreamRequestError::ResponseHeaderTimeout),
        },
    };
    if let Some(dispatch) = waiting.dispatch.take() {
        dispatch.send_finished(&result);
    }
    result
}

async fn read_proxy_upstream_body(
    response: reqwest::Response,
    limit: usize,
    timeout: Duration,
    cancellation: CancellationToken,
) -> Result<Bytes, ProxyUpstreamBodyReadError> {
    let read = async move {
        let mut stream = response.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(ProxyUpstreamBodyReadError::Request)?;
            if body.len().saturating_add(chunk.len()) > limit {
                return Err(ProxyUpstreamBodyReadError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Bytes::from(body))
    };
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(ProxyUpstreamBodyReadError::Cancelled),
        result = tokio::time::timeout(timeout, read) => match result {
            Ok(result) => result,
            Err(_) => Err(ProxyUpstreamBodyReadError::Timeout),
        },
    }
}

fn image_generation_request_wants_stream(body: &[u8]) -> bool {
    crate::proxy_request_body::json_fields(body)
        .and_then(|fields| fields.stream)
        .and_then(|raw| serde_json::from_str::<bool>(raw.get()).ok())
        .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
async fn handle_image_generation_stream_submit(
    state: &ServerState,
    route: &RouteEntry,
    route_inflight_guard: RouteInflightGuard,
    prepared: (Bytes, String, String),
    exposure: Option<crate::secret_protection::Exposure>,
    api_user_email: Option<String>,
    history_scope: Option<i64>,
    user_ip: String,
    user_country: String,
    request_source: &str,
    model_route_dispatch: Option<ModelRouteDispatch>,
    display_agent: Option<crate::agent_detect::AgentKey>,
) -> Response {
    let Some(share_id) = route.share_id.as_deref() else {
        return json_error_response(StatusCode::NOT_FOUND, "share-not-found");
    };
    let error_capture = ShareErrorCapture {
        history_scope,
        store: state.store.clone(),
        share_id: Some(share_id.to_string()),
        skip: false,
        method: "POST".into(),
        path: "/v1/images/generations".into(),
        request_id: None,
        caller_email: api_user_email.clone(),
        request_source: request_source.to_string(),
    };
    let json_error_response = {
        let error_capture = error_capture.clone();
        move |status: StatusCode, message: &str| error_capture.json_message(status, message)
    };
    let share = match state.store.get_share_for_test(share_id).await {
        Ok(Some(share)) => share,
        Ok(None) => return json_error_response(StatusCode::NOT_FOUND, "share-not-found"),
        Err(err) => {
            warn!(share_id = %share_id, error = %err, "image generation share lookup failed");
            return json_error_response(StatusCode::SERVICE_UNAVAILABLE, "share-lookup-failed");
        }
    };
    let Some((provider_id, provider_name)) = codex_image_generation_provider(&share) else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "codex image generation is not enabled for the bound provider",
        );
    };
    let admission_request_id = Uuid::new_v4().to_string();
    let mut error_capture = error_capture;
    error_capture.request_id = Some(admission_request_id.clone());
    let json_error_response = {
        let error_capture = error_capture.clone();
        move |status: StatusCode, message: &str| error_capture.json_message(status, message)
    };
    let share_permit = match state
        .proxy
        .try_acquire_share_permit(
            &admission_request_id,
            share_id,
            Some("codex"),
            route.parallel_limit,
            api_user_email.as_deref(),
        )
        .await
    {
        Ok(permit) => permit,
        Err(exceeded) => {
            return llm_concurrency_response(
                "codex",
                "tokenswitch_share_concurrency_limit_exceeded",
                "share",
                exceeded,
                false,
                &admission_request_id,
                format!(
                    "Share concurrency limit has been reached ({}/{}). Wait for an in-flight request to finish.",
                    exceeded.current, exceeded.limit
                ),
                Some(&error_capture),
            );
        }
    };
    let free_share_ip_permit = if route.is_free_share && state.config.free_share_ip_limit_enabled()
    {
        match state
            .proxy
            .try_acquire_free_share_ip_permit(&user_ip, state.config.free_share_ip_parallel_limit)
            .await
        {
            Ok(permit) => Some(permit),
            Err(exceeded) => {
                return llm_concurrency_response(
                    "codex",
                    "tokenswitch_free_share_ip_concurrency_limit_exceeded",
                    "free_share_ip",
                    exceeded,
                    false,
                    &admission_request_id,
                    format!(
                        "Free Share IP concurrency limit has been reached ({}/{}). Wait for an in-flight request to finish.",
                        exceeded.current, exceeded.limit
                    ),
                    Some(&error_capture),
                );
            }
        }
    } else {
        None
    };
    if let Some(permit) = free_share_ip_permit.as_ref() {
        share_permit.register_keyed_permit(permit);
    }
    let image_permit = match state
        .proxy
        .try_acquire_image_permit(share_id, IMAGE_JOB_MAX_RUNNING_PER_SHARE as i64)
        .await
    {
        Ok(permit) => permit,
        Err(exceeded) => {
            return llm_concurrency_response(
                "codex",
                "tokenswitch_image_concurrency_limit_exceeded",
                "image",
                exceeded,
                false,
                &admission_request_id,
                format!(
                    "Image generation concurrency limit has been reached ({}/{}). Wait for the active image request to finish.",
                    exceeded.current, exceeded.limit
                ),
                Some(&error_capture),
            );
        }
    };
    share_permit.register_keyed_permit(&image_permit);
    let share_cancellation = share_permit.cancellation_token();

    let (upstream_body, model, output_format) = prepared;
    // Keep the legacy result-log schema readable, but do not persist prompts
    // for new image requests. Unified media Usage is intentionally metadata-only.
    let prompt_preview = None;
    let output_format = normalize_image_output_format(&output_format);

    let log_meta = ImageStreamLogMeta {
        request_id: admission_request_id.clone(),
        share_id: share_id.to_string(),
        installation_id: route.installation_id().unwrap_or_default().to_string(),
        share_name: route
            .share_name
            .clone()
            .unwrap_or_else(|| share_id.to_string()),
        provider_id,
        provider_name,
        app_type: "codex".into(),
        model,
        created_at: chrono::Utc::now().timestamp(),
        prompt_preview,
        created_by_email: api_user_email.clone(),
        client_ip: Some(user_ip.clone()),
        user_country: Some(user_country.clone()),
    };
    let start_log = async || {
        if let Err(err) = record_image_stream_log(
            &state.store,
            &state.config,
            &log_meta,
            ImageStreamLogOutcome {
                status: "running",
                status_code: None,
                latency_ms: 0,
                completed_at: None,
                error_message: None,
                result_mime_type: None,
                result_size_bytes: None,
                result_storage_key: None,
                result_access_token: None,
            },
        )
        .await
        {
            warn!(request_id = %log_meta.request_id, error = %err, "record image stream start log failed");
        }
    };
    // Don't leave a running image log if another trial wins during admission.
    if model_route_dispatch.is_none() {
        start_log().await;
    }
    let target = format!("http://{}/v1/images/generations", route.backend);
    let mut builder = state
        .proxy_http
        .post(target)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "text/event-stream")
        .header("X-TokenSwitch-Share-Subdomain", route.subdomain.as_str())
        .header(SHARE_DATA_SOURCE_HEADER, "direct");
    if let Some(share_id) = route.share_id.as_deref() {
        builder = builder.header("X-TokenSwitch-Share-Id", share_id);
    }
    if let Some(email) = api_user_email.as_deref() {
        builder = builder.header("X-TokenSwitch-User-Email", email);
    }
    builder = with_share_user_country_headers(builder, Some(user_country.as_str()));

    let metrics_permit = state.metrics.proxy_request_started();
    let request_id = admission_request_id;
    let Some(signed_builder) = await_share_request_or_cancel(
        &share_cancellation,
        with_signed_ingress_context(
            state,
            builder,
            route,
            format!("{}.{}", route.subdomain, state.config.tunnel_domain),
            &request_id,
            api_user_email.clone(),
            Some(user_country.clone()),
            &axum::http::Method::POST,
            &upstream_body,
            Some(&error_capture),
        ),
    )
    .await
    else {
        return json_error_response(StatusCode::SERVICE_UNAVAILABLE, "share-request-cancelled");
    };
    builder = match signed_builder {
        Ok(builder) => builder,
        Err(response) => return response,
    };
    if await_share_request_or_cancel(
        &share_cancellation,
        state.recent_traffic.record_with_id(
            request_id.clone(),
            share_id.to_string(),
            route.share_name.clone(),
            Some(route.subdomain.clone()),
            Some(user_country.clone()),
            api_user_email.clone(),
            display_agent,
        ),
    )
    .await
    .is_none()
    {
        return json_error_response(StatusCode::SERVICE_UNAVAILABLE, "share-request-cancelled");
    }
    let mut recent_traffic_guard = Some(RecentTrafficGuard::new(
        state.recent_traffic.clone(),
        request_id.clone(),
    ));

    let request_started = Instant::now();
    let mut header_timeout = model_route_header_timeout(
        &state.config.proxy_stream,
        false,
        model_route_dispatch.as_ref().and_then(|d| d.header_timeout),
    );
    if let Some(dispatch) = &model_route_dispatch
        && let Err(reorder) =
            dispatch.start(&state.metrics, &share_cancellation, &mut header_timeout)
    {
        return axum::Extension(reorder).into_response();
    }
    let send = send_proxy_upstream_request(
        builder.body(outgoing_body(state, exposure, upstream_body)),
        header_timeout,
        Some(share_permit.cancellation_token()),
        model_route_dispatch.as_ref(),
    );
    let upstream = if model_route_dispatch.is_some() {
        tokio::join!(send, start_log()).0
    } else {
        send.await
    };
    let upstream = match upstream {
        Ok(response) => response,
        Err(ProxyUpstreamRequestError::ResponseHeaderTimeout) => {
            if let Some(guard) = recent_traffic_guard.as_mut() {
                guard.set_status(StatusCode::GATEWAY_TIMEOUT);
            }
            if share_permit.release_registry_lease() {
                state.metrics.record_proxy_response_header_timeout();
            }
            let message = "upstream response headers timed out";
            if let Err(log_err) = record_image_stream_log(
                &state.store,
                &state.config,
                &log_meta,
                ImageStreamLogOutcome {
                    status: "failed",
                    status_code: Some(StatusCode::GATEWAY_TIMEOUT.as_u16()),
                    latency_ms: request_started.elapsed().as_millis() as u64,
                    completed_at: Some(chrono::Utc::now().timestamp()),
                    error_message: Some(message.into()),
                    result_mime_type: None,
                    result_size_bytes: None,
                    result_storage_key: None,
                    result_access_token: None,
                },
            )
            .await
            {
                warn!(request_id = %log_meta.request_id, error = %log_err, "record image stream header timeout log failed");
            }
            let mut response = json_error_response(StatusCode::GATEWAY_TIMEOUT, message);
            response
                .extensions_mut()
                .insert(RouterHeaderTimeout(header_timeout));
            return response;
        }
        Err(ProxyUpstreamRequestError::Cancelled) => {
            if let Some(guard) = recent_traffic_guard.as_mut() {
                guard.set_status(StatusCode::SERVICE_UNAVAILABLE);
            }
            let message = "image request cancelled while waiting for response headers";
            record_image_stream_failure(
                &state.store,
                &state.config,
                &log_meta,
                request_started,
                StatusCode::SERVICE_UNAVAILABLE.as_u16(),
                message.into(),
            )
            .await;
            return json_error_response(StatusCode::SERVICE_UNAVAILABLE, message);
        }
        Err(ProxyUpstreamRequestError::Request(err)) => {
            if let Some(guard) = recent_traffic_guard.as_mut() {
                guard.set_status(StatusCode::SERVICE_UNAVAILABLE);
            }
            state.metrics.record_proxy_upstream_error(false);
            warn!(
                share_id = %share_id,
                client_ip = %user_ip,
                client_country = %user_country,
                error = %logged_request_error(&err),
                "image generation stream upstream request failed"
            );
            if let Err(log_err) = record_image_stream_log(
                &state.store,
                &state.config,
                &log_meta,
                ImageStreamLogOutcome {
                    status: "failed",
                    status_code: None,
                    latency_ms: request_started.elapsed().as_millis() as u64,
                    completed_at: Some(chrono::Utc::now().timestamp()),
                    error_message: Some(format!("connection-lost: {err}")),
                    result_mime_type: None,
                    result_size_bytes: None,
                    result_storage_key: None,
                    result_access_token: None,
                },
            )
            .await
            {
                warn!(request_id = %log_meta.request_id, error = %log_err, "record image stream connection failure log failed");
            }
            return json_error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                &format!("connection-lost: {err}"),
            );
        }
    };
    share_permit.mark_response_headers_received();
    let status = upstream.status();
    if let Some(guard) = recent_traffic_guard.as_mut() {
        guard.set_status(status);
    }
    let response_headers = upstream.headers().clone();
    if let Some(response) = ingress_rejection_response(
        state,
        status,
        &response_headers,
        route,
        "/v1/images/generations",
        Some(&error_capture),
    ) {
        let mapped_status = response.status();
        state.metrics.record_proxy_status(mapped_status);
        let error_message = header_str(response.headers(), "x-share-router-error-reason");
        if let Err(err) = record_image_stream_log(
            &state.store,
            &state.config,
            &log_meta,
            ImageStreamLogOutcome {
                status: "failed",
                status_code: Some(mapped_status.as_u16()),
                latency_ms: request_started.elapsed().as_millis() as u64,
                completed_at: Some(chrono::Utc::now().timestamp()),
                error_message: Some(error_message.to_string()),
                result_mime_type: None,
                result_size_bytes: None,
                result_storage_key: None,
                result_access_token: None,
            },
        )
        .await
        {
            warn!(request_id = %log_meta.request_id, error = %err, "record image stream ingress rejection failed");
        }
        return response;
    }
    state.metrics.record_proxy_status(status);
    if !status.is_success() {
        let status_code = status;
        let (response_body, error_message) = match read_proxy_upstream_body(
            upstream,
            MAX_PROXY_ERROR_RESPONSE_BODY_BYTES,
            Duration::from_secs(state.config.proxy_stream.first_event_timeout_secs),
            share_permit.cancellation_token(),
        )
        .await
        {
            Ok(body) => {
                let message = compact_prompt_preview(&String::from_utf8_lossy(&body), 1000);
                (Some(body), message)
            }
            Err(ProxyUpstreamBodyReadError::Timeout) => {
                if share_permit.release_registry_lease() {
                    state.metrics.record_proxy_stream_first_event_timeout();
                }
                (None, "upstream error response body timed out".into())
            }
            Err(ProxyUpstreamBodyReadError::Cancelled) => {
                (None, "upstream error response body was cancelled".into())
            }
            Err(ProxyUpstreamBodyReadError::TooLarge) => (
                None,
                format!(
                    "upstream error response body exceeded {} bytes",
                    MAX_PROXY_ERROR_RESPONSE_BODY_BYTES
                ),
            ),
            Err(ProxyUpstreamBodyReadError::Request(error)) => (
                None,
                format!("failed to read upstream error response: {error}"),
            ),
        };
        let snapshot_reason = match &response_body {
            Some(body) if body.is_empty() => "empty_body",
            Some(_) => "buffered",
            None => "read_failed",
        };
        let (snapshot_text, snapshot_truncated) = match &response_body {
            Some(body) if !body.is_empty() => truncate_error_snapshot_body(body),
            _ => (String::new(), false),
        };
        if let Some(history_scope) = history_scope {
            spawn_share_error_snapshot(
                state.store.clone(),
                NewShareRequestErrorSnapshot {
                    history_scope,
                    share_id: log_meta.share_id.clone(),
                    request_id: Some(log_meta.request_id.clone()),
                    status_code: status_code.as_u16(),
                    method: Some("POST".into()),
                    path: Some("/v1/images/generations".into()),
                    content_type: response_headers
                        .get(header::CONTENT_TYPE)
                        .and_then(|value| value.to_str().ok())
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string),
                    caller_email: api_user_email.clone(),
                    body_text: snapshot_text,
                    body_truncated: snapshot_truncated,
                    body_capture_reason: snapshot_reason.into(),
                    request_source: request_source.to_string(),
                },
            );
        }
        if let Err(err) = record_image_stream_log(
            &state.store,
            &state.config,
            &log_meta,
            ImageStreamLogOutcome {
                status: "failed",
                status_code: Some(status_code.as_u16()),
                latency_ms: request_started.elapsed().as_millis() as u64,
                completed_at: Some(chrono::Utc::now().timestamp()),
                error_message: Some(error_message.clone()),
                result_mime_type: None,
                result_size_bytes: None,
                result_storage_key: None,
                result_access_token: None,
            },
        )
        .await
        {
            warn!(request_id = %log_meta.request_id, error = %err, "record image stream upstream failure log failed");
        }
        return match response_body {
            Some(body) => buffered_upstream_response(status_code, &response_headers, body),
            None => {
                let mut capture = error_capture.clone();
                capture.skip = true;
                capture.json_message(StatusCode::BAD_GATEWAY, &error_message)
            }
        };
    }

    let answer = model_route_dispatch.and_then(|d| d.answer(status));
    let stream = image_response_body_stream(
        upstream.bytes_stream(),
        output_format,
        state.store.clone(),
        state.config.clone(),
        state.metrics.clone(),
        ProxyResponseTimeouts::from(&state.config.proxy_stream),
        ProxyResponseLifecycle {
            answer: answer.clone(),
            _route: Some(route_inflight_guard),
            share: Some(share_permit),
            _free_share_ip: free_share_ip_permit,
            _image: Some(image_permit),
            _recent_traffic: recent_traffic_guard,
            _metrics: Some(metrics_permit),
            ..Default::default()
        },
        log_meta,
        request_started,
        status.as_u16(),
    );
    let mut response = Response::new(Body::from_stream(stream));
    if let Some(answer) = answer {
        response.extensions_mut().insert(answer);
    }
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    response
        .headers_mut()
        .insert("X-Accel-Buffering", HeaderValue::from_static("no"));
    response
}

#[allow(clippy::too_many_arguments)]
fn image_response_body_stream<S, E>(
    upstream_stream: S,
    output_format: String,
    log_store: AppStore,
    result_config: Config,
    stream_metrics: Arc<MetricsRegistry>,
    timeouts: ProxyResponseTimeouts,
    lifecycle: ProxyResponseLifecycle,
    log_meta: ImageStreamLogMeta,
    request_started: Instant,
    status_code: u16,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let (sender, mut receiver) = mpsc::channel(PROXY_RESPONSE_CHANNEL_CAPACITY);
    lifecycle.mark_response_headers_received();
    let cancellation = lifecycle.cancellation_token();
    let hard_deadline = lifecycle.hard_deadline(timeouts.max_lifetime);
    crate::shutdown::spawn(async move {
        let mut upstream_stream = Box::pin(upstream_stream);
        let mut lifecycle = Some(lifecycle);
        let mut parser = ImageStreamSseParser::default();
        let mut meaningful_progress_seen = false;
        let mut progress_deadline = tokio::time::Instant::now() + timeouts.first_event;
        let completion_guard = ImageStreamCompletionGuard::new(
            log_store.clone(),
            result_config.clone(),
            log_meta.clone(),
            request_started,
            status_code,
        );
        let mut keepalive = tokio::time::interval(Duration::from_secs(15));
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => { record_proxy_terminal(&mut lifecycle, "interrupted"); break; },
                _ = sender.closed() => { record_proxy_terminal(&mut lifecycle, "client_cancelled"); break; },
                _ = tokio::time::sleep_until(hard_deadline) => {
                    record_proxy_terminal(&mut lifecycle, "hard_lifetime");
                    let owns_share_release =
                        finish_proxy_response_lifecycle(&mut lifecycle);
                    if owns_share_release {
                        stream_metrics.record_proxy_request_hard_timeout();
                    }
                    let message = format!(
                        "image stream request hard lifetime exceeded after {} seconds",
                        timeouts.max_lifetime.as_secs()
                    );
                    record_image_stream_failure(
                        &log_store,
                        &result_config,
                        &log_meta,
                        request_started,
                        StatusCode::GATEWAY_TIMEOUT.as_u16(),
                        message.clone(),
                    )
                    .await;
                    completion_guard.mark_terminal();
                    let _ = sender.try_send(Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        message,
                    )));
                    break;
                }
                _ = tokio::time::sleep_until(progress_deadline) => {
                    record_proxy_terminal(&mut lifecycle, "timeout");
                    let owns_share_release =
                        finish_proxy_response_lifecycle(&mut lifecycle);
                    let message = if meaningful_progress_seen {
                        if owns_share_release {
                            stream_metrics.record_proxy_stream_idle_timeout();
                        }
                        format!(
                            "image stream business idle timeout after {} seconds",
                            timeouts.idle.as_secs()
                        )
                    } else {
                        if owns_share_release {
                            stream_metrics.record_proxy_stream_first_event_timeout();
                        }
                        format!(
                            "image stream first event timeout after {} seconds",
                            timeouts.first_event.as_secs()
                        )
                    };
                    record_image_stream_failure(
                        &log_store,
                        &result_config,
                        &log_meta,
                        request_started,
                        StatusCode::GATEWAY_TIMEOUT.as_u16(),
                        message.clone(),
                    )
                    .await;
                    completion_guard.mark_terminal();
                    warn!(
                        request_id = %log_meta.request_id,
                        meaningful_progress_seen,
                        "image stream closed after protocol progress timeout"
                    );
                    let _ = sender.try_send(Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        message,
                    )));
                    break;
                }
                chunk = upstream_stream.next() => {
                    match chunk {
                        Some(Ok(bytes)) => {
                            let observation = match parser.feed(&bytes, &output_format) {
                                Ok(observation) => observation,
                                Err(ImageStreamParseError::EventTooLarge) => {
                                    record_proxy_terminal(&mut lifecycle, "protocol_error");
                                    stream_metrics.record_proxy_stream_parser_overflow();
                                    let message = format!(
                                        "image stream protocol event exceeded the {} byte limit",
                                        MAX_PROXY_IMAGE_STREAM_EVENT_BYTES
                                    );
                                    drop(lifecycle.take());
                                    record_image_stream_failure(
                                        &log_store,
                                        &result_config,
                                        &log_meta,
                                        request_started,
                                        StatusCode::BAD_GATEWAY.as_u16(),
                                        message.clone(),
                                    )
                                    .await;
                                    completion_guard.mark_terminal();
                                    let _ = sender.try_send(Err(std::io::Error::new(
                                        std::io::ErrorKind::InvalidData,
                                        message,
                                    )));
                                    break;
                                }
                            };
                            if observation.meaningful_progress {
                                meaningful_progress_seen = true;
                                progress_deadline = tokio::time::Instant::now() + timeouts.idle;
                                if let Some(lifecycle) = lifecycle.as_ref() {
                                    lifecycle.record_progress();
                                }
                            }
                            if let Some(terminal) = observation.terminal {
                                record_proxy_terminal(&mut lifecycle, terminal.event.answer);
                                stream_metrics.record_proxy_stream_semantic_terminal();
                                drop(lifecycle.take());
                                let chunk_end = terminal.chunk_end.min(bytes.len());
                                let event = terminal.event;
                                let mut result_storage_key = None;
                                let mut result_access_token = None;
                                if event.status == "succeeded"
                                    && let (Some(image_bytes), Some(ext)) =
                                        (event.image_bytes.as_deref(), event.result_ext)
                                {
                                    match write_image_result(
                                        &result_config,
                                        &log_meta.share_id,
                                        &log_meta.request_id,
                                        ext,
                                        image_bytes,
                                    )
                                    .await
                                    {
                                        Ok(saved) => {
                                            result_storage_key = Some(saved.storage_key);
                                            result_access_token = Some(saved.access_token);
                                        }
                                        Err(error) => warn!(
                                            request_id = %log_meta.request_id,
                                            error = %error,
                                            "write image result file failed"
                                        ),
                                    }
                                }
                                if let Err(error) = record_image_stream_log(
                                    &log_store,
                                    &result_config,
                                    &log_meta,
                                    ImageStreamLogOutcome {
                                        status: event.status,
                                        status_code: Some(status_code),
                                        latency_ms: request_started.elapsed().as_millis() as u64,
                                        completed_at: Some(chrono::Utc::now().timestamp()),
                                        error_message: event.error_message,
                                        result_mime_type: event.result_mime_type,
                                        result_size_bytes: event.result_size_bytes,
                                        result_storage_key,
                                        result_access_token,
                                    },
                                )
                                .await
                                {
                                    warn!(request_id = %log_meta.request_id, error = %error, "record image stream terminal log failed");
                                }
                                completion_guard.mark_terminal();
                                if chunk_end > 0
                                    && let Err(error) = send_proxy_response_chunk(
                                        &sender,
                                        Ok(bytes.slice(..chunk_end)),
                                        &cancellation,
                                        timeouts.downstream_stall,
                                        hard_deadline,
                                    )
                                    .await
                                {
                                    let owns_share_release =
                                        finish_proxy_response_lifecycle(&mut lifecycle);
                                    record_proxy_chunk_send_failure(
                                        error,
                                        &stream_metrics,
                                        timeouts.downstream_stall,
                                        timeouts.max_lifetime,
                                        owns_share_release,
                                    );
                                }
                                break;
                            }
                            if let Err(error) = send_proxy_response_chunk(
                                &sender,
                                Ok(bytes),
                                &cancellation,
                                timeouts.downstream_stall,
                                hard_deadline,
                            )
                            .await
                            {
                                let owns_share_release =
                                    finish_proxy_response_lifecycle(&mut lifecycle);
                                record_proxy_chunk_send_failure(
                                    error,
                                    &stream_metrics,
                                    timeouts.downstream_stall,
                                    timeouts.max_lifetime,
                                    owns_share_release,
                                );
                                if matches!(
                                    error,
                                    ProxyChunkSendError::DownstreamStalled
                                        | ProxyChunkSendError::HardLifetime
                                ) {
                                    let message = match error {
                                        ProxyChunkSendError::DownstreamStalled => {
                                            "image response downstream stalled".to_string()
                                        }
                                        _ => "image request hard lifetime exceeded".to_string(),
                                    };
                                    record_image_stream_failure(
                                        &log_store,
                                        &result_config,
                                        &log_meta,
                                        request_started,
                                        StatusCode::GATEWAY_TIMEOUT.as_u16(),
                                        message,
                                    )
                                    .await;
                                    completion_guard.mark_terminal();
                                }
                                break;
                            }
                        }
                        Some(Err(error)) => {
                            record_proxy_terminal(&mut lifecycle, "transport_error");
                            stream_metrics.record_proxy_stream_upstream_error();
                            drop(lifecycle.take());
                            let message = format!("read upstream stream failed: {error}");
                            record_image_stream_failure(
                                &log_store,
                                &result_config,
                                &log_meta,
                                request_started,
                                status_code,
                                message.clone(),
                            )
                            .await;
                            completion_guard.mark_terminal();
                            let _ = send_proxy_response_chunk(
                                &sender,
                                Err(std::io::Error::other(message)),
                                &cancellation,
                                timeouts.downstream_stall,
                                hard_deadline,
                            )
                            .await;
                            break;
                        }
                        None => {
                            record_proxy_terminal(&mut lifecycle, "incomplete");
                            drop(lifecycle.take());
                            record_image_stream_failure(
                                &log_store,
                                &result_config,
                                &log_meta,
                                request_started,
                                status_code,
                                "stream ended before image_generation.completed".into(),
                            )
                            .await;
                            completion_guard.mark_terminal();
                            break;
                        }
                    }
                }
                _ = keepalive.tick() => {
                    if let Err(error) = send_proxy_response_chunk(
                        &sender,
                        Ok(Bytes::from_static(b": keepalive\n\n")),
                        &cancellation,
                        timeouts.downstream_stall,
                        hard_deadline,
                    )
                    .await
                    {
                        let owns_share_release =
                            finish_proxy_response_lifecycle(&mut lifecycle);
                        record_proxy_chunk_send_failure(
                            error,
                            &stream_metrics,
                            timeouts.downstream_stall,
                            timeouts.max_lifetime,
                            owns_share_release,
                        );
                        break;
                    }
                }
            }
        }
    });

    async_stream::stream! {
        while let Some(chunk) = receiver.recv().await {
            yield chunk;
        }
    }
}

async fn record_image_stream_failure(
    store: &AppStore,
    config: &Config,
    meta: &ImageStreamLogMeta,
    started: Instant,
    status_code: u16,
    message: String,
) {
    if let Err(error) = record_image_stream_log(
        store,
        config,
        meta,
        ImageStreamLogOutcome {
            status: "failed",
            status_code: Some(status_code),
            latency_ms: started.elapsed().as_millis() as u64,
            completed_at: Some(chrono::Utc::now().timestamp()),
            error_message: Some(message),
            result_mime_type: None,
            result_size_bytes: None,
            result_storage_key: None,
            result_access_token: None,
        },
    )
    .await
    {
        warn!(request_id = %meta.request_id, error = %error, "record image stream failure log failed");
    }
}

#[derive(Debug, Clone)]
struct ImageStreamLogMeta {
    request_id: String,
    share_id: String,
    installation_id: String,
    share_name: String,
    provider_id: String,
    provider_name: String,
    app_type: String,
    model: String,
    created_at: i64,
    prompt_preview: Option<String>,
    created_by_email: Option<String>,
    client_ip: Option<String>,
    user_country: Option<String>,
}

struct ImageStreamLogOutcome {
    status: &'static str,
    status_code: Option<u16>,
    latency_ms: u64,
    completed_at: Option<i64>,
    error_message: Option<String>,
    result_mime_type: Option<String>,
    result_size_bytes: Option<u64>,
    result_storage_key: Option<String>,
    result_access_token: Option<String>,
}

struct ImageStreamCompletionGuard {
    store: AppStore,
    config: Config,
    meta: ImageStreamLogMeta,
    started: Instant,
    status_code: u16,
    terminal_logged: Arc<AtomicBool>,
}

impl ImageStreamCompletionGuard {
    fn new(
        store: AppStore,
        config: Config,
        meta: ImageStreamLogMeta,
        started: Instant,
        status_code: u16,
    ) -> Self {
        Self {
            store,
            config,
            meta,
            started,
            status_code,
            terminal_logged: Arc::new(AtomicBool::new(false)),
        }
    }

    fn mark_terminal(&self) {
        self.terminal_logged.store(true, Ordering::Relaxed);
    }
}

impl Drop for ImageStreamCompletionGuard {
    fn drop(&mut self) {
        if self.terminal_logged.load(Ordering::Relaxed) {
            return;
        }
        let store = self.store.clone();
        let config = self.config.clone();
        let meta = self.meta.clone();
        let status_code = self.status_code;
        let latency_ms = self.started.elapsed().as_millis() as u64;
        tokio::spawn(async move {
            if let Err(err) = record_image_stream_log(
                &store,
                &config,
                &meta,
                ImageStreamLogOutcome {
                    status: "failed",
                    status_code: Some(status_code),
                    latency_ms,
                    completed_at: Some(chrono::Utc::now().timestamp()),
                    error_message: Some(
                        "stream cancelled before image_generation.completed".into(),
                    ),
                    result_mime_type: None,
                    result_size_bytes: None,
                    result_storage_key: None,
                    result_access_token: None,
                },
            )
            .await
            {
                warn!(request_id = %meta.request_id, error = %err, "record image stream cancellation log failed");
            }
        });
    }
}

async fn record_image_stream_log(
    store: &AppStore,
    config: &Config,
    meta: &ImageStreamLogMeta,
    outcome: ImageStreamLogOutcome,
) -> Result<(), crate::error::AppError> {
    store
        .record_image_generation_request_log(NewImageGenerationRequestLog {
            request_id: meta.request_id.clone(),
            share_id: meta.share_id.clone(),
            installation_id: meta.installation_id.clone(),
            share_name: meta.share_name.clone(),
            provider_id: meta.provider_id.clone(),
            provider_name: meta.provider_name.clone(),
            app_type: meta.app_type.clone(),
            model: meta.model.clone(),
            status: outcome.status.into(),
            status_code: outcome.status_code,
            latency_ms: outcome.latency_ms,
            created_at: meta.created_at,
            completed_at: outcome.completed_at,
            prompt_preview: meta.prompt_preview.clone(),
            error_message: outcome.error_message,
            result_mime_type: outcome.result_mime_type,
            result_size_bytes: outcome.result_size_bytes,
            result_storage_key: outcome.result_storage_key,
            result_access_token: outcome.result_access_token,
            created_by_email: meta.created_by_email.clone(),
            client_ip: meta.client_ip.clone(),
            user_country: meta.user_country.clone(),
        })
        .await?;
    let stale_storage_keys = store
        .prune_image_generation_request_logs_for_share(
            &meta.share_id,
            IMAGE_GENERATION_REQUEST_LOG_RETAIN_PER_SHARE,
        )
        .await?;
    delete_image_result_files(config, stale_storage_keys).await;
    Ok(())
}

struct SavedImageResult {
    storage_key: String,
    access_token: String,
}

async fn write_image_result(
    config: &Config,
    share_id: &str,
    request_id: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<SavedImageResult, std::io::Error> {
    let share_segment = storage_key_segment(share_id);
    let file_name = format!("{}.{}", storage_key_segment(request_id), ext);
    let storage_key = format!("{share_segment}/{file_name}");
    let Some(path) = image_result_path(config, &storage_key) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid image result storage key",
        ));
    };
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&path, bytes).await?;
    Ok(SavedImageResult {
        storage_key,
        access_token: image_result_access_token(),
    })
}

async fn delete_image_result_files(config: &Config, storage_keys: Vec<String>) {
    for storage_key in storage_keys {
        let Some(path) = image_result_path(config, &storage_key) else {
            continue;
        };
        if let Err(err) = tokio::fs::remove_file(&path).await {
            if err.kind() != std::io::ErrorKind::NotFound {
                warn!(
                    storage_key = %storage_key,
                    path = %path.display(),
                    error = %err,
                    "delete pruned image result file failed"
                );
            }
        }
    }
}

fn storage_key_segment(value: &str) -> String {
    let output = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    if output.is_empty() {
        Uuid::new_v4().simple().to_string()
    } else {
        output
    }
}

fn image_result_access_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

#[derive(Debug)]
struct ImageStreamTerminalEvent {
    answer: &'static str,
    status: &'static str,
    error_message: Option<String>,
    result_mime_type: Option<String>,
    result_size_bytes: Option<u64>,
    result_ext: Option<&'static str>,
    image_bytes: Option<Vec<u8>>,
}

#[derive(Debug)]
struct ImageStreamTerminal {
    event: ImageStreamTerminalEvent,
    chunk_end: usize,
}

#[derive(Debug, Default)]
struct ImageStreamObservation {
    meaningful_progress: bool,
    terminal: Option<ImageStreamTerminal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageStreamParseError {
    EventTooLarge,
}

#[derive(Default)]
struct ImageStreamSseParser {
    buffer: Vec<u8>,
    scan_from: usize,
}

impl ImageStreamSseParser {
    fn feed(
        &mut self,
        bytes: &[u8],
        output_format: &str,
    ) -> Result<ImageStreamObservation, ImageStreamParseError> {
        let previous_buffer_len = self.buffer.len();
        self.buffer.extend_from_slice(bytes);
        let mut consumed = 0usize;
        let mut observation = ImageStreamObservation::default();
        while let Some((index, separator_len)) = find_sse_separator(&self.buffer, self.scan_from) {
            if index > MAX_PROXY_IMAGE_STREAM_EVENT_BYTES {
                return Err(ImageStreamParseError::EventTooLarge);
            }
            let boundary_end = index + separator_len;
            let block = self.buffer[..index].to_vec();
            self.buffer.drain(..boundary_end);
            self.scan_from = 0;
            observation.meaningful_progress |= image_stream_sse_block_is_progress(&block);
            if let Some(event) = parse_image_stream_sse_block(&block, output_format) {
                let chunk_end = consumed
                    .saturating_add(boundary_end)
                    .saturating_sub(previous_buffer_len)
                    .min(bytes.len());
                self.buffer.clear();
                self.scan_from = 0;
                observation.terminal = Some(ImageStreamTerminal { event, chunk_end });
                return Ok(observation);
            }
            consumed = consumed.saturating_add(boundary_end);
        }
        if self.buffer.len() > MAX_PROXY_IMAGE_STREAM_EVENT_BYTES {
            return Err(ImageStreamParseError::EventTooLarge);
        }
        self.scan_from = self.buffer.len().saturating_sub(3);
        Ok(observation)
    }
}

fn image_stream_sse_block_is_progress(block: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(block) else {
        return block.iter().any(|byte| !byte.is_ascii_whitespace());
    };
    let mut event_name = None;
    let mut data = Vec::new();
    let mut has_other_field = false;
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(value) = line.strip_prefix("event:") {
            event_name = Some(value.trim());
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push(value.trim_start());
        } else {
            has_other_field = true;
        }
    }
    if event_name.is_some_and(|value| {
        value.eq_ignore_ascii_case("ping") || value.eq_ignore_ascii_case("keepalive")
    }) {
        return false;
    }
    let payload = data.join("\n");
    let payload = payload.trim();
    if payload.eq_ignore_ascii_case("ping") || payload.eq_ignore_ascii_case("keepalive") {
        return false;
    }
    let payload_is_keepalive = serde_json::from_str::<Value>(payload)
        .ok()
        .and_then(|value| {
            value
                .get("type")
                .or_else(|| value.get("event"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("ping") || value.eq_ignore_ascii_case("keepalive")
        });
    !payload_is_keepalive && (!payload.is_empty() || event_name.is_some() || has_other_field)
}

fn find_sse_separator(buffer: &[u8], scan_from: usize) -> Option<(usize, usize)> {
    for index in scan_from.min(buffer.len())..buffer.len() {
        if buffer.get(index..index + 2) == Some(b"\n\n") {
            return Some((index, 2));
        }
        if buffer.get(index..index + 4) == Some(b"\r\n\r\n") {
            return Some((index, 4));
        }
    }
    None
}

fn parse_image_stream_sse_block(
    block: &[u8],
    output_format: &str,
) -> Option<ImageStreamTerminalEvent> {
    let text = std::str::from_utf8(block).ok()?;
    let mut event_name = "";
    let mut data_lines = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.starts_with(':') {
            continue;
        }
        if let Some(value) = line.strip_prefix("event:") {
            event_name = value.trim();
        } else if let Some(value) = line.strip_prefix("data:") {
            data_lines.push(value.trim_start());
        }
    }
    let data = data_lines.join("\n");
    let trimmed_data = data.trim();
    if trimmed_data.is_empty() || trimmed_data == "[DONE]" {
        return None;
    }
    let value = serde_json::from_str::<Value>(trimmed_data).ok();
    let payload_type = value
        .as_ref()
        .and_then(|value| value.get("type"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let is_failed = matches!(
        event_name,
        "image_generation.failed"
            | "image_generation.cancelled"
            | "image_generation.canceled"
            | "image_edit.failed"
            | "image_edit.cancelled"
            | "image_edit.canceled"
            | "error"
    ) || matches!(
        payload_type.as_deref(),
        Some(
            "image_generation.failed"
                | "image_generation.cancelled"
                | "image_generation.canceled"
                | "image_edit.failed"
                | "image_edit.cancelled"
                | "image_edit.canceled"
                | "error"
        )
    );
    let failure = || {
        let v = value.as_ref().unwrap_or(&Value::Null);
        let policy = crate::request_moderation::feedback::Signal::event(v, Some(event_name));
        match crate::proxy_stream::terminal_status(Some(event_name), v, policy.is_some()) {
            "completed" => "upstream_error",
            other => other,
        }
    };
    if is_failed {
        return Some(ImageStreamTerminalEvent {
            answer: failure(),
            status: "failed",
            error_message: Some(
                value
                    .as_ref()
                    .and_then(extract_image_stream_error)
                    .unwrap_or_else(|| compact_prompt_preview(trimmed_data, 1000)),
            ),
            result_mime_type: None,
            result_size_bytes: None,
            result_ext: None,
            image_bytes: None,
        });
    }
    let value = value.as_ref()?;
    if let Some(error) = extract_image_stream_error(value) {
        return Some(ImageStreamTerminalEvent {
            answer: failure(),
            status: "failed",
            error_message: Some(error),
            result_mime_type: None,
            result_size_bytes: None,
            result_ext: None,
            image_bytes: None,
        });
    }
    let is_completed = matches!(
        event_name,
        "image_generation.completed" | "image_edit.completed"
    ) || matches!(
        payload_type.as_deref(),
        Some("image_generation.completed" | "image_edit.completed")
    );
    if !is_completed {
        return None;
    }
    let b64 = value
        .get("data")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("b64_json"))
        .and_then(Value::as_str)
        .or_else(|| value.get("b64_json").and_then(Value::as_str));
    if let Some(b64) = b64 {
        return match base64::engine::general_purpose::STANDARD.decode(b64) {
            Ok(image_bytes) => {
                let (mime, ext) = image_mime_and_ext(&image_bytes, output_format);
                let result_size = image_bytes.len() as u64;
                Some(ImageStreamTerminalEvent {
                    answer: "completed",
                    status: "succeeded",
                    error_message: None,
                    result_mime_type: Some(mime.into()),
                    result_size_bytes: Some(result_size),
                    result_ext: Some(ext),
                    image_bytes: Some(image_bytes),
                })
            }
            Err(err) => Some(ImageStreamTerminalEvent {
                answer: "protocol_error",
                status: "failed",
                error_message: Some(format!("decode upstream image failed: {err}")),
                result_mime_type: None,
                result_size_bytes: None,
                result_ext: None,
                image_bytes: None,
            }),
        };
    }
    Some(ImageStreamTerminalEvent {
        answer: "protocol_error",
        status: "failed",
        error_message: Some(format!("{event_name} did not contain b64_json image data")),
        result_mime_type: None,
        result_size_bytes: None,
        result_ext: None,
        image_bytes: None,
    })
}

fn extract_image_stream_error(value: &Value) -> Option<String> {
    value
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .or_else(|| value.get("message").and_then(Value::as_str))
        .map(|message| compact_prompt_preview(message, 1000))
}

fn codex_image_generation_provider(share: &ShareForTest) -> Option<(String, String)> {
    let bound_provider_id = share
        .bindings
        .get("codex")
        .map(String::as_str)
        .filter(|value| !value.is_empty())?;
    share
        .app_providers
        .codex
        .iter()
        .find(|provider| {
            provider.id == bound_provider_id
                && provider.enabled
                && provider.codex_image_generation_enabled
        })
        .map(|provider| (provider.id.clone(), provider.name.clone()))
}

fn compact_prompt_preview(value: &str, max_chars: usize) -> String {
    let mut output = value.chars().take(max_chars).collect::<String>();
    if value.chars().count() > max_chars {
        output.push_str("...");
    }
    output
}

fn normalize_image_output_format(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "jpg".into(),
        "webp" => "webp".into(),
        _ => "png".into(),
    }
}

fn image_mime_and_ext(bytes: &[u8], requested_format: &str) -> (&'static str, &'static str) {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return ("image/jpeg", "jpg");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return ("image/webp", "webp");
    }
    match requested_format {
        "jpg" | "jpeg" => ("image/jpeg", "jpg"),
        "webp" => ("image/webp", "webp"),
        _ => ("image/png", "png"),
    }
}

fn json_response(status: StatusCode, value: Value) -> Response {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

fn json_error_response(status: StatusCode, message: &str) -> Response {
    let mut response = json_response(status, serde_json::json!({ "message": message }));
    response
        .headers_mut()
        .insert("x-share-router-error", HeaderValue::from_static("true"));
    if let Ok(value) = HeaderValue::from_str(message) {
        response
            .headers_mut()
            .insert("x-share-router-error-reason", value);
    }
    response
}

fn spawn_share_error_snapshot(store: AppStore, snapshot: NewShareRequestErrorSnapshot) {
    tokio::spawn(async move {
        if let Err(error) = store.insert_share_request_error_snapshot(snapshot).await {
            warn!(error = %error, "persist share request error snapshot failed");
        }
    });
}

#[derive(Clone)]
struct ShareErrorCapture {
    history_scope: Option<i64>,
    store: AppStore,
    share_id: Option<String>,
    skip: bool,
    method: String,
    path: String,
    request_id: Option<String>,
    caller_email: Option<String>,
    request_source: String,
}

impl ShareErrorCapture {
    fn request(
        state: &ServerState,
        parts: &axum::http::request::Parts,
        request_source: &str,
    ) -> Self {
        Self {
            history_scope: None,
            store: state.store.clone(),
            share_id: None,
            skip: true,
            method: parts.method.to_string(),
            path: parts.uri.path().to_owned(),
            request_id: None,
            caller_email: None,
            request_source: request_source.into(),
        }
    }

    fn simple(&self, status: StatusCode, reason: &str) -> Response {
        self.record_body(status, reason.as_bytes(), Some("text/plain"));
        simple_response(status, reason)
    }

    fn json_message(&self, status: StatusCode, message: &str) -> Response {
        let body = serde_json::to_vec(&serde_json::json!({ "message": message }))
            .unwrap_or_else(|_| b"{}".to_vec());
        self.record_body(status, &body, Some("application/json"));
        json_error_response(status, message)
    }

    fn record_body(&self, status: StatusCode, body: &[u8], content_type: Option<&str>) {
        let (Some(share_id), Some(history_scope)) = (&self.share_id, self.history_scope) else {
            return;
        };
        if self.skip || status.is_success() {
            return;
        }
        let (body_text, body_truncated) = truncate_error_snapshot_body(body);
        spawn_share_error_snapshot(
            self.store.clone(),
            NewShareRequestErrorSnapshot {
                share_id: share_id.clone(),
                history_scope,
                request_id: self.request_id.clone(),
                status_code: status.as_u16(),
                method: Some(self.method.clone()),
                path: Some(self.path.clone()),
                content_type: content_type.map(str::to_string),
                caller_email: self.caller_email.clone(),
                body_text,
                body_truncated,
                body_capture_reason: if body.is_empty() {
                    "empty_body"
                } else {
                    "router_local"
                }
                .into(),
                request_source: self.request_source.clone(),
            },
        );
    }
}

fn persist_stream_error_snapshot(
    ctx: ShareErrorSnapshotContext,
    captured: &[u8],
    capture_failed: bool,
) {
    if !ctx.should_capture() {
        return;
    }
    let (body_text, body_truncated, body_capture_reason) =
        if ctx.status_code == 400 && refusals::rejected_history(captured) {
            // Keep the code for the seller, never the upstream text. The table's
            // CHECK only knows a fixed set of reasons, so this is not a new one.
            (
                r#"{"error":{"code":"invalid_encrypted_content"}}"#.to_string(),
                false,
                "buffered",
            )
        } else if ctx.is_event_stream {
            (String::new(), false, "sse_not_buffered")
        } else if capture_failed {
            let (text, truncated) = truncate_error_snapshot_body(captured);
            (text, truncated, "read_failed")
        } else if captured.is_empty() {
            (String::new(), false, "empty_body")
        } else {
            let (text, truncated) = truncate_error_snapshot_body(captured);
            (text, truncated, "buffered")
        };
    spawn_share_error_snapshot(
        ctx.store,
        NewShareRequestErrorSnapshot {
            share_id: ctx.share_id,
            history_scope: ctx.history_scope,
            request_id: ctx.request_id,
            status_code: ctx.status_code,
            method: Some(ctx.method),
            path: Some(ctx.path),
            content_type: ctx.content_type,
            caller_email: ctx.caller_email,
            body_text,
            body_truncated,
            body_capture_reason: body_capture_reason.into(),
            request_source: ctx.request_source,
        },
    );
}

fn share_error_snapshot_context(
    state: &ServerState,
    share_id: Option<&str>,
    history_scope: Option<i64>,
    method: &str,
    path: &str,
    request_id: Option<&str>,
    caller_email: Option<&str>,
    status: StatusCode,
    headers: &HeaderMap,
    is_event_stream: bool,
    request_source: &str,
) -> Option<ShareErrorSnapshotContext> {
    if (200..300).contains(&status.as_u16()) {
        return None;
    }
    let share_id = share_id.filter(|value| !value.is_empty())?;
    Some(ShareErrorSnapshotContext {
        history_scope: history_scope?,
        store: state.store.clone(),
        share_id: share_id.to_string(),
        request_id: request_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        method: method.to_string(),
        path: path.to_string(),
        content_type: headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        caller_email: caller_email
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        status_code: status.as_u16(),
        is_event_stream,
        request_source: request_source.to_string(),
    })
}

fn infer_share_request_app(path: &str) -> Option<String> {
    let path = path
        .split('?')
        .next()
        .unwrap_or(path)
        .trim_start_matches('/')
        .trim_end_matches('/')
        .to_ascii_lowercase();
    if path.starts_with("gemini/")
        || path.starts_with("v1beta/")
        || (path.starts_with("v1/models/") && path.contains(':'))
    {
        return Some("gemini".to_string());
    }
    if path.starts_with("anthropic/")
        || path.starts_with("claude/")
        || path.starts_with("v1/messages")
    {
        return Some("claude".to_string());
    }
    if path.starts_with("codex/")
        || path.starts_with("openai/")
        || path.starts_with("backend-api/codex/")
        || path.starts_with("v1/chat/")
        || path.starts_with("v1/v1/chat/")
        || path.starts_with("v1/completions")
        || path.starts_with("v1/v1/completions")
        || path.starts_with("v1/responses")
        || path.starts_with("v1/v1/responses")
        || path.starts_with("v1/images/generations")
        || path.starts_with("v1/images/files/")
        || path.starts_with("images/generations")
        || matches!(path.as_str(), "v1/images/edits" | "images/edits")
        || path == "responses"
        || path.starts_with("responses/")
        || path.starts_with("chat/")
    {
        return Some("codex".to_string());
    }
    None
}

fn share_request_app(parts: &axum::http::request::Parts) -> Option<String> {
    if let Some(list) = parts.extensions.get::<ModelList>() {
        return Some(list.app.to_owned());
    }
    infer_share_request_app_with_headers(parts.uri.path_and_query()?.as_str(), &parts.headers)
}

fn infer_share_request_app_with_headers(path: &str, headers: &HeaderMap) -> Option<String> {
    unified_model_list_app(path, headers)
        .map(str::to_string)
        .or_else(|| infer_share_request_app(path))
}

fn is_llm_inference_request(method: &axum::http::Method, path: &str) -> bool {
    method == axum::http::Method::POST && infer_share_request_app(path).is_some()
}

pub(crate) fn is_inference(method: &axum::http::Method, path: &str) -> bool {
    method == axum::http::Method::POST
        && !is_token_count_path(path)
        && !model_list::is_path(path)
        && (is_llm_inference_request(method, path) || infer_model_api_app(path).is_some())
}

fn is_token_count_path(path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    path.ends_with(":countTokens")
        || path
            .split('/')
            .any(|part| matches!(part, "count_tokens" | "input_tokens"))
}

// The offline paths have no text-only guard. Dashboard model tests also
// arrive here as ordinary POSTs, sometimes with a real user's credentials.
fn service_request(parts: &axum::http::request::Parts) -> bool {
    let path = parts.uri.path();
    is_text_metric_request(&parts.method, path)
        && !is_token_count_path(path)
        && parts.extensions.get::<DashboardProbe>().is_none()
        && parts.extensions.get::<ModelList>().is_none()
        && parts.extensions.get::<responses_ws::Probe>().is_none()
        && !crate::api::extract_router_api_token(&parts.headers)
            .is_some_and(|t| t.starts_with(diagnostic::PREFIX))
}

fn is_text_metric_request(method: &axum::http::Method, path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    is_llm_inference_request(method, path)
        && !path
            .split('/')
            .any(|part| matches!(part, "images" | "videos" | "audio" | "count_tokens"))
        && !path.ends_with(":countTokens")
}

/// No request reached the upstream. Only daily admission returns 429
/// with Retry-After. Other full slots return 409 even after queueing.
/// The unified gateway tries the next Share before returning this refusal.
#[allow(clippy::too_many_arguments)]
fn llm_concurrency_response(
    app: &str,
    code: &'static str,
    scope: &'static str,
    exceeded: ConcurrencyLimitExceeded,
    queued: bool,
    request_id: &str,
    message: String,
    capture: Option<&ShareErrorCapture>,
) -> Response {
    let ConcurrencyLimitExceeded { current, limit } = exceeded;
    let status = if queued {
        StatusCode::TOO_MANY_REQUESTS
    } else {
        StatusCode::CONFLICT
    };
    let surface = InferenceSurface::from_app(app);
    let body = match surface {
        InferenceSurface::OpenAi => serde_json::json!({
            "error": {
                "message": message,
                "type": "concurrency_limit_error",
                "code": code,
                "param": Value::Null,
                "details": {
                    "retryable": true,
                    "scope": scope,
                    "current": current,
                    "limit": limit,
                },
            },
            "request_id": request_id,
        }),
        InferenceSurface::Anthropic => serde_json::json!({
            "type": "error",
            "error": {
                "type": "concurrency_limit_error",
                "message": message,
                "code": code,
                "details": {
                    "retryable": true,
                    "scope": scope,
                    "current": current,
                    "limit": limit,
                },
            },
            "request_id": request_id,
        }),
        InferenceSurface::Gemini => serde_json::json!({
            "error": {
                "code": status.as_u16(),
                "message": message,
                "status": if queued { "RESOURCE_EXHAUSTED" } else { "ABORTED" },
                "details": [{
                    "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                    "reason": code.to_ascii_uppercase(),
                    "domain": "tokenswitch",
                    "metadata": {
                        "code": code,
                        "retryable": "true",
                        "scope": scope,
                        "current": current.to_string(),
                        "limit": limit.to_string(),
                        "requestId": request_id,
                    },
                }],
            }
        }),
    };
    if let Some(capture) = capture {
        let encoded = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
        capture.record_body(status, &encoded, Some("application/json"));
    }
    let mut response = json_response(status, body);
    response
        .headers_mut()
        .insert("x-share-router-error", HeaderValue::from_static("true"));
    response.headers_mut().insert(
        "x-share-router-error-reason",
        HeaderValue::from_static(code),
    );
    response
        .headers_mut()
        .insert("x-tokenswitch-error-code", HeaderValue::from_static(code));
    response
        .headers_mut()
        .insert("x-tokenswitch-error-scope", HeaderValue::from_static(scope));
    if let Ok(value) = HeaderValue::from_str(request_id) {
        response
            .headers_mut()
            .insert("x-tokenswitch-request-id", value.clone());
        response.headers_mut().insert("x-request-id", value);
    }
    if queued {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    }
    if surface == InferenceSurface::Anthropic {
        response
            .headers_mut()
            .insert("x-should-retry", HeaderValue::from_static("true"));
    }
    response
}

fn record_llm_admission_rejection(
    state: &ServerState,
    route: &RouteEntry,
    request_id: &str,
    app_type: &str,
    route_type: &str,
    gateway_id: Option<&str>,
    status: StatusCode,
) {
    state.metrics.record_llm_request(LlmRequestMetric {
        evidence: Default::default(),
        timestamp: chrono::Utc::now().timestamp(),
        request_id: Some(request_id.to_string()),
        route_type: route_type.to_string(),
        gateway_id: gateway_id.map(str::to_string),
        share_id: route.share_id.clone(),
        subdomain: Some(route.subdomain.clone()),
        app_type: Some(app_type.to_string()),
        provider: None,
        requested_model: None,
        actual_model: None,
        status: "error".into(),
        error_kind: Some("concurrency_limited".into()),
        http_status: Some(status.as_u16()),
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
    });
}

fn simple_response(status: StatusCode, reason: &str) -> Response {
    let mut response = Response::new(Body::from(reason.to_string()));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert("x-share-router-error", HeaderValue::from_static("true"));
    if let Ok(value) = HeaderValue::from_str(reason) {
        response
            .headers_mut()
            .insert("x-share-router-error-reason", value.clone());
    }
    response
}

fn client_banned_response(remaining: Duration, capture: &ShareErrorCapture) -> Response {
    capture.record_body(StatusCode::FORBIDDEN, b"client-banned", Some("text/plain"));
    let mut response = simple_response(StatusCode::FORBIDDEN, "client-banned");
    response.headers_mut().insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static("tokenswitch_share_client_banned"),
    );
    response.headers_mut().insert(
        "x-tokenswitch-error-scope",
        HeaderValue::from_static("share"),
    );
    if let Ok(value) = HeaderValue::from_str(&remaining.as_secs().max(1).to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

fn ingress_rejection_response(
    state: &ServerState,
    upstream_status: StatusCode,
    upstream_headers: &HeaderMap,
    route: &RouteEntry,
    path: &str,
    capture: Option<&ShareErrorCapture>,
) -> Option<Response> {
    if upstream_status != StatusCode::UNAUTHORIZED {
        return None;
    }
    let reason = upstream_headers
        .get(crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER)?
        .to_str()
        .ok()?
        .trim();
    if reason.is_empty() {
        return None;
    }
    let reason = reason.chars().take(64).collect::<String>();
    let age_ms = internal_i64_header(
        upstream_headers,
        crate::ingress_context::INTERNAL_INGRESS_AGE_MS_HEADER,
    );
    let server_time_ms = internal_i64_header(
        upstream_headers,
        crate::ingress_context::INTERNAL_INGRESS_SERVER_TIME_MS_HEADER,
    );
    let is_freshness = matches!(reason.as_str(), "expired" | "future_timestamp");
    if let Some(id) = route.installation_id() {
        state
            .store
            .client_clock
            .record_rejection(id, &reason, server_time_ms);
    }
    if state
        .clock_health
        .record_ingress_rejection(route.installation_id().unwrap_or("-"), &reason)
    {
        warn!(
            ingress_error = %reason,
            ingress_age_ms = ?age_ms,
            ingress_server_time_ms = ?server_time_ms,
            installation_id = route.installation_id().unwrap_or("-"),
            share_id = route.share_id().unwrap_or("-"),
            subdomain = %route.subdomain,
            path,
            "client rejected Router ingress context"
        );
    }

    let (status, public_reason) = if is_freshness {
        (StatusCode::SERVICE_UNAVAILABLE, "ingress-clock-skew")
    } else {
        (StatusCode::BAD_GATEWAY, "ingress-contract-rejected")
    };
    if let Some(capture) = capture {
        capture.record_body(status, public_reason.as_bytes(), Some("text/plain"));
    }
    let mut response = simple_response(status, public_reason);
    if is_freshness {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    }
    Some(response)
}

fn internal_i64_header(headers: &HeaderMap, name: &'static str) -> Option<i64> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
}

fn is_internal_upstream_response_header(name: &str) -> bool {
    name.starts_with("x-tokenswitch-internal-") || name == OPENAI_PERSISTENT_HEADER
}

fn copy_upstream_response_headers(source: &HeaderMap, target: &mut HeaderMap) {
    let connection_listed_headers = connection_listed_header_names(source);
    for (name, value) in source {
        if name == web_capacity::HEADER
            || name == "x-tokenswitch-billing"
            || name == header::SET_COOKIE
            || is_hop_by_hop_header(name.as_str())
            || is_internal_upstream_response_header(name.as_str())
            || connection_listed_headers.contains(name.as_str())
        {
            continue;
        }
        target.append(name.clone(), value.clone());
    }
}

fn buffered_upstream_response(status: StatusCode, headers: &HeaderMap, body: Bytes) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    copy_upstream_response_headers(headers, response.headers_mut());
    response
}

fn reconnecting_response(capture: Option<&ShareErrorCapture>) -> Response {
    if let Some(capture) = capture {
        capture.record_body(
            StatusCode::SERVICE_UNAVAILABLE,
            b"tunnel-reconnecting",
            Some("text/plain"),
        );
    }
    let mut response = simple_response(StatusCode::SERVICE_UNAVAILABLE, "tunnel-reconnecting");
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

fn outbound_request_path_and_query(builder: &reqwest::RequestBuilder) -> Result<String, String> {
    let request = builder
        .try_clone()
        .ok_or_else(|| "outbound request cannot be cloned before signing".to_string())?
        .build()
        .map_err(|error| format!("build outbound request before signing: {error}"))?;
    let url = request.url();
    let mut path_and_query = url.path().to_string();
    if let Some(query) = url.query() {
        path_and_query.push('?');
        path_and_query.push_str(query);
    }
    crate::ingress_context::normalize_path_and_query(&path_and_query)
        .ok_or_else(|| "outbound request path and query are invalid".to_string())
}

fn signed_request(
    builder: reqwest::RequestBuilder,
    ingress: crate::ingress_context::IngressContext,
    secret: &str,
) -> Result<reqwest::RequestBuilder, &'static str> {
    let signed = crate::ingress_context::sign(ingress, secret)?;
    Ok(builder
        .header(
            crate::ingress_context::INGRESS_CONTEXT_HEADER,
            signed.encoded_context,
        )
        .header(
            crate::ingress_context::INGRESS_SIGNATURE_HEADER,
            signed.signature,
        ))
}

async fn with_signed_ingress_context(
    state: &ServerState,
    builder: reqwest::RequestBuilder,
    route: &RouteEntry,
    public_host: String,
    request_id: &str,
    user_email: Option<String>,
    user_country: Option<String>,
    method: &axum::http::Method,
    body: &[u8],
    capture: Option<&ShareErrorCapture>,
) -> Result<reqwest::RequestBuilder, Response> {
    let installation_id = route.installation_id().unwrap_or_default();
    let control_secret = match state
        .store
        .ingress_control_secret(installation_id, route.share_id())
        .await
    {
        Ok(Some(secret)) if !secret.trim().is_empty() => secret,
        Ok(_) => {
            if let Some(capture) = capture {
                return Err(capture.simple(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ingress-control-secret-missing",
                ));
            }
            return Err(simple_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "ingress-control-secret-missing",
            ));
        }
        Err(error @ AppError::Forbidden(_)) => return Err(error.into_response()),
        Err(error) => {
            warn!(
                installation_id,
                error = %error,
                "proxy ingress context secret lookup failed"
            );
            if let Some(capture) = capture {
                return Err(capture.simple(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ingress-control-secret-lookup-failed",
                ));
            }
            return Err(simple_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "ingress-control-secret-lookup-failed",
            ));
        }
    };
    let route_id = route
        .share_id()
        .map(|share_id| format!("share:{share_id}"))
        .unwrap_or_else(|| format!("client:{installation_id}"));
    let path_and_query = outbound_request_path_and_query(&builder).map_err(|error| {
        warn!(%error, "proxy ingress outbound request binding failed");
        if let Some(capture) = capture {
            capture.simple(
                StatusCode::SERVICE_UNAVAILABLE,
                "ingress-context-signing-failed",
            )
        } else {
            simple_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "ingress-context-signing-failed",
            )
        }
    })?;
    let ingress_body_limit = proxy_request_body_limit(&path_and_query, &state.config.proxy_stream);
    let signed = crate::ingress_context::sign(
        crate::ingress_context::IngressContext {
            responses_session: None,
            tunnel_zstd_bytes: None,
            token_market: None,
            signature_version: crate::ingress_context::SIGNATURE_VERSION,
            protocol_epoch: crate::namespace::PROTOCOL_EPOCH.to_string(),
            router_id: state.config.router_id(),
            route_id,
            installation_id: installation_id.to_string(),
            target_lane_id: installation_id.to_string(),
            public_host,
            share_id: route.share_id.clone(),
            request_id: request_id.to_string(),
            user_email,
            user_role: None,
            user_country,
            is_health_check: false,
            method: method.as_str().to_string(),
            path_and_query,
            body_sha256: crate::ingress_context::body_sha256_hex(body),
            issued_at_ms: state.store.client_clock.issued_at_ms(installation_id),
        },
        &control_secret,
    )
    .map_err(|error| {
        warn!(error, "proxy ingress context signing failed");
        if let Some(capture) = capture {
            capture.simple(
                StatusCode::SERVICE_UNAVAILABLE,
                "ingress-context-signing-failed",
            )
        } else {
            simple_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "ingress-context-signing-failed",
            )
        }
    })?;
    Ok(builder
        .header(
            crate::ingress_context::INGRESS_CONTEXT_HEADER,
            signed.encoded_context,
        )
        .header(
            crate::ingress_context::INGRESS_SIGNATURE_HEADER,
            signed.signature,
        )
        .header(
            crate::ingress_context::INGRESS_BODY_LIMIT_HEADER,
            ingress_body_limit.to_string(),
        ))
}

fn empty_response(status: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("-")
}

fn classify_share_request_as_health_check(is_share_router_probe: bool) -> bool {
    is_share_router_probe
}

fn is_internal_share_context_header(name: &str) -> bool {
    name.starts_with("x-tokenswitch-internal-")
        || name.starts_with("x-ctl-")
        || name.starts_with("x-cc-gateway-")
        || matches!(
            name,
            "x-tokenswitch-share-id"
                | "x-tokenswitch-share-subdomain"
                | "x-tokenswitch-request-id"
                | "x-tokenswitch-user-email"
                | "x-tokenswitch-user-country"
                | "x-tokenswitch-user-country-iso3"
                | "x-tokenswitch-data-source"
                | "x-tokenswitch-source"
                | "x-tokenswitch-health-check"
                | "x-tokenswitch-web-user-email"
                | "x-tokenswitch-web-role"
                | "x-tokenswitch-installation-id"
                | "x-tokenswitch-client-tunnel-subdomain"
                | "x-user-email"
                | "x-user-country"
                | "x-user-country-iso3"
                | "x-share-router-health-check"
                | "x-share-router-probe"
                | OPENAI_PERSISTENT_HEADER
                | "x-tokenswitch-image-test"
                | "x-tokenswitch-dashboard-test"
                | crate::ingress_context::INGRESS_CONTEXT_HEADER
                | crate::ingress_context::INGRESS_SIGNATURE_HEADER
                | crate::ingress_context::INGRESS_BODY_LIMIT_HEADER
                | TUNNEL_BODY_HEADER
                | crate::ingress_context::WS_CAPABILITY
                | "x-tokenswitch-internal-responses-transport"
                | crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER
                | "x-client-binding"
                | "x-client-operation"
                | "x-router-account-proof"
                | crate::store::client_web_sessions::WINDOW_HEADER
        )
}

fn should_strip_direct_proxy_internal_header(
    name: &str,
    is_internal_share_router_path: bool,
) -> bool {
    is_internal_share_context_header(name)
        && !(is_internal_share_router_path && name.starts_with("x-ctl-"))
}

fn is_sensitive_upstream_credential_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("x-api-key")
        || name.eq_ignore_ascii_case("x-goog-api-key")
        || name.eq_ignore_ascii_case("api-key")
}

#[cfg(test)]
mod credential_boundary_tests {
    use super::*;

    #[test]
    fn all_tunnel_forwarders_strip_browser_credentials_in_both_directions() {
        assert!(is_internal_share_context_header("x-router-account-proof"));
        assert!(is_internal_share_context_header(
            crate::store::client_web_sessions::WINDOW_HEADER
        ));
        assert!(is_sensitive_upstream_credential_header("cookie"));
        assert!(is_sensitive_upstream_credential_header("Cookie"));
        assert!(is_sensitive_upstream_credential_header("Authorization"));
        let mut upstream = HeaderMap::new();
        upstream.append(
            header::SET_COOKIE,
            "tokenswitch_router_access=forged; Domain=.router.test"
                .parse()
                .unwrap(),
        );
        upstream.append(
            header::SET_COOKIE,
            "ordinary=also-untrusted".parse().unwrap(),
        );
        upstream.insert(header::CONTENT_TYPE, "text/html".parse().unwrap());
        let mut browser = HeaderMap::new();
        copy_upstream_response_headers(&upstream, &mut browser);
        assert!(!browser.contains_key(header::SET_COOKIE));
        assert!(browser.contains_key(header::CONTENT_TYPE));
    }
}

fn quiet_internal_read(internal: bool, method: &axum::http::Method, status: StatusCode) -> bool {
    internal && method == axum::http::Method::GET && status.is_success()
}

// reqwest also includes the full URL in its Display implementation.
fn logged_request_error(error: &reqwest::Error) -> String {
    let message = error.to_string();
    match error.url().filter(|url| url.query().is_some()) {
        Some(url) => message.replace(url.as_str(), &log_path(url.as_str())),
        None => message,
    }
}

fn is_internal_share_router_path(path: &str) -> bool {
    path.starts_with("/_share-router/")
}

fn share_route_skips_edge_auth(
    is_internal_share_router_path: bool,
    is_direct_share_web_request: bool,
) -> bool {
    is_internal_share_router_path || is_direct_share_web_request
}

async fn authorize_internal_share_router_get(
    state: &ServerState,
    route: &RouteEntry,
    headers: &HeaderMap,
    path_and_query: &str,
    clock: impl FnOnce() -> crate::ctl_client::ControlTime,
) -> bool {
    let Some(route_installation_id) = route.installation_id() else {
        return false;
    };
    let Some(installation_id) = single_header(headers, "x-ctl-installation-id") else {
        return false;
    };
    if installation_id != route_installation_id {
        return false;
    }
    let Some(timestamp_ms) =
        single_header(headers, "x-ctl-timestamp-ms").and_then(|value| value.parse::<i64>().ok())
    else {
        return false;
    };
    let Some(nonce) = single_header(headers, "x-ctl-nonce") else {
        return false;
    };
    let Some(signature) = single_header(headers, "x-ctl-signature") else {
        return false;
    };
    let Ok(Some(control_secret)) = state
        .store
        .installation_control_secret(route_installation_id)
        .await
    else {
        return false;
    };
    let now = clock();
    if !crate::ctl_client::verify_control_request_signature(
        "GET",
        path_and_query,
        &control_secret,
        &[],
        timestamp_ms,
        nonce,
        signature,
        now.wall_ms,
    ) {
        return false;
    }
    let sent_here = state
        .store
        .tunnel_gets
        .take(route_installation_id, nonce, now.monotonic);
    if !sent_here {
        warn!(
            installation_id = route_installation_id,
            path = path_and_query.split('?').next().unwrap_or_default(),
            "rejected a signed tunnel GET that this process did not send or already used"
        );
    }
    sent_here
}

fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    value
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn with_share_user_country_headers(
    mut builder: reqwest::RequestBuilder,
    country_code: Option<&str>,
) -> reqwest::RequestBuilder {
    let Some(country) = country_code.map(str::trim).filter(|value| {
        value.len() == 2
            && value
                .as_bytes()
                .iter()
                .all(|byte| byte.is_ascii_uppercase())
    }) else {
        return builder;
    };

    builder = builder.header(SHARE_USER_COUNTRY_HEADER, country);
    if let Some(iso3) = crate::geo::iso2_to_iso3(country) {
        builder = builder.header(SHARE_USER_COUNTRY_ISO3_HEADER, iso3);
    }
    builder
}

fn trusted_asn_header(headers: &HeaderMap, peer: SocketAddr) -> &str {
    if !crate::cf::is_cloudflare_peer(peer.ip()) {
        return "-";
    }
    ["cf-asn", "cf-connecting-asn"]
        .into_iter()
        .map(|name| header_str(headers, name))
        .find(|value| *value != "-")
        .unwrap_or("-")
}

fn is_abuse_tracked_api_path(path: &str) -> bool {
    matches!(
        path,
        "/v1/chat/completions" | "/v1/responses" | "/v1/messages" | "/v1/completions"
    )
}

fn share_abuse_signal<'a>(status: StatusCode, headers: &'a HeaderMap) -> Option<&'a str> {
    if !matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return None;
    }
    let code = headers
        .get("x-tokenswitch-error-code")?
        .to_str()
        .ok()?
        .trim();
    let scope = headers
        .get("x-tokenswitch-error-scope")?
        .to_str()
        .ok()?
        .trim();
    if code != "tokenswitch_share_client_abuse" || scope != "share" {
        return None;
    }
    let reason = headers
        .get("x-tokenswitch-abuse-reason")?
        .to_str()
        .ok()?
        .trim();
    matches!(
        reason,
        "invalid_share_client_credential" | "automated_credential_abuse" | "share_policy_abuse"
    )
    .then_some(reason)
}

fn is_allowed_direct_share_proxy_path(path: &str) -> bool {
    is_allowed_direct_share_api_path(path) || is_allowed_direct_share_web_path(path)
}

fn muse_helper_method(path: &str) -> Option<&'static str> {
    match path
        .strip_prefix("/muse-code/")
        .or_else(|| path.strip_prefix("/v1/muse-code/"))?
    {
        "config" | "models" => Some("GET"),
        "search" | "browser_open" => Some("POST"),
        _ => None,
    }
}

fn is_allowed_direct_share_request(method: &str, path: &str) -> bool {
    if path.starts_with("/muse-code/") || path.starts_with("/v1/muse-code/") {
        return muse_helper_method(path) == Some(method);
    }
    is_allowed_direct_share_proxy_path(path)
}

fn is_allowed_direct_share_api_path(path: &str) -> bool {
    muse_helper_method(path).is_some()
        || path == "/v1"
        || path.starts_with("/v1/")
        || path == "/v1beta"
        || path.starts_with("/v1beta/")
        || path.starts_with("/gemini/v1/")
        || path == "/gemini/v1beta"
        || path.starts_with("/gemini/v1beta/")
        || path.starts_with("/_share-router/")
}

fn is_allowed_direct_share_web_path(path: &str) -> bool {
    path == "/"
        || path == "/favicon.ico"
        || path == "/favicon.png"
        || path.starts_with("/assets/")
        || path == "/web-api/context"
        || path.starts_with("/web-api/invoke/")
}

fn is_allowed_client_web_path(path: &str) -> bool {
    (path == "/"
        || path == "/favicon.ico"
        || path == "/favicon.png"
        || path.starts_with("/assets/")
        || path == "/web-api"
        || path.starts_with("/web-api/"))
        // First-password setup is local bootstrap only, including for old Clients.
        && path != "/web-api/auth/password/setup"
        && !path.starts_with("/_ctl/")
        && !path.starts_with("/_share-router/")
        && !is_allowed_direct_share_api_path(path)
}

fn is_client_web_terminal_request(path: &str, query: Option<&str>) -> bool {
    path == "/web-api/terminal"
        || path.starts_with("/web-api/terminal/")
        || query.is_some_and(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .any(|(name, value)| name == "view" && value == "terminal")
        })
}

fn is_client_web_auth_required_path(path: &str) -> bool {
    (path == "/web-api" || path.starts_with("/web-api/")) && !is_public_client_web_path(path)
}

fn has_client_web_query_token(query: Option<&str>) -> bool {
    query.is_some_and(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .any(|(name, _)| matches!(name.as_ref(), "token" | "accessToken"))
    })
}

fn is_public_client_web_path(path: &str) -> bool {
    matches!(
        path,
        "/web-api/auth/methods"
            | "/web-api/auth/email/request-code"
            | "/web-api/auth/email/verify-code"
            | "/web-api/auth/session/refresh"
            | "/web-api/auth/password/login"
            | "/web-api/auth/password/refresh"
            | "/web-api/auth/initial-setup"
            | "/web-api/oauth/claude-cli/callback"
            | "/web-api/oauth/openai-cli/callback"
    ) || is_public_client_debug_path(path)
}

fn is_public_client_debug_path(path: &str) -> bool {
    if matches!(
        path,
        "/web-api/debug/runtime"
            | "/web-api/debug/diagnostics"
            | "/web-api/debug/logs/tail"
            | "/web-api/debug/restart"
            | "/web-api/debug/upgrade"
            | "/web-api/debug/upgrade/status"
            | "/web-api/debug/upgrade/stream"
    ) {
        return true;
    }
    path.strip_prefix("/web-api/debug/operations/")
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn client_web_required_api_token_scope(path: &str) -> &'static str {
    if path.starts_with("/web-api/invoke/") {
        "share:write"
    } else {
        "share:read"
    }
}

async fn resolve_client_web_bearer(
    state: &ServerState,
    headers: &HeaderMap,
    owner_email: &str,
    required_api_token_scope: &str,
    installation_id: Option<&str>,
) -> Result<Option<(String, bool)>, crate::error::AppError> {
    let Some(token) = client_web_bearer_token(headers) else {
        return Ok(None);
    };
    if let Some(installation_id) = installation_id
        && crate::online_client_market::management_protected(state, installation_id).await?
    {
        // Market Clients are separate trust domains. Their bearer token must
        // pass through to tokenswitch-client for local password/owner OTP auth;
        // Router sessions and Router admins are never delegated into them.
        return Ok(None);
    }
    if let Some(session) = state.store.resolve_session_by_access_token(token).await? {
        if session.auth_source_kind == "client_installation"
            && Some(session.auth_source_id.as_str()) != installation_id
        {
            return Err(AppError::Forbidden("Client session target changed".into()));
        }
        let email = session.email;
        let is_admin = state.dynamic.read().await.is_admin(&email);
        return Ok(Some((email, is_admin)));
    }
    if let Some(principal) = state
        .store
        .resolve_user_api_token(token, required_api_token_scope)
        .await?
    {
        let email = principal.email;
        let is_admin = state.dynamic.read().await.is_admin(&email);
        if email == owner_email || is_admin {
            return Ok(Some((email, is_admin)));
        }
        return Ok(Some((email, false)));
    }
    if required_api_token_scope == "share:write" {
        if let Some(principal) = state
            .store
            .resolve_user_api_token(token, "share:read")
            .await?
        {
            let email = principal.email;
            let is_admin = state.dynamic.read().await.is_admin(&email);
            if email.eq_ignore_ascii_case(owner_email) || is_admin {
                return Ok(Some((email, is_admin)));
            }
        }
    }
    if token.starts_with("ccrt_") || token.starts_with(client_connection::SHARE_KEY_PREFIX) {
        return Err(AppError::Unauthorized(
            "This key cannot open the Client console. 这把 Key 无法打开 Client 控制台。".into(),
        ));
    }
    Ok(None)
}

fn client_web_bearer_token(headers: &HeaderMap) -> Option<&str> {
    bearer_token(headers).or_else(|| {
        ["x-api-key", "x-goog-api-key", "api-key"]
            .iter()
            .find_map(|name| headers.get(*name).and_then(|value| value.to_str().ok()))
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn is_hop_by_hop_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "proxy-connection"
    )
}

fn is_event_stream_response(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
        })
}

const PROXY_RESPONSE_CHANNEL_CAPACITY: usize = 8;

#[derive(Debug, Clone, Copy)]
struct ProxyResponseTimeouts {
    first_event: Duration,
    idle: Duration,
    downstream_stall: Duration,
    max_lifetime: Duration,
}

impl ProxyResponseTimeouts {
    fn text_stream(config: &ProxyStreamConfig) -> Self {
        let mut timeouts = Self::from(config);
        timeouts.first_event = timeouts
            .first_event
            .max(long_answer::STREAM_START)
            .min(timeouts.max_lifetime);
        timeouts
    }
}

impl From<&crate::config::ProxyStreamConfig> for ProxyResponseTimeouts {
    fn from(config: &crate::config::ProxyStreamConfig) -> Self {
        Self {
            first_event: Duration::from_secs(config.first_event_timeout_secs),
            idle: Duration::from_secs(config.idle_timeout_secs),
            downstream_stall: Duration::from_secs(config.downstream_stall_timeout_secs),
            max_lifetime: Duration::from_secs(config.max_request_lifetime_secs),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProxyChunkSendError {
    ReceiverClosed,
    Cancelled,
    DownstreamStalled,
    HardLifetime,
}

/// Ends a proxied response with the strongest signal the transport still allows.
///
/// Before the response is committed a failure is a status code. After it, an
/// event stream has no status left to change, so failing the body only makes the
/// client report the provider truncating the stream — the failure has to be
/// reframed as a terminal SSE error event instead. Every other response type
/// keeps failing the body, which is how a truncated non-SSE response is detected.
fn proxy_stream_failure_chunk(
    protocol: Option<ProxyStreamProtocol>,
    is_event_stream: bool,
    stream_output: &StreamOutput,
    failure: ProxyStreamFailure,
    fallback: std::io::Error,
) -> Result<Bytes, std::io::Error> {
    if is_event_stream {
        Ok(stream_output.error_frame(protocol, failure))
    } else {
        Err(fallback)
    }
}

/// Queues a [`proxy_stream_failure_chunk`] without waiting for room.
///
/// `try_send` rather than an await, because every caller is a timeout arm that
/// is already past the point of no return and must not block the pump. The
/// channel is drained by the response body, so a full channel means the client
/// stopped reading and has no use for the frame anyway.
fn send_proxy_stream_failure(
    sender: &mpsc::Sender<Result<Bytes, std::io::Error>>,
    protocol: Option<ProxyStreamProtocol>,
    is_event_stream: bool,
    stream_output: &StreamOutput,
    failure: ProxyStreamFailure,
    fallback: std::io::Error,
) {
    let _ = sender.try_send(proxy_stream_failure_chunk(
        protocol,
        is_event_stream,
        stream_output,
        failure,
        fallback,
    ));
}

async fn send_proxy_response_chunk(
    sender: &mpsc::Sender<Result<Bytes, std::io::Error>>,
    chunk: Result<Bytes, std::io::Error>,
    cancellation: &CancellationToken,
    downstream_stall: Duration,
    hard_deadline: tokio::time::Instant,
) -> Result<(), ProxyChunkSendError> {
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(ProxyChunkSendError::Cancelled),
        _ = sender.closed() => Err(ProxyChunkSendError::ReceiverClosed),
        _ = tokio::time::sleep_until(hard_deadline) => Err(ProxyChunkSendError::HardLifetime),
        result = tokio::time::timeout(downstream_stall, sender.send(chunk)) => match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(ProxyChunkSendError::ReceiverClosed),
            Err(_) => Err(ProxyChunkSendError::DownstreamStalled),
        },
    }
}

fn record_proxy_chunk_send_failure(
    error: ProxyChunkSendError,
    metrics: &MetricsRegistry,
    downstream_stall: Duration,
    max_lifetime: Duration,
    owns_share_release: bool,
) {
    if !owns_share_release {
        return;
    }
    match error {
        ProxyChunkSendError::DownstreamStalled => {
            metrics.record_proxy_downstream_stall_timeout();
            warn!(
                timeout_secs = downstream_stall.as_secs(),
                "proxy response pump closed after downstream stalled"
            );
        }
        ProxyChunkSendError::HardLifetime => {
            metrics.record_proxy_request_hard_timeout();
            warn!(
                timeout_secs = max_lifetime.as_secs(),
                "proxy response pump closed at request hard lifetime"
            );
        }
        ProxyChunkSendError::ReceiverClosed | ProxyChunkSendError::Cancelled => {}
    }
}

fn proxy_response_body_stream<S, E>(
    upstream_stream: S,
    protocol: Option<ProxyStreamProtocol>,
    plain_sse: bool,
    mut stream_output: StreamOutput,
    timeouts: ProxyResponseTimeouts,
    metrics: Arc<MetricsRegistry>,
    lifecycle: ProxyResponseLifecycle,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let (sender, mut receiver) = mpsc::channel(PROXY_RESPONSE_CHANNEL_CAPACITY);
    lifecycle.mark_response_headers_received();
    let cancellation = lifecycle.cancellation_token();
    let hard_deadline = lifecycle.hard_deadline(timeouts.max_lifetime);
    crate::shutdown::spawn(async move {
        let mut lifecycle = lifecycle;
        let mut comparison = lifecycle.comparison.take();
        let mut lifecycle = Some(lifecycle);
        let mut upstream_stream = Box::pin(upstream_stream);
        let mut detector = protocol.filter(|_| plain_sse).map(ProxyStreamDetector::new);
        if comparison.is_some()
            && let Some(detector) = &mut detector
        {
            detector.usage = Some(Default::default());
        }
        let mut document = (!plain_sse && comparison.is_some()).then(usage_check::Output::default);
        let mut progress_deadline = tokio::time::Instant::now() + timeouts.first_event;
        let mut meaningful_progress_seen = false;
        let mut captured_error_body = Vec::new();
        let mut capture_failed = false;
        let mut missing_terminal = false;
        let mut snapshot_ctx = lifecycle
            .as_mut()
            .and_then(|lifecycle| lifecycle.error_snapshot.take())
            .filter(ShareErrorSnapshotContext::should_capture);
        let capture_sse = snapshot_ctx.as_ref().is_some_and(|ctx| ctx.is_event_stream);

        loop {
            let next = tokio::select! {
                biased;
                _ = cancellation.cancelled() => {
                    let timed_out = stream_output.start_wait.is_some()
                        && lifecycle.as_ref().and_then(|l| l.share.as_ref())
                            .is_some_and(|p| p.watchdog_timeout.load(Ordering::Acquire));
                    if timed_out {
                        let failure = if tokio::time::Instant::now() >= hard_deadline {
                            ProxyStreamFailure::HardLifetime
                        } else if meaningful_progress_seen {
                            ProxyStreamFailure::IdleTimeout
                        } else {
                            ProxyStreamFailure::FirstEventTimeout
                        };
                        record_proxy_terminal(&mut lifecycle, "timeout");
                        send_proxy_stream_failure(&sender, protocol, plain_sse, &stream_output,
                            failure, std::io::ErrorKind::TimedOut.into());
                    } else {
                        record_proxy_terminal(&mut lifecycle, "interrupted");
                    }
                    capture_failed = true;
                    break;
                }
                _ = sender.closed() => {
                    record_proxy_terminal(&mut lifecycle, "client_cancelled");
                    capture_failed = true;
                    break;
                }
                _ = tokio::time::sleep_until(hard_deadline) => {
                    record_proxy_terminal(&mut lifecycle, "hard_lifetime");
                    let owns_share_release =
                        finish_proxy_response_lifecycle(&mut lifecycle);
                    if owns_share_release {
                        metrics.record_proxy_request_hard_timeout();
                        warn!(
                            timeout_secs = timeouts.max_lifetime.as_secs(),
                            "proxy response pump closed at request hard lifetime"
                        );
                    }
                    send_proxy_stream_failure(
                        &sender,
                        protocol,
                        plain_sse,
                        &stream_output,
                        ProxyStreamFailure::HardLifetime,
                        std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "proxy request hard lifetime exceeded",
                        ),
                    );
                    capture_failed = true;
                    break;
                }
                _ = tokio::time::sleep_until(progress_deadline) => {
                    record_proxy_terminal(&mut lifecycle, "timeout");
                    let owns_share_release =
                        finish_proxy_response_lifecycle(&mut lifecycle);
                    let (failure, message) = if meaningful_progress_seen {
                        if owns_share_release {
                            metrics.record_proxy_stream_idle_timeout();
                            warn!(
                                timeout_secs = timeouts.idle.as_secs(),
                                error_frame = plain_sse,
                                "proxy stream closed after business idle timeout"
                            );
                        }
                        (
                            ProxyStreamFailure::IdleTimeout,
                            "proxy stream business idle timeout",
                        )
                    } else {
                        if owns_share_release {
                            metrics.record_proxy_stream_first_event_timeout();
                            warn!(
                                timeout_secs = timeouts.first_event.as_secs(),
                                error_frame = plain_sse,
                                "proxy stream closed after first event timeout"
                            );
                        }
                        (
                            ProxyStreamFailure::FirstEventTimeout,
                            "proxy stream first event timeout",
                        )
                    };
                    send_proxy_stream_failure(
                        &sender,
                        protocol,
                        plain_sse,
                        &stream_output,
                        failure,
                        std::io::Error::new(std::io::ErrorKind::TimedOut, message),
                    );
                    capture_failed = true;
                    break;
                }
                next = upstream_stream.next() => next,
            };

            match next {
                Some(Ok(bytes)) => {
                    let mut terminal_end = None;
                    let meaningful_progress = if let Some(detector) = detector.as_mut() {
                        match stream_output.observe(detector, &bytes) {
                            Ok(observation) => {
                                terminal_end = observation.terminal_chunk_end;
                                if let Some(observer) =
                                    lifecycle.as_mut().and_then(|l| l.policy.as_mut())
                                {
                                    observer.observe(observation.policy);
                                }
                                if let Some(terminal) = observation.terminal_status {
                                    // An explicit response.incomplete is a normal model stop.
                                    record_proxy_terminal(
                                        &mut lifecycle,
                                        if terminal == "incomplete" {
                                            "output_limit"
                                        } else {
                                            terminal
                                        },
                                    );
                                }
                                observation.meaningful_progress
                            }
                            Err(ProxyStreamParseError::EventTooLarge) => {
                                record_proxy_terminal(&mut lifecycle, "protocol_error");
                                metrics.record_proxy_stream_parser_overflow();
                                warn!(
                                    error_frame = plain_sse,
                                    "proxy stream protocol event exceeded parser capacity"
                                );
                                drop(lifecycle.take());
                                send_proxy_stream_failure(
                                    &sender,
                                    protocol,
                                    plain_sse,
                                    &stream_output,
                                    ProxyStreamFailure::EventTooLarge,
                                    std::io::Error::new(
                                        std::io::ErrorKind::InvalidData,
                                        "proxy stream protocol event exceeded parser capacity",
                                    ),
                                );
                                capture_failed = true;
                                break;
                            }
                        }
                    } else {
                        !bytes.is_empty()
                    };

                    if meaningful_progress {
                        meaningful_progress_seen = true;
                        progress_deadline = tokio::time::Instant::now() + timeouts.idle;
                        if let Some(lifecycle) = lifecycle.as_ref() {
                            lifecycle.record_progress();
                        }
                    }

                    let output = terminal_end
                        .map(|end| bytes.slice(..end.min(bytes.len())))
                        .unwrap_or(bytes);
                    if snapshot_ctx.is_some() && !capture_sse && !capture_failed {
                        let remaining = SHARE_REQUEST_ERROR_SNAPSHOT_BODY_LIMIT_BYTES
                            .saturating_sub(captured_error_body.len());
                        if remaining > 0 {
                            let take = remaining.min(output.len());
                            captured_error_body.extend_from_slice(&output[..take]);
                        }
                    }
                    let sent = document.as_ref().map(|_| output.clone());
                    let mut final_guard = None;
                    if terminal_end.is_some() {
                        metrics.record_proxy_stream_semantic_terminal();
                        final_guard = lifecycle.as_mut().and_then(|p| p._share_llm_metrics.take());
                        drop(lifecycle.take());
                    }
                    let output = stream_output.forward(output);
                    if !output.is_empty()
                        && let Err(error) = send_proxy_response_chunk(
                            &sender,
                            Ok(output),
                            &cancellation,
                            timeouts.downstream_stall,
                            hard_deadline,
                        )
                        .await
                    {
                        let terminal = match error {
                            ProxyChunkSendError::HardLifetime => "hard_lifetime",
                            ProxyChunkSendError::DownstreamStalled
                            | ProxyChunkSendError::ReceiverClosed => "client_cancelled",
                            ProxyChunkSendError::Cancelled => "interrupted",
                        };
                        if let Some(guard) = &mut final_guard {
                            if guard.terminal == Some("completed") {
                                guard.terminal = Some(if terminal == "hard_lifetime" {
                                    "timeout"
                                } else {
                                    terminal
                                });
                            }
                        } else {
                            record_proxy_terminal(&mut lifecycle, terminal);
                        }
                        let owns_share_release = finish_proxy_response_lifecycle(&mut lifecycle);
                        record_proxy_chunk_send_failure(
                            error,
                            &metrics,
                            timeouts.downstream_stall,
                            timeouts.max_lifetime,
                            owns_share_release,
                        );
                        capture_failed = true;
                        break;
                    }
                    if let (Some(counter), Some(bytes)) = (&mut document, sent) {
                        counter.push(&bytes);
                    }
                    if terminal_end.is_some() {
                        if let (Some(record), Some(counter)) = (
                            comparison.take(),
                            detector.as_ref().and_then(|d| d.usage.as_ref()),
                        ) {
                            record.finish(counter.tokens());
                        }
                        break;
                    }
                }
                Some(Err(error)) => {
                    record_proxy_terminal(&mut lifecycle, "transport_error");
                    metrics.record_proxy_stream_upstream_error();
                    warn!(
                        error = %error,
                        error_frame = plain_sse,
                        "proxy upstream response stream failed"
                    );
                    capture_failed = true;
                    drop(lifecycle.take());
                    // Unlike the timeout paths this one still awaits the send: the
                    // pump has upstream bytes behind it, so the frame has to queue
                    // behind them rather than jump a full channel.
                    let chunk = proxy_stream_failure_chunk(
                        protocol,
                        plain_sse,
                        &stream_output,
                        ProxyStreamFailure::UpstreamError,
                        std::io::Error::other(error.to_string()),
                    );
                    let send_error = send_proxy_response_chunk(
                        &sender,
                        chunk,
                        &cancellation,
                        timeouts.downstream_stall,
                        hard_deadline,
                    )
                    .await;
                    if let Err(error) = send_error {
                        let owns_share_release = finish_proxy_response_lifecycle(&mut lifecycle);
                        record_proxy_chunk_send_failure(
                            error,
                            &metrics,
                            timeouts.downstream_stall,
                            timeouts.max_lifetime,
                            owns_share_release,
                        );
                    }
                    break;
                }
                None => {
                    if meaningful_progress_seen
                        && let (Some(record), Some(counter)) = (
                            comparison.take(),
                            document
                                .as_ref()
                                .or_else(|| detector.as_ref().and_then(|d| d.usage.as_ref())),
                        )
                    {
                        record.finish(counter.tokens());
                    }
                    missing_terminal = plain_sse
                        && protocol == Some(ProxyStreamProtocol::OpenAiResponses)
                        && stream_output.missing_terminal(meaningful_progress_seen);
                    record_proxy_terminal(
                        &mut lifecycle,
                        if matches!(
                            protocol,
                            Some(
                                ProxyStreamProtocol::OpenAiResponses
                                    | ProxyStreamProtocol::AnthropicMessages
                            )
                        ) {
                            "missing_terminal"
                        } else if protocol.is_some() {
                            "incomplete"
                        } else if plain_sse {
                            "interrupted"
                        } else if meaningful_progress_seen {
                            "completed"
                        } else {
                            "incomplete"
                        },
                    );
                    break;
                }
            }
        }
        if let Some(ctx) = snapshot_ctx.take() {
            persist_stream_error_snapshot(ctx, &captured_error_body, capture_failed);
        }
        if missing_terminal {
            drop(lifecycle);
            let frame = stream_output.error_frame(protocol, ProxyStreamFailure::UpstreamError);
            let _ = send_proxy_response_chunk(
                &sender,
                Ok(frame),
                &cancellation,
                timeouts.downstream_stall,
                hard_deadline,
            )
            .await;
        }
    });

    async_stream::stream! {
        while let Some(chunk) = receiver.recv().await {
            yield chunk;
        }
    }
}

fn connection_listed_header_names(headers: &HeaderMap) -> HashSet<String> {
    headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashSet;
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    use axum::routing::any;
    use ed25519_dalek::Signer;
    use sha2::{Digest, Sha256};

    use super::*;

    mod client_clock;
    mod client_web_login;
    mod dashboard_visibility;
    mod lifecycle_ops;
    pub(crate) mod model_routing;
    mod request_moderation;
    mod router_upgrade;
    mod share_error_history;
    mod share_favorites_http;
    mod share_user_limits;

    pub(crate) fn record_share_error(
        state: &ServerState,
        route: &RouteEntry,
        id: &str,
        status: u16,
        code: &str,
    ) {
        let mut headers = HeaderMap::new();
        headers.insert("x-tokenswitch-error-code", code.parse().unwrap());
        let mut guard =
            share_llm_proxy_metrics_guard(state, route, Some(id), None, None, true, None).unwrap();
        guard.response_headers(StatusCode::from_u16(status).unwrap(), &headers);
    }

    #[tokio::test]
    async fn token_market_suggestions_require_the_router_owner() {
        let config = proxy_test_config("market-suggestions");
        let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
        let token = "suggestions-member-token";
        {
            let c = state.store.conn.lock().await;
            let member = crate::market_finance_auth::test_session(&c, "member");
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                crate::db::params![
                    base64::engine::general_purpose::STANDARD.encode(Sha256::digest(token)),
                    member.session_id
                ],
            )
            .unwrap();
        }
        let app = crate::token_market::control::router().with_state(state);
        let request = Request::builder()
            .uri("/v1/admin/token-market/suggestions")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let response = tower::ServiceExt::oneshot(app, request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn financial_http_signatures_fence_tampering_replay_and_share_control_hosts() {
        let config = proxy_test_config("financial-http");
        let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
        let signing = ed25519_dalek::SigningKey::from_bytes(&[41; 32]);
        let token = "financial-http-access";
        {
            let conn = state.store.conn.lock().await;
            let actor = crate::market_finance_auth::test_session(&conn, "http-buyer");
            let public = base64::engine::general_purpose::STANDARD
                .encode(signing.verifying_key().as_bytes());
            conn.execute("INSERT INTO auth_devices(id,public_key,kind,platform,app_version,status,created_at,last_seen_at) VALUES('financial-device',?1,'browser','test','test','active','2020-01-01','2020-01-01')",crate::db::params![public]).unwrap();
            conn.execute("UPDATE user_sessions SET auth_source_id='financial-device',access_token_hash=?2 WHERE id=?1",crate::db::params![actor.session_id,base64::engine::general_purpose::STANDARD.encode(Sha256::digest(token))]).unwrap();
        }
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let app = crate::api::router(state.clone());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::new();
        let path = "/v1/market-wallet/transfer-quotes";
        let url = format!("http://{addr}{path}");
        let body = r#"{"recipientEmail":"nobody@example.test","amountMinor":100}"#;
        let nonce = Uuid::new_v4().to_string();
        let timestamp = Utc::now().timestamp_millis().to_string();
        let canonical = format!(
            "market-finance-v1\nhttp://router.test\nfinancial-device\n{}\nPOST\n{path}\n{}\nfinancial-idem\n{timestamp}\n{nonce}",
            hex::encode(Sha256::digest(token)),
            hex::encode(Sha256::digest(body))
        );
        let signature = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(canonical.as_bytes()).to_bytes());
        let request = || {
            client
                .post(&url)
                .header("host", "router.test")
                .bearer_auth(token)
                .header("content-type", "application/json")
                .header("idempotency-key", "financial-idem")
                .header("x-router-device", "financial-device")
                .header("x-router-request-time", &timestamp)
                .header("x-router-request-nonce", &nonce)
                .header("x-router-request-signature", &signature)
                .body(body)
        };
        let unsigned = client
            .post(&url)
            .header("host", "router.test")
            .bearer_auth(token)
            .header("x-router-verified-financial-proof", "forged")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(unsigned.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            unsigned.json::<serde_json::Value>().await.unwrap()["code"],
            "FINANCIAL_DEVICE_PROOF_REQUIRED"
        );
        for altered in [
            request().body("{}"),
            request().header("idempotency-key", "changed"),
        ] {
            let response = altered.send().await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            assert_eq!(
                response.json::<serde_json::Value>().await.unwrap()["code"],
                "FINANCIAL_SIGNATURE_INVALID"
            );
        }
        let foreign = request()
            .header("origin", "http://malicious.router.test")
            .send()
            .await
            .unwrap();
        assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
        let valid = request().send().await.unwrap();
        assert_eq!(
            valid.json::<serde_json::Value>().await.unwrap()["code"],
            "WALLET_TRANSFER_RECIPIENT_UNAVAILABLE",
            "valid signed request reaches recipient lookup"
        );
        let replay = request().send().await.unwrap();
        assert_eq!(
            replay.json::<serde_json::Value>().await.unwrap()["code"],
            "FINANCIAL_REQUEST_REPLAY"
        );
        for private_path in [
            "/v1/auth/session/me",
            "/v1/market-wallet",
            "/v1/admin/market-finance/mode",
        ] {
            let response = client
                .get(format!("http://{addr}{private_path}"))
                .header("host", "malicious.router.test")
                .bearer_auth(token)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{private_path}");
        }
        let rotation = client
            .post(format!(
                "http://{addr}/v1/admin/market-payment-channels/c/webhook-secret"
            ))
            .header("host", "router.test")
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(rotation.status(), StatusCode::FORBIDDEN);
        server.abort();
    }

    #[tokio::test]
    async fn share_http_never_forwards_cookies_or_accepts_upstream_set_cookie() {
        let config = proxy_test_config("share-cookie-boundary");
        let backend_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let backend_addr = backend_listener.local_addr().unwrap();
        let backend = axum::Router::new().fallback(any(|headers: HeaderMap| async move {
            assert!(!headers.contains_key(header::COOKIE));
            assert!(!headers.contains_key(header::AUTHORIZATION));
            (
                [(
                    header::SET_COOKIE,
                    "tokenswitch_router_access=forged; Domain=.router.test",
                )],
                "upstream reached",
            )
        }));
        let upstream =
            tokio::spawn(async move { axum::serve(backend_listener, backend).await.unwrap() });
        let proxy = Arc::new(ProxyRegistry::default());
        let state = proxy_test_state(&config, proxy.clone());
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[42_u8; 32]);
        let registered = state
            .store
            .register_installation(
                signed_registration_request(&signing_key, "nonce-share-cookie-boundary"),
                crate::models::ClientMetadata {
                    ip: None,
                    country_code: None,
                },
            )
            .await
            .unwrap();
        proxy
            .set_route_with_kind(
                "cookie-share".into(),
                backend_addr.to_string(),
                RouteKind::Share,
                Some(registered.installation_id),
                None,
                Some("cookie-share".into()),
                None,
                false,
                -1,
                None,
            )
            .await;
        let request = Request::builder()
            .uri("/")
            .header("host", "cookie-share.router.test")
            .header(
                header::COOKIE,
                "tokenswitch_router_access=exposed-old-session; unrelated=also-secret",
            )
            .header(header::AUTHORIZATION, "Bearer caller-secret")
            .body(Body::empty())
            .unwrap();
        let response = proxy_handler(
            State(state),
            ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))),
            request,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap(),
            "upstream reached"
        );
        upstream.abort();
    }

    fn signed_registration_request(
        signing_key: &ed25519_dalek::SigningKey,
        nonce: &str,
    ) -> crate::models::RegisterInstallationRequest {
        let public_key = base64::engine::general_purpose::STANDARD
            .encode(signing_key.verifying_key().to_bytes());
        let timestamp_ms = Utc::now().timestamp_millis();
        let platform = "test";
        let app_version = "test";
        let canonical = format!(
            "{}\nregister_installation\n{}\n{}\n{}\n{}\n{}",
            crate::namespace::PROTOCOL_EPOCH,
            public_key,
            platform,
            app_version,
            nonce,
            timestamp_ms,
        );
        let signature = base64::engine::general_purpose::STANDARD
            .encode(signing_key.sign(canonical.as_bytes()).to_bytes());
        crate::models::RegisterInstallationRequest {
            protocol_epoch: crate::namespace::PROTOCOL_EPOCH.into(),
            public_key,
            platform: platform.into(),
            app_version: app_version.into(),
            instance_nonce: nonce.into(),
            timestamp_ms,
            signature,
        }
    }

    async fn internal_share_get_fixture(
        name: &str,
    ) -> (ServerState, RouteEntry, String, String, Config) {
        let config = proxy_test_config(name);
        let proxy = Arc::new(ProxyRegistry::default());
        let state = proxy_test_state(&config, proxy.clone());
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[31_u8; 32]);
        let registered = state
            .store
            .register_installation(
                signed_registration_request(&signing_key, "nonce-internal-share-get"),
                crate::models::ClientMetadata {
                    ip: None,
                    country_code: None,
                },
            )
            .await
            .unwrap();
        proxy
            .set_route_with_kind(
                "share-a".into(),
                "127.0.0.1:1".into(),
                RouteKind::Share,
                Some(registered.installation_id.clone()),
                None,
                Some("share-a".into()),
                Some("Share A".into()),
                false,
                -1,
                None,
            )
            .await;
        let route = proxy.route_by_share_id("share-a").await.unwrap();
        (
            state,
            route,
            registered.installation_id,
            registered.control_secret,
            config,
        )
    }

    fn signed_tunnel_get_headers(
        gets: &crate::ctl_client::TunnelGets,
        path: &str,
        installation: &str,
        secret: &str,
        time: crate::ctl_client::ControlTime,
    ) -> HeaderMap {
        let signed = gets
            .authorize(
                reqwest::Client::new().get(format!("http://share-a.router.test{path}")),
                path,
                installation,
                secret,
                time,
            )
            .build()
            .unwrap();
        let mut headers = HeaderMap::new();
        for (name, value) in signed.headers() {
            headers.insert(name, value.clone());
        }
        headers
    }

    #[tokio::test]
    async fn every_public_internal_get_kind_validates_once_and_never_uses_database_nonces() {
        let (state, route, installation, secret, config) =
            internal_share_get_fixture("internal-get-kinds").await;
        let scope = "a".repeat(64);
        let paths = [
            "/_share-router/health".to_owned(),
            "/_share-router/request-logs?shareId=share-a&afterSequence=7&limit=20&imageHistory=true"
                .to_owned(),
            "/_share-router/share-runtime?shareId=share-a".to_owned(),
            format!(
                "/_share-router/model-catalog?shareId=share-a&app=claude&providerId=provider-test&scope={scope}"
            ),
        ];

        for path in &paths {
            let time = crate::ctl_client::ControlTime::now();
            let headers = signed_tunnel_get_headers(
                &state.store.tunnel_gets,
                path,
                &installation,
                &secret,
                time,
            );
            assert!(
                authorize_internal_share_router_get(&state, &route, &headers, path, || time).await,
                "first validation must pass for {path}"
            );
            assert!(
                !authorize_internal_share_router_get(&state, &route, &headers, path, || time).await,
                "replayed validation must fail for {path}"
            );
        }

        let conn = state.store.conn.lock().await;
        let database_nonces: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM request_nonces WHERE action = 'ctl_control_request'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(database_nonces, 0);
        drop(conn);
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[tokio::test]
    async fn internal_get_rejects_unregistered_expired_and_bad_signatures_without_consuming() {
        let (state, route, installation, secret, config) =
            internal_share_get_fixture("internal-get-negative").await;
        let path = "/_share-router/health";

        let other_registry = crate::ctl_client::TunnelGets::default();
        let unregistered_time = crate::ctl_client::ControlTime::now();
        let unregistered = signed_tunnel_get_headers(
            &other_registry,
            path,
            &installation,
            &secret,
            unregistered_time,
        );
        assert!(
            !authorize_internal_share_router_get(&state, &route, &unregistered, path, || {
                unregistered_time
            },)
            .await
        );

        let base = Instant::now();
        let sent = crate::ctl_client::ControlTime {
            wall_ms: 1_700_000_000_000,
            monotonic: base,
        };
        let expired_headers =
            signed_tunnel_get_headers(&state.store.tunnel_gets, path, &installation, &secret, sent);
        let expired = crate::ctl_client::ControlTime {
            wall_ms: sent.wall_ms,
            monotonic: base + Duration::from_secs(5 * 60) + Duration::from_millis(1),
        };
        assert!(
            !authorize_internal_share_router_get(&state, &route, &expired_headers, path, || {
                expired
            })
            .await
        );

        let time = crate::ctl_client::ControlTime::now();
        let mut headers =
            signed_tunnel_get_headers(&state.store.tunnel_gets, path, &installation, &secret, time);
        let signature = headers["x-ctl-signature"].clone();
        headers.insert("x-ctl-signature", HeaderValue::from_static("not-base64"));
        assert!(
            !authorize_internal_share_router_get(&state, &route, &headers, path, || time).await,
            "a bad signature must fail before the nonce is consumed"
        );
        headers.insert("x-ctl-signature", signature);
        assert!(
            authorize_internal_share_router_get(&state, &route, &headers, path, || time).await,
            "the same nonce remains usable after the bad-signature attempt"
        );
        assert!(
            !authorize_internal_share_router_get(&state, &route, &headers, path, || time).await
        );
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[tokio::test]
    async fn internal_get_survives_the_wall_clock_moving_backwards() {
        let (state, route, installation, secret, config) =
            internal_share_get_fixture("internal-get-clock-backwards").await;
        let path = "/_share-router/health";
        let sent = crate::ctl_client::ControlTime {
            wall_ms: 1_800_000_000_000,
            monotonic: Instant::now(),
        };
        let headers =
            signed_tunnel_get_headers(&state.store.tunnel_gets, path, &installation, &secret, sent);
        let received = crate::ctl_client::ControlTime {
            wall_ms: sent.wall_ms - 60_000,
            monotonic: sent.monotonic + Duration::from_millis(1),
        };

        assert!(
            authorize_internal_share_router_get(&state, &route, &headers, path, || received).await
        );
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[tokio::test]
    async fn public_free_share_route_still_requires_router_api_token() {
        let config = proxy_test_config("free-share-missing-token");
        let proxy = Arc::new(ProxyRegistry::default());
        proxy
            .set_route(
                "share-free".into(),
                "127.0.0.1:1".into(),
                None,
                Some("share-free".into()),
                Some("Free Share".into()),
                false,
                -1,
                None,
            )
            .await;
        let state = proxy_test_state(&config, proxy);
        state
            .store
            .conn
            .lock()
            .await
            .execute(
                "INSERT INTO shares (
                    share_id, capacity_pool_id, installation_id, share_name,
                    app_type, token_limit, parallel_limit, tokens_used,
                    requests_count, share_status, created_at, expires_at,
                    updated_at, free_access, share_access_policy_version
                 ) VALUES (
                    'share-free', 'pool-free', 'installation-free', 'Free Share',
                    'claude', -1, -1, 0,
                    0, 'active', '2026-01-01T00:00:00Z', '2099-12-31T23:59:59Z',
                    '2026-01-01T00:00:00Z', 1, 1
                 )",
                [],
            )
            .expect("mark Share public free");
        let request = Request::builder()
            .method("POST")
            .uri("/v1/messages")
            .header("host", "share-free.router.test")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"model":"test","messages":[]}"#))
            .unwrap();

        let response = proxy_handler(
            State(state),
            ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345)),
            request,
        )
        .await;

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .expect("read rejection body");
        let payload: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(payload["code"], "api_key_missing");
        assert_eq!(payload["type"], "error");
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[tokio::test]
    async fn forged_health_check_header_cannot_reach_share_backend() {
        let backend_hits = Arc::new(AtomicUsize::new(0));
        let backend_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let backend_addr = backend_listener.local_addr().unwrap();
        let backend = axum::Router::new()
            .fallback(any(|State(hits): State<Arc<AtomicUsize>>| async move {
                hits.fetch_add(1, AtomicOrdering::SeqCst);
                StatusCode::OK
            }))
            .with_state(backend_hits.clone());
        tokio::spawn(async move {
            axum::serve(backend_listener, backend).await.unwrap();
        });

        let config = proxy_test_config("forged-health");
        let proxy = Arc::new(ProxyRegistry::default());
        proxy
            .set_route(
                "share-a".into(),
                backend_addr.to_string(),
                None,
                Some("share-a".into()),
                Some("Share A".into()),
                false,
                -1,
                None,
            )
            .await;
        let state = proxy_test_state(&config, proxy);
        let request = Request::builder()
            .method("POST")
            .uri("/v1/messages")
            .header("host", "share-a.router.test")
            .header("content-type", "application/json")
            .header("x-share-router-health-check", "1")
            .body(Body::from(r#"{"model":"test","messages":[]}"#))
            .unwrap();

        let response = proxy_handler(
            State(state),
            ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345)),
            request,
        )
        .await;

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(backend_hits.load(AtomicOrdering::SeqCst), 0);
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[tokio::test]
    async fn unsigned_internal_request_logs_cannot_reach_share_backend() {
        let backend_hits = Arc::new(AtomicUsize::new(0));
        let backend_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let backend_addr = backend_listener.local_addr().unwrap();
        let backend = axum::Router::new()
            .fallback(any(|State(hits): State<Arc<AtomicUsize>>| async move {
                hits.fetch_add(1, AtomicOrdering::SeqCst);
                StatusCode::OK
            }))
            .with_state(backend_hits.clone());
        tokio::spawn(async move {
            axum::serve(backend_listener, backend).await.unwrap();
        });

        let config = proxy_test_config("unsigned-request-logs");
        let proxy = Arc::new(ProxyRegistry::default());
        proxy
            .set_route_with_kind(
                "share-a".into(),
                backend_addr.to_string(),
                RouteKind::Share,
                Some("inst-a".into()),
                None,
                Some("share-a".into()),
                Some("Share A".into()),
                false,
                -1,
                None,
            )
            .await;
        let state = proxy_test_state(&config, proxy);
        let request = Request::builder()
            .method("GET")
            .uri("/_share-router/request-logs?shareId=share-a")
            .header("host", "share-a.router.test")
            .body(Body::empty())
            .unwrap();

        let response = proxy_handler(
            State(state),
            ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345)),
            request,
        )
        .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(backend_hits.load(AtomicOrdering::SeqCst), 0);
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[tokio::test]
    async fn signed_internal_request_logs_reach_share_backend() {
        let backend_hits = Arc::new(AtomicUsize::new(0));
        let backend_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let backend_addr = backend_listener.local_addr().unwrap();
        let backend = axum::Router::new()
            .fallback(any(
                |State(hits): State<Arc<AtomicUsize>>, headers: HeaderMap| async move {
                    hits.fetch_add(1, AtomicOrdering::SeqCst);
                    if [
                        "x-ctl-installation-id",
                        "x-ctl-timestamp-ms",
                        "x-ctl-nonce",
                        "x-ctl-signature",
                    ]
                    .iter()
                    .all(|name| headers.contains_key(*name))
                    {
                        StatusCode::OK
                    } else {
                        StatusCode::BAD_REQUEST
                    }
                },
            ))
            .with_state(backend_hits.clone());
        tokio::spawn(async move {
            axum::serve(backend_listener, backend).await.unwrap();
        });

        let config = proxy_test_config("signed-request-logs");
        let proxy = Arc::new(ProxyRegistry::default());
        let state = proxy_test_state(&config, proxy.clone());
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[7_u8; 32]);
        let registered = state
            .store
            .register_installation(
                signed_registration_request(&signing_key, "nonce-register-signed-route"),
                crate::models::ClientMetadata {
                    ip: None,
                    country_code: None,
                },
            )
            .await
            .unwrap();
        let control_secret = registered.control_secret;
        proxy
            .set_route_with_kind(
                "share-a".into(),
                backend_addr.to_string(),
                RouteKind::Share,
                Some(registered.installation_id.clone()),
                None,
                Some("share-a".into()),
                Some("Share A".into()),
                false,
                -1,
                None,
            )
            .await;

        let path = "/_share-router/request-logs?shareId=share-a";
        let signed = state
            .store
            .tunnel_gets
            .authorize(
                reqwest::Client::new().get(format!("http://share-a.router.test{path}")),
                path,
                &registered.installation_id,
                &control_secret,
                crate::ctl_client::ControlTime::now(),
            )
            .build()
            .unwrap();
        let mut request = Request::builder()
            .method("GET")
            .uri(path)
            .header("host", "share-a.router.test");
        for (name, value) in signed.headers() {
            request = request.header(name, value);
        }

        let response = proxy_handler(
            State(state),
            ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345)),
            request.body(Body::empty()).unwrap(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(backend_hits.load(AtomicOrdering::SeqCst), 1);
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[tokio::test]
    async fn signed_ingress_context_reuses_router_request_id() {
        let mut config = proxy_test_config("signed-ingress-request-id");
        config.tunnel_domain = "router.test:18780".into();
        let proxy = Arc::new(ProxyRegistry::default());
        let state = proxy_test_state(&config, proxy.clone());
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[13_u8; 32]);
        let registered = state
            .store
            .register_installation(
                signed_registration_request(&signing_key, "nonce-signed-ingress-request-id"),
                crate::models::ClientMetadata {
                    ip: None,
                    country_code: None,
                },
            )
            .await
            .unwrap();
        proxy
            .set_route_with_kind(
                "share-a".into(),
                "127.0.0.1:1".into(),
                RouteKind::Share,
                Some(registered.installation_id),
                None,
                Some("share-a".into()),
                Some("Share A".into()),
                false,
                -1,
                None,
            )
            .await;
        let route = proxy.route_by_share_id("share-a").await.unwrap();
        let request_id = "req_router_admission_123";
        let request = with_signed_ingress_context(
            &state,
            reqwest::Client::new().post("http://127.0.0.1:1/v1/messages"),
            &route,
            "share-a.router.test".into(),
            request_id,
            Some("owner@example.com".into()),
            Some("JP".into()),
            &axum::http::Method::POST,
            br#"{"model":"claude-sonnet-4-6"}"#,
            None,
        )
        .await
        .unwrap()
        .build()
        .unwrap();
        let encoded = request
            .headers()
            .get(crate::ingress_context::INGRESS_CONTEXT_HEADER)
            .unwrap()
            .to_str()
            .unwrap();
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(encoded)
            .unwrap();
        let context: crate::ingress_context::IngressContext =
            serde_json::from_slice(&decoded).unwrap();

        // Namespace leases and signed ingress use the same host identity.
        assert_eq!(context.router_id, "router.test");
        assert_eq!(context.request_id, request_id);
        let _ = std::fs::remove_file(&config.database.path);
    }

    pub(crate) fn proxy_test_state(config: &Config, proxy: Arc<ProxyRegistry>) -> ServerState {
        if config.database.mode == crate::config::DatabaseMode::Local
            && !config.database.path.try_exists().unwrap()
        {
            crate::test_support::database_at(&config.database.path)
                .expect("seed proxy test database");
        }
        let metrics = crate::metrics::MetricsRegistry::new(config.metrics.clone());
        let dynamic = Arc::new(RwLock::new(
            crate::dynamic_settings::DynamicSettings::from_config(config),
        ));
        let federation = crate::federation::Federation::for_tests(config);
        let alerting = crate::alerting::AlertingService::new(
            config.metrics.db_path.clone(),
            dynamic.clone(),
            config,
            federation.clone(),
        )
        .unwrap();
        let (share_edit_events, _) = tokio::sync::broadcast::channel(16);
        ServerState {
            federation,
            config: config.clone(),
            server_geo: crate::ServerGeo {
                lat: None,
                lon: None,
            },
            store: AppStore::new(config).unwrap(),
            server_logs: Arc::new(crate::server_logs::ServerLogStore::disabled_for_tests(
                std::env::temp_dir().join(format!(
                    "tokenswitch-router-proxy-server-logs-{}",
                    Uuid::new_v4()
                )),
            )),
            client_logs: Arc::new(crate::client_logs::ClientLogAccessLimiter::default()),
            proxy,
            proxy_http: reqwest::Client::new(),
            resend: None,
            resend_usage_cache: Arc::new(Mutex::new(None)),
            dynamic,
            client_server_release_validator: Arc::new(
                crate::client_server_release::ClientServerReleaseValidator::new().unwrap(),
            ),
            ssh_host_fingerprint: None,
            client_market_actions: Arc::new(
                crate::client_market_coordination::ClientMarketActionLocks::default(),
            ),
            client_subdomain_takeover_recovery_running: Arc::new(
                std::sync::atomic::AtomicBool::new(false),
            ),
            market_wallet_controls: Arc::new(Mutex::new(())),
            market_payments: Arc::new(crate::market_payments::MarketPaymentsRuntime::for_test()),
            request_moderation: Arc::new(crate::request_moderation::ModerationRuntime::for_test()),
            recent_traffic: RecentTraffic::new(),
            abuse: Arc::new(crate::abuse::AbuseTracker::new()),
            share_abuse: Arc::new(crate::abuse::ShareAbuseTracker::new([])),
            ip_blacklist_stats: Arc::new(crate::ip_blacklist_stats::IpBlacklistStats::new()),
            upgrade_registry: Arc::new(crate::admin::upgrade::UpgradeRegistry::new()),
            share_edit_events,
            env_path: std::env::temp_dir().join("tokenswitch-router-proxy-test.env"),
            settings_runtime: crate::admin::settings::SettingsRuntimeSnapshot::for_tests(),
            start_instant: Instant::now(),
            recovery: Default::default(),
            scheduling_overrides: crate::scheduling_signals::OverrideStore::new(),
            clock_health: crate::clock_health::ClockHealthService::new(config.clock_health.clone())
                .unwrap(),
            metrics,
            alerting,
            registration_admission: Arc::new(
                crate::registration_admission::RegistrationAdmissionLimiter::new(
                    crate::registration_admission::RegistrationAdmissionPolicy::default(),
                ),
            ),
            dashboard_cache: Arc::new(crate::server_state::DashboardSnapshotCache::new()),
            board_history: Arc::default(),
        }
    }

    #[tokio::test]
    async fn client_connection_checks_live_owner_and_limits_password_keys_to_the_share() {
        use crate::store::tests::{
            insert_setup_client_tunnel, insert_signed_installation, insert_test_login_challenge,
        };
        let config = proxy_test_config("client-connection");
        let proxy = Arc::new(ProxyRegistry::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let backend = tokio::spawn(async move {
            let app = axum::Router::new()
                .route(
                    "/web-api/context",
                    axum::routing::get(|headers: HeaderMap| async move {
                        assert!(
                            headers.contains_key(crate::ingress_context::INGRESS_SIGNATURE_HEADER)
                        );
                        let valid = bearer_token(&headers) == Some("a".repeat(96).as_str());
                        axum::Json(serde_json::json!({
                            "mode":"local-admin", "status":"authenticated", "localOwner":true,
                            "auth":{"authenticated":valid,"ownerEmail":"owner@example.com"},
                            "router":{"clientSubdomain":"figode"}
                        }))
                    }),
                )
                .route(
                    "/v1/responses",
                    axum::routing::post(|headers: HeaderMap| async move {
                        assert!(!headers.contains_key(header::AUTHORIZATION));
                        "Share reached"
                    }),
                );
            axum::serve(listener, app).await.unwrap();
        });
        proxy
            .set_route_with_kind(
                "figode".into(),
                addr.to_string(),
                RouteKind::ClientWeb,
                Some("inst".into()),
                None,
                None,
                None,
                false,
                -1,
                None,
            )
            .await;
        let state = proxy_test_state(&config, proxy);
        let store = &state.store;
        let owner = "owner@example.com";
        insert_signed_installation(store, "inst").await;
        insert_setup_client_tunnel(store, "inst", "figode").await;
        {
            let conn = store.conn.lock().await;
            conn.execute("UPDATE installations SET control_secret_b64='test-control-secret-at-least-thirty-two-bytes' WHERE id='inst'",[]).unwrap();
            conn.execute("INSERT INTO shares (share_id, capacity_pool_id, installation_id, share_name, owner_email,
                    subdomain, app_type, enabled_claude, enabled_codex, enabled_gemini,
                    token_limit, parallel_limit, tokens_used, requests_count, share_status, created_at, expires_at, updated_at)
                    VALUES ('s1','pool','inst','Share','owner@example.com','dev--figode','proxy',0,1,0,-1,-1,0,0,'active',
                    '2026-01-01T00:00:00Z','2099-12-31T23:59:59Z','2026-01-01T00:00:00Z')",[]).unwrap();
            conn.execute("INSERT INTO share_bindings (share_id,app_type,provider_id) VALUES ('s1','codex','provider')",[]).unwrap();
        }
        let key = store
            .legacy_api_token(owner)
            .await
            .unwrap()
            .api_token
            .unwrap();
        let other = store
            .legacy_api_token("other@example.com")
            .await
            .unwrap()
            .api_token
            .unwrap();
        let call = |bearer: &str, origin: &str, subdomain: &str| {
            let body = serde_json::json!({"action":"key","app":"codex","shareId":"s1","subdomain":subdomain});
            let request = Request::builder()
                .method("POST")
                .uri("/web-api/router/share-connection")
                .header("host", "figode.router.test")
                .header("origin", origin)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {bearer}"))
                .body(Body::from(body.to_string()))
                .unwrap();
            proxy_handler(
                State(state.clone()),
                ConnectInfo("127.0.0.1:3234".parse().unwrap()),
                request,
            )
        };
        let origin = "http://figode.router.test";
        let host = "dev--figode";
        assert_eq!(
            call(&other, origin, host).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(&key, "https://other.test", host).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(&key, origin, "old--figode").await.status(),
            StatusCode::FORBIDDEN
        );
        let read = |response: Response| async move {
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["cache-control"], "private, no-store");
            serde_json::from_slice::<serde_json::Value>(
                &axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap(),
            )
            .unwrap()
        };
        assert_eq!(
            call(&"b".repeat(96), origin, host).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let result = read(call(&"a".repeat(96), origin, host).await).await;
        assert_eq!(result["shareScoped"], true);
        let scoped = result["apiToken"].as_str().unwrap();
        assert!(scoped != key);
        assert!(
            store
                .resolve_user_api_token(scoped, "share:invoke")
                .await
                .unwrap()
                .is_none()
        );
        for (label, id) in [(host, "s1"), ("other--figode", "s2")] {
            state
                .proxy
                .set_route_with_kind(
                    label.into(),
                    addr.to_string(),
                    RouteKind::Share,
                    Some("inst".into()),
                    None,
                    Some(id.into()),
                    None,
                    false,
                    -1,
                    None,
                )
                .await;
        }
        let invoke = |label: &str, token: &str| {
            let request = Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("host", format!("{label}.router.test"))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(r#"{"model":"test","input":"hello"}"#))
                .unwrap();
            proxy_handler(
                State(state.clone()),
                ConnectInfo("127.0.0.1:3234".parse().unwrap()),
                request,
            )
        };
        let response = invoke(host, scoped).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap(),
            "Share reached"
        );
        assert_eq!(
            invoke("other--figode", scoped).await.status(),
            StatusCode::UNAUTHORIZED
        );
        // Delegation uses the same owner, ACL, route and billing path.
        let mut auth = HeaderMap::new();
        auth.insert(
            header::AUTHORIZATION,
            format!("Bearer {key}").parse().unwrap(),
        );
        let subject = store
            .resolve_user_api_token(&key, "share:invoke")
            .await
            .unwrap()
            .unwrap();
        let scope = || {
            serde_json::from_value(
                serde_json::json!({"model":"test","protocol":"responses","requests":2}),
            )
            .unwrap()
        };
        assert_eq!(
            diagnostic::issue_for(&state, "s1".into(), &auth, scope(), "")
                .await
                .unwrap_err(),
            StatusCode::FORBIDDEN
        );
        let lease = read(
            diagnostic::issue_for(&state, "s1".into(), &auth, scope(), &subject.user_id)
                .await
                .unwrap(),
        )
        .await;
        let delegated = lease["token"].as_str().unwrap();
        assert_eq!(
            invoke("other--figode", delegated).await.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(invoke(host, delegated).await.status(), StatusCode::OK);
        backend.abort();
        assert!(read(call(&key, origin, host).await).await["apiToken"] == key);
        insert_test_login_challenge(store, &config, owner, "inst", "234567", Utc::now()).await;
        let session = store
            .verify_client_web_email_code(
                &config,
                crate::models::ClientWebVerifyEmailCodeRequest {
                    email: owner.into(),
                    installation_id: "inst".into(),
                    code: "234567".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            read(call(&session.access_token, origin, host).await).await["apiToken"],
            scoped
        );
        store.reset_default_api_token(owner).await.unwrap();
        assert_eq!(
            invoke(host, delegated).await.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            invoke(host, scoped).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[tokio::test]
    async fn clients_home_http_keeps_router_share_and_client_web_hosts_separate() {
        let config = proxy_test_config("clients-home");
        let proxy = Arc::new(ProxyRegistry::default());
        proxy
            .set_route(
                "share-ui".into(),
                "127.0.0.1:9".into(),
                None,
                Some("share-ui-id".into()),
                Some("Share UI".into()),
                false,
                -1,
                None,
            )
            .await;
        proxy
            .set_route_with_kind(
                "client-ui".into(),
                "127.0.0.1:9".into(),
                RouteKind::ClientWeb,
                Some("client-installation".into()),
                None,
                None,
                None,
                false,
                -1,
                None,
            )
            .await;
        let state = proxy_test_state(&config, proxy);
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                crate::api::router(state).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let base = format!("http://{addr}");
        let router = client
            .get(format!("{base}/v1/ui/context"))
            .header("host", "router.test")
            .send()
            .await
            .unwrap();
        assert_eq!(router.status(), StatusCode::OK);
        assert_eq!(
            router.headers().get("cache-control").unwrap(),
            "private, no-store"
        );
        assert_eq!(
            router.json::<serde_json::Value>().await.unwrap()["mode"],
            "router"
        );
        let share = client
            .get(format!("{base}/v1/ui/context"))
            .header("host", "share-ui.router.test")
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(share["mode"], "share");
        assert_eq!(share["shareId"], "share-ui-id");
        assert_eq!(
            client
                .get(format!("{base}/v1/ui/context"))
                .header("host", "client-ui.router.test")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            client
                .get(format!("{base}/v1/ui/context"))
                .header("host", "unknown.test")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        let alias = client
            .get(format!("{base}/clients/?marketShare=s&seatId=p"))
            .header("host", "router.test")
            .send()
            .await
            .unwrap();
        assert_eq!(alias.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(
            alias.headers().get("location").unwrap(),
            "/?marketShare=s&seatId=p"
        );
        // A Share host's old path remains a Share proxy request, never a
        // Router alias; the disconnected fixture backend yields a proxy error.
        let share_alias = client
            .get(format!("{base}/clients/"))
            .header("host", "share-ui.router.test")
            .send()
            .await
            .unwrap();
        assert_ne!(share_alias.status(), StatusCode::PERMANENT_REDIRECT);
        server.abort();
        let _ = std::fs::remove_file(&config.database.path);
    }

    pub(crate) fn proxy_test_config(name: &str) -> Config {
        let data_dir = std::env::temp_dir();
        let db_path = data_dir.join(format!(
            "tokenswitch-router-proxy-{name}-{}.db",
            Uuid::new_v4()
        ));
        Config {
            api_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            ssh_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            tunnel_domain: "router.test".into(),
            ssh_public_addr: String::new(),
            ssh_transport: crate::config::SshTransportConfig::default(),
            http_max_connections: crate::config::DEFAULT_HTTP_MAX_CONNECTIONS,
            proxy_stream: crate::config::ProxyStreamConfig::default(),
            use_localhost: true,
            lease_ttl_secs: 60,
            data_dir,
            database: crate::config::DatabaseConfig::local(db_path),
            host_key_path: std::env::temp_dir().join(format!(
                "tokenswitch-router-proxy-{name}-{}.key",
                Uuid::new_v4()
            )),

            cleanup_interval_secs: 300,
            lease_retention_secs: 24 * 60 * 60,
            request_log_retention_days: 30,
            share_error_retention_days: crate::config::DEFAULT_SHARE_ERROR_RETENTION_DAYS,
            client_stale_secs: 60 * 60,
            client_installation_retention_secs: 6 * 60 * 60,
            paused_share_stale_secs: 60 * 60,
            resend_api_key: None,
            resend_from: None,
            resend_from_name: None,
            resend_reply_to: None,
            resend_webhook_secret: None,
            service_notice_limits: crate::config::ServiceNoticeLimits::default(),
            client_notifications: crate::config::ClientNotificationSettings::default(),
            telegram_bot: crate::config::TelegramBotSettings::default(),
            bark: crate::config::BarkSettings::default(),
            auth_code_ttl_secs: 600,
            auth_code_cooldown_secs: 60,
            auth_session_ttl_secs: 7 * 24 * 60 * 60,
            auth_refresh_ttl_secs: 30 * 24 * 60 * 60,
            auth_max_verify_attempts: 8,
            auth_email_hourly_limit: 10,
            auth_ip_hourly_limit: 30,
            auth_source_hourly_limit: 15,
            ip_blacklist: String::new(),
            free_share_ip_parallel_limit: 1,
            market_usd_cny_rate_micros: crate::market_common::DEFAULT_USD_CNY_RATE_MICROS,
            market_provider_recommendation_mode:
                crate::config::MarketProviderRecommendationMode::Shadow,
            verification_service_base_url: "https://tokenswitch.org".into(),
            verification_service_api_key: None,
            router_owner_email: None,
            admin_emails: HashSet::new(),
            footer_telegram_url: crate::config::DEFAULT_FOOTER_TELEGRAM_URL.to_string(),
            metrics: crate::config::MetricsConfig {
                enabled: false,
                db_path: std::env::temp_dir().join(format!(
                    "tokenswitch-router-proxy-{name}-{}-metrics.db",
                    Uuid::new_v4()
                )),
                retention_days: 7,
                sample_interval_secs: 5,
                alerting: crate::config::AlertingSettings::default(),
            },
            clock_health: crate::config::ClockHealthConfig::default(),
        }
    }

    #[tokio::test]
    async fn market_client_web_does_not_delegate_router_session() {
        let config = proxy_test_config("market-client-web-auth");
        let proxy = Arc::new(ProxyRegistry::default());
        let state = proxy_test_state(&config, proxy);
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[11_u8; 32]);
        let registered = state
            .store
            .register_installation(
                signed_registration_request(&signing_key, "nonce-market-client-web-auth"),
                crate::models::ClientMetadata {
                    ip: None,
                    country_code: None,
                },
            )
            .await
            .unwrap();
        let access_token = "router-session-for-market-client";
        let access_hash = base64::engine::general_purpose::STANDARD
            .encode(Sha256::digest(access_token.as_bytes()));
        let now = Utc::now();
        {
            let conn = state.store.conn.lock().await;
            conn.execute(
                "INSERT INTO users
                    (id, email_normalized, status, created_at, last_login_at)
                 VALUES ('router-user', 'owner@example.com', 'active', ?1, ?1)",
                crate::db::params![now.to_rfc3339()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO user_sessions
                    (id, user_id, auth_source_kind, auth_source_id,
                     access_token_hash, refresh_token_hash,
                     access_expires_at, refresh_expires_at, created_at, last_used_at)
                 VALUES ('router-session', 'router-user', 'client_installation', ?1,
                         ?2, 'refresh-hash',
                         ?3, ?4, ?5, ?5)",
                crate::db::params![
                    registered.installation_id,
                    access_hash,
                    (now + chrono::Duration::hours(1)).to_rfc3339(),
                    (now + chrono::Duration::days(1)).to_rfc3339(),
                    now.to_rfc3339(),
                ],
            )
            .unwrap();
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {access_token}")).unwrap(),
        );
        assert!(
            resolve_client_web_bearer(
                &state,
                &headers,
                "owner@example.com",
                "share:read",
                Some(&registered.installation_id),
            )
            .await
            .unwrap()
            .is_some()
        );
        {
            let conn = state.store.conn.lock().await;
            conn.execute(
                "INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,updated_at)
                 VALUES (?1,'seller','seller@example.test','listed',1,1,0,unixepoch())",
                crate::db::params![registered.installation_id],
            )
            .unwrap();
        }
        assert!(
            resolve_client_web_bearer(
                &state,
                &headers,
                "owner@example.com",
                "share:read",
                Some(&registered.installation_id),
            )
            .await
            .unwrap()
            .is_none()
        );
        assert!(is_client_web_terminal_request("/web-api/terminal", None));
        assert!(is_client_web_terminal_request(
            "/web-api/terminal/session",
            None
        ));
        assert!(is_client_web_terminal_request(
            "/",
            Some("view=terminal&embed=1")
        ));
        assert!(!is_client_web_terminal_request("/web-api/context", None));
        assert!(!is_client_web_terminal_request("/", Some("view=console")));

        let _ = std::fs::remove_file(&config.database.path);
    }

    async fn codex_image_share(config: &Config) -> (ServerState, tokio::net::TcpListener) {
        let proxy = Arc::new(ProxyRegistry::default());
        let state = proxy_test_state(config, proxy.clone());
        crate::store::tests::insert_signed_installation(&state.store, "inst").await;
        {
            let conn = state.store.conn.lock().await;
            conn.execute("UPDATE installations SET control_secret_b64='test-control-secret-at-least-thirty-two-bytes' WHERE id='inst'",[]).unwrap();
            conn.execute(r#"INSERT INTO shares (share_id, capacity_pool_id, installation_id, share_name, owner_email,
                subdomain, app_type, enabled_claude, enabled_codex, enabled_gemini, bindings_json, free_access,
                token_limit, parallel_limit, tokens_used, requests_count, share_status, created_at, expires_at, updated_at)
                VALUES ('s1','pool','inst','Share','owner@example.com','chat--fixture','proxy',0,1,0,'{"codex":"provider"}',0,
                -1,-1,0,0,'active','2026-01-01T00:00:00Z','2099-12-31T23:59:59Z','2026-01-01T00:00:00Z')"#,[]).unwrap();
            conn.execute("INSERT INTO share_bindings (share_id,app_type,provider_id) VALUES ('s1','codex','provider')",[]).unwrap();
        }
        let endpoint = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        proxy
            .set_route_with_kind(
                "chat--fixture".into(),
                endpoint.local_addr().unwrap().to_string(),
                RouteKind::Share,
                Some("inst".into()),
                None,
                Some("s1".into()),
                None,
                false,
                -1,
                None,
            )
            .await;
        (state, endpoint)
    }

    #[tokio::test]
    async fn codex_image_api_checks_share_access_for_generation_and_edits() {
        let config = proxy_test_config("share-images-api");
        let (state, endpoint) = codex_image_share(&config).await;
        let backend = tokio::spawn(async move {
            let app = axum::Router::new().route(
                "/v1/images/:action",
                axum::routing::post(|headers: HeaderMap, body: Bytes| async move {
                    assert!(!headers.contains_key(header::AUTHORIZATION));
                    assert!(headers.contains_key(crate::ingress_context::INGRESS_CONTEXT_HEADER));
                    assert_eq!(headers["x-tokenswitch-user-email"], "owner@example.com");
                    assert_eq!(headers["x-tokenswitch-share-id"], "s1");
                    body
                }),
            );
            axum::serve(endpoint, app).await.unwrap();
        });
        for (email, expected) in [
            ("other@example.com", StatusCode::FORBIDDEN),
            ("owner@example.com", StatusCode::OK),
        ] {
            let token = state
                .store
                .legacy_api_token(email)
                .await
                .unwrap()
                .api_token
                .unwrap();
            for (path, content_type, body) in [
                (
                    "/v1/images/generations",
                    "application/json",
                    r#"{"model":"gpt-image-2","prompt":"circle"}"#,
                ),
                (
                    "/v1/images/edits",
                    "multipart/form-data; boundary=fixture",
                    "--fixture\r\nContent-Disposition: form-data; name=\"image\"; filename=\"input.png\"\r\n\r\nimage-bytes\r\n--fixture--\r\n",
                ),
            ] {
                let request = Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("host", "chat--fixture.router.test")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, content_type)
                    .body(Body::from(body))
                    .unwrap();
                let response = proxy_handler(
                    State(state.clone()),
                    ConnectInfo("127.0.0.1:3234".parse().unwrap()),
                    request,
                )
                .await;
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap();
                assert_eq!(status, expected, "{path} {email} {bytes:?}");
                if expected == StatusCode::OK {
                    assert_eq!(bytes, body);
                }
            }
        }
        backend.abort();
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[tokio::test]
    async fn codex_image_download_uses_authenticated_signed_share_get() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = proxy_test_config("chat-image-download");
        config.api_addr = listener.local_addr().unwrap();
        let (state, endpoint) = codex_image_share(&config).await;
        let hits = Arc::new(AtomicUsize::new(0));
        let calls = hits.clone();
        let backend = tokio::spawn(async move {
            let app = axum::Router::new().route(
                "/v1/images/files/chat-req_test",
                axum::routing::get(move |headers: HeaderMap| async move {
                    calls.fetch_add(1, AtomicOrdering::SeqCst);
                    assert!(!headers.contains_key(header::AUTHORIZATION));
                    assert!(headers.contains_key(crate::ingress_context::INGRESS_CONTEXT_HEADER));
                    assert_eq!(headers["x-tokenswitch-user-email"], "owner@example.com");
                    assert_eq!(headers["x-tokenswitch-share-id"], "s1");
                    ([(header::CONTENT_TYPE, "image/png")], "fixture-image")
                }),
            );
            axum::serve(endpoint, app).await.unwrap();
        });
        let app =
            crate::api::router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for email in ["other@example.com", "owner@example.com"] {
            // Match the dashboard's session even in debug builds with dev auth.
            crate::store::tests::insert_test_login_challenge(
                &state.store,
                &config,
                email,
                "inst",
                "234567",
                Utc::now(),
            )
            .await;
            let session = state
                .store
                .verify_client_web_email_code(
                    &config,
                    crate::models::ClientWebVerifyEmailCodeRequest {
                        email: email.into(),
                        installation_id: "inst".into(),
                        code: "234567".into(),
                    },
                )
                .await
                .unwrap();
            let response = client
                .get(format!(
                    "http://{}/v1/shares/s1/chat-images/req_test",
                    config.api_addr
                ))
                .header("host", "router.test")
                .bearer_auth(session.access_token)
                .send()
                .await
                .unwrap();
            if email == "other@example.com" {
                assert_eq!(response.status(), StatusCode::NOT_FOUND);
                assert_eq!(hits.load(AtomicOrdering::SeqCst), 0);
                continue;
            }
            let status = response.status();
            let headers = response.headers().clone();
            let data = response.bytes().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{data:?}");
            assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
            assert_eq!(headers[header::CONTENT_TYPE], "image/png");
            assert_eq!(data, "fixture-image");
        }
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);
        server.abort();
        backend.abort();
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[test]
    fn image_generation_paths_infer_codex_app() {
        assert_eq!(
            infer_share_request_app("/v1/images/files/chat-req_test").as_deref(),
            Some("codex")
        );
        assert_eq!(
            infer_share_request_app("/v1/images/generations").as_deref(),
            Some("codex")
        );
        assert_eq!(
            infer_share_request_app("/images/generations").as_deref(),
            Some("codex")
        );
        for path in ["/v1/images/edits", "/images/edits?mask=true"] {
            assert_eq!(infer_share_request_app(path).as_deref(), Some("codex"));
            assert!(!is_text_metric_request(&axum::http::Method::POST, path));
        }
        assert_eq!(infer_share_request_app("/v1/images/edits/extra"), None);
    }

    #[tokio::test]
    async fn typed_ingress_rejections_are_mapped_without_leaking_internal_headers() {
        let config = proxy_test_config("typed-ingress-rejection");
        let proxy = Arc::new(ProxyRegistry::default());
        proxy
            .set_route_with_kind(
                "share-a".into(),
                "127.0.0.1:1".into(),
                RouteKind::Share,
                Some("inst-a".into()),
                None,
                Some("share-a".into()),
                Some("Share A".into()),
                false,
                -1,
                None,
            )
            .await;
        let route = proxy.route_by_share_id("share-a").await.unwrap();
        let state = proxy_test_state(&config, proxy);

        let mut headers = HeaderMap::new();
        headers.insert(
            crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER,
            HeaderValue::from_static("expired"),
        );
        headers.insert(
            crate::ingress_context::INTERNAL_INGRESS_AGE_MS_HEADER,
            HeaderValue::from_static("31001"),
        );
        headers.insert(
            crate::ingress_context::INTERNAL_INGRESS_SERVER_TIME_MS_HEADER,
            HeaderValue::from_static("1750000000000"),
        );
        let response = ingress_rejection_response(
            &state,
            StatusCode::UNAUTHORIZED,
            &headers,
            &route,
            "/web-api/auth/methods",
            None,
        )
        .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(header::RETRY_AFTER),
            Some(&HeaderValue::from_static("5"))
        );
        assert!(
            response
                .headers()
                .get(crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER)
                .is_none()
        );
        assert_eq!(state.clock_health.snapshot().await.ingress_expired_total, 1);

        headers.insert(
            crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER,
            HeaderValue::from_static("invalid_signature"),
        );
        let response = ingress_rejection_response(
            &state,
            StatusCode::UNAUTHORIZED,
            &headers,
            &route,
            "/web-api/auth/methods",
            None,
        )
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(
            state
                .clock_health
                .snapshot()
                .await
                .ingress_contract_error_total,
            1
        );

        assert!(
            ingress_rejection_response(
                &state,
                StatusCode::UNAUTHORIZED,
                &HeaderMap::new(),
                &route,
                "/web-api/auth/methods",
                None,
            )
            .is_none()
        );
        assert!(is_internal_upstream_response_header(
            "x-tokenswitch-internal-anything"
        ));
        assert!(!is_internal_upstream_response_header(
            "x-application-header"
        ));
        headers.insert(OPENAI_PERSISTENT_HEADER, HeaderValue::from_static("1"));
        headers.insert("x-application-header", HeaderValue::from_static("kept"));
        headers.insert(
            header::CONNECTION,
            HeaderValue::from_static("x-private-hop, x-second-hop"),
        );
        headers.insert("x-private-hop", HeaderValue::from_static("removed"));
        headers.insert("x-second-hop", HeaderValue::from_static("removed"));
        let mut copied = HeaderMap::new();
        copy_upstream_response_headers(&headers, &mut copied);
        assert_eq!(
            copied.get("x-application-header"),
            Some(&HeaderValue::from_static("kept"))
        );
        assert!(
            copied
                .get(crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER)
                .is_none()
        );
        assert!(copied.get(OPENAI_PERSISTENT_HEADER).is_none());
        assert!(copied.get("x-private-hop").is_none());
        assert!(copied.get("x-second-hop").is_none());
        assert_eq!(
            connection_listed_header_names(&headers),
            HashSet::from(["x-private-hop".to_string(), "x-second-hop".to_string()])
        );

        let _ = std::fs::remove_file(&config.database.path);
    }

    #[test]
    fn request_app_is_inferred_only_from_protocol_path() {
        for path in [
            "/v1/messages",
            "/anthropic/v1/messages",
            "/claude/v1/messages",
        ] {
            assert_eq!(infer_share_request_app(path).as_deref(), Some("claude"));
        }
        for path in [
            "/v1/chat/completions",
            "/v1/v1/chat/completions",
            "/chat/completions",
            "/v1/completions",
            "/v1/responses",
            "/responses",
            "/codex/v1/responses",
            "/openai/v1/responses",
            "/backend-api/codex/responses",
        ] {
            assert_eq!(infer_share_request_app(path).as_deref(), Some("codex"));
        }
        for path in [
            "/v1beta/models/gemini-2.5-flash:generateContent",
            "/gemini/v1beta/models/gemini-2.5-flash:streamGenerateContent",
            "/v1/models/gemini-2.5-flash:generateContent",
        ] {
            assert_eq!(infer_share_request_app(path).as_deref(), Some("gemini"));
        }
        assert_eq!(infer_share_request_app("/v1/models").as_deref(), None);
    }

    #[test]
    fn unified_user_api_host_matching_is_exact() {
        assert!(is_user_model_api_host("api.example.com", "example.com"));
        assert!(is_user_model_api_host(
            "api.example.com:8787",
            "example.com:8787"
        ));
        assert!(!is_user_model_api_host("share.example.com", "example.com"));
        assert!(!is_user_model_api_host(
            "api.example.com:8788",
            "example.com:8787"
        ));
        assert!(!is_user_model_api_host(
            "api.example.com.evil.test",
            "example.com"
        ));
        assert!(!is_user_model_api_host(
            "nested.api.example.com",
            "example.com"
        ));
    }

    #[tokio::test]
    async fn unified_model_catalog_forwards_only_for_a_pure_passthrough_app() {
        use crate::models::UserModelRouteInput;

        let config = proxy_test_config("unified-passthrough-catalog");
        let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
        {
            let conn = state.store.conn.lock().await;
            conn.execute(
                "INSERT INTO shares (
                    share_id, capacity_pool_id, installation_id, share_name, owner_email,
                    subdomain, app_type, enabled_claude, enabled_codex, enabled_gemini,
                    token_limit, parallel_limit, tokens_used, requests_count, share_status,
                    created_at, expires_at, updated_at
                 ) VALUES (
                    'share-pt', 'pool-pt', 'installation-pt', 'Passthrough Share',
                    'owner@example.com', 'pt-wild', 'proxy', 1, 1, 1,
                    -1, -1, 0, 0, 'active',
                    '2026-01-01T00:00:00Z', '2099-12-31T23:59:59Z', '2026-01-01T00:00:00Z'
                 )",
                [],
            )
            .expect("insert passthrough share");
            conn.execute(
                "INSERT INTO share_bindings (share_id, app_type, provider_id)
                 VALUES ('share-pt', 'codex', 'provider-test')",
                [],
            )
            .expect("bind codex on the passthrough share");
        }
        let token = state
            .store
            .legacy_api_token("owner@example.com")
            .await
            .expect("issue api token")
            .api_token
            .expect("default api token plaintext");
        let active_subdomains = HashSet::from(["pt-wild".to_string()]);
        let catalog_request = |path: &str| {
            Request::builder()
                .method("GET")
                .uri(path)
                .header("host", format!("api.{}", config.tunnel_domain))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("build catalog request")
        };
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345);

        // A lone wildcard makes this entry point a pure forwarding layer, so the
        // catalog request is handed to `proxy_handler` like any inference call.
        // The tunnel is not registered here, so it ends in the routing layer's own
        // error — which is exactly what a direct connection to that Share would
        // return, and proves the request was forwarded rather than synthesised.
        state
            .store
            .replace_user_model_routing(
                &config,
                "owner@example.com",
                0,
                vec![UserModelRouteInput {
                    strategy: Default::default(),
                    app_type: "codex".into(),
                    requested_model: "*".into(),
                    target_share_id: "share-pt".into(),
                    candidates: Vec::new(),
                }],
                &active_subdomains,
            )
            .await
            .expect("save wildcard-only routing");
        for path in ["/v1/models", "/v1/models?client_version=0.175.0"] {
            let response = user_model_proxy_handler(
                State(state.clone()),
                ConnectInfo(peer),
                catalog_request(path),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .expect("read forwarded catalog response");
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap()["code"],
                "share_address_unknown"
            );
        }

        // Add one exact route and no single upstream speaks for this entry point
        // any more: the very same request is now answered from the synthesised
        // list instead of being forwarded.
        state
            .store
            .replace_user_model_routing(
                &config,
                "owner@example.com",
                1,
                vec![
                    UserModelRouteInput {
                        strategy: Default::default(),
                        app_type: "codex".into(),
                        requested_model: "*".into(),
                        target_share_id: "share-pt".into(),
                        candidates: Vec::new(),
                    },
                    UserModelRouteInput {
                        strategy: Default::default(),
                        app_type: "codex".into(),
                        requested_model: "gpt-5.6-sol".into(),
                        target_share_id: "share-pt".into(),
                        candidates: Vec::new(),
                    },
                ],
                &active_subdomains,
            )
            .await
            .expect("save mixed routing");
        let response = user_model_proxy_handler(
            State(state.clone()),
            ConnectInfo(peer),
            catalog_request("/v1/models"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("read synthesised catalog response");
        let payload: Value = serde_json::from_slice(&body).expect("parse synthesised catalog");
        assert_eq!(payload["object"], "list");
        assert_eq!(payload["data"][0]["id"], "gpt-5.6-sol");
        assert_eq!(payload["data"].as_array().map(|rows| rows.len()), Some(1));
        let response = user_model_proxy_handler(
            State(state),
            ConnectInfo(peer),
            catalog_request("/v1/models?client_version=0.175.0"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let manifest: Value = serde_json::from_slice(&body).unwrap();
        assert!(manifest.get("data").is_none());
        assert_eq!(manifest["models"][0]["slug"], "gpt-5.6-sol");
        assert_eq!(manifest["models"][0]["shell_type"], "shell_command");
        // Nothing is known about this model yet, so images stay usable.
        assert_eq!(
            manifest["models"][0]["input_modalities"],
            serde_json::json!(["text", "image"])
        );
        assert!(manifest["models"][0].get("use_responses_lite").is_none());
        assert_eq!(manifest["models"][0]["supported_in_api"], true);
        assert_eq!(
            manifest["models"].as_array().map(|rows| rows.len()),
            Some(1)
        );
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[tokio::test]
    async fn unified_model_catalog_without_any_route_says_not_configured() {
        let config = proxy_test_config("unified-catalog-no-route");
        let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
        let token = state
            .store
            .legacy_api_token("grantee@example.com")
            .await
            .expect("issue api token")
            .api_token
            .expect("default api token plaintext");
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345);

        // A user with Share grants but no model route has nothing routable on the
        // unified host. The catalog must say so, not answer an empty 200 list
        // that a CLI can only report as "no models are available".
        for (path, anthropic, app) in [
            ("/v1/models", false, "codex"),
            ("/v1/models?client_version=0.177.3", false, "codex"),
            ("/v1/models", true, "claude"),
            ("/v1beta/models", false, "gemini"),
        ] {
            let mut request = Request::builder()
                .method("GET")
                .uri(path)
                .header("host", format!("api.{}", config.tunnel_domain))
                .header("authorization", format!("Bearer {token}"));
            if anthropic {
                request = request.header("anthropic-version", "2023-06-01");
            }
            let response = user_model_proxy_handler(
                State(state.clone()),
                ConnectInfo(peer),
                request.body(Body::empty()).expect("build catalog request"),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
                .await
                .expect("read catalog error");
            let payload: Value = serde_json::from_slice(&body).expect("parse catalog error");
            assert_eq!(payload["code"], "user_model_route_not_configured", "{path}");
            assert!(payload["message"].as_str().unwrap().contains("没有可用"));
            assert_eq!(
                payload["details"]["url"],
                format!("{}/share-market/", config.web_origin())
            );
            assert!(payload["details"].get("eligibleShares").is_none());
            assert_eq!(payload["details"]["appType"], app, "{path}");
            assert!(payload["details"].get("requestedModel").is_none(), "{path}");
        }
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[test]
    fn unified_user_api_extracts_exact_json_and_gemini_path_models() {
        assert_eq!(
            extract_user_model_request_model(
                "codex",
                "/v1/responses",
                br#"{"model":" GPT-5.6 ","input":"hello"}"#,
            )
            .as_deref(),
            Some("GPT-5.6")
        );
        assert_eq!(
            extract_user_model_request_model(
                "claude",
                "/v1/messages",
                br#"{"model":"claude-sonnet","messages":[]}"#,
            )
            .as_deref(),
            Some("claude-sonnet")
        );
        assert_eq!(
            extract_user_model_request_model(
                "gemini",
                "/v1beta/models/gemini-3-pro:streamGenerateContent",
                b"{}",
            )
            .as_deref(),
            Some("gemini-3-pro")
        );
        assert_eq!(
            extract_user_model_request_model(
                "gemini",
                "/v1beta/models/publishers%2Fgoogle%2Fgemini%3Apro%3Fx:generateContent",
                b"{}",
            )
            .as_deref(),
            Some("publishers/google/gemini:pro?x")
        );
        assert!(
            extract_user_model_request_model("codex", "/v1/responses", br#"{"model":"   "}"#,)
                .is_none()
        );
        assert!(
            extract_user_model_request_model("codex", "/v1/responses", br#"{"model":42}"#,)
                .is_none()
        );
        assert!(
            extract_user_model_request_model("gemini", "/v1beta/models/:generateContent", b"{}",)
                .is_none()
        );
        assert!(
            extract_user_model_request_model(
                "gemini",
                "/v1beta/models/%FF:generateContent",
                b"{}",
            )
            .is_none()
        );
    }

    #[test]
    fn unified_user_api_accepts_only_explicit_inference_paths() {
        for (path, expected) in [
            ("/v1/messages", "claude"),
            ("/v1/messages/count_tokens", "claude"),
            ("/v1/responses", "codex"),
            ("/v1/chat/completions", "codex"),
            ("/v1/images/generations", "codex"),
            (
                "/v1beta/models/gemini-3-pro:streamGenerateContent",
                "gemini",
            ),
            ("/gemini/v1beta/models/gemini-3-pro:countTokens", "gemini"),
            ("/v1/models/text-embedding-004:embedContent", "gemini"),
        ] {
            assert_eq!(
                infer_user_model_request_app(path).as_deref(),
                Some(expected),
                "explicit inference path must stay available: {path}"
            );
        }
        for path in [
            "/v1/responses-anything",
            "/v1/messages-batch",
            "/v1/completions",
            "/v1/embeddings",
            "/v1/messages/count_tokens/extra",
            "/v1/embeddings/batch",
            "/v1/audio/transcriptions",
            "/v1/moderations",
            "/v1/chat/internal",
            "/v1beta/admin",
            "/v1beta/models/gemini-3-pro:unknownAction",
            "/anthropic/v1/messages",
            "/share-api/context",
        ] {
            assert_eq!(
                infer_user_model_request_app(path),
                None,
                "non-inference path must stay isolated: {path}"
            );
        }
    }

    #[test]
    fn unsupported_gateway_paths_keep_share_cors_and_inference_checks() {
        use axum::http::Method;
        for path in ["/v1/completions", "/v1/embeddings"] {
            assert!(is_inference(&Method::POST, path));
            assert!(is_browser_share_model_api_path(&Method::POST, path));
            assert!(is_browser_share_model_api_path(&Method::OPTIONS, path));
        }
    }

    #[test]
    fn unified_model_lists_select_protocol_without_exposing_other_paths() {
        let mut anthropic = HeaderMap::new();
        anthropic.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        assert_eq!(
            unified_model_list_app("/v1/models", &anthropic),
            Some("claude")
        );
        assert_eq!(
            unified_model_list_app("/v1/models/", &HeaderMap::new()),
            Some("codex")
        );
        assert_eq!(
            unified_model_list_app("/v1/models?app=gemini", &anthropic),
            Some("gemini")
        );
        assert_eq!(
            unified_model_list_app("/v1beta/models", &HeaderMap::new()),
            Some("gemini")
        );
        assert_eq!(
            unified_model_list_app("/v1/me/model-routing", &HeaderMap::new()),
            None
        );
        assert_eq!(
            infer_share_request_app_with_headers("/v1/models", &anthropic).as_deref(),
            Some("claude")
        );
        assert_eq!(
            infer_share_request_app_with_headers("/v1/models", &HeaderMap::new()).as_deref(),
            Some("codex")
        );
        assert_eq!(
            infer_share_request_app_with_headers("/v1beta/models", &HeaderMap::new()).as_deref(),
            Some("gemini")
        );
        assert!(!is_text_metric_request(
            &axum::http::Method::GET,
            "/v1/models"
        ));
        assert!(!is_text_metric_request(
            &axum::http::Method::POST,
            "/v1/images/generations"
        ));
        assert!(!is_text_metric_request(
            &axum::http::Method::POST,
            "/v1/messages/count_tokens"
        ));
        assert!(is_text_metric_request(
            &axum::http::Method::POST,
            "/v1/responses"
        ));
        assert!(is_llm_inference_request(
            &axum::http::Method::POST,
            "/v1/messages"
        ));
        assert!(is_llm_inference_request(
            &axum::http::Method::POST,
            "/v1beta/models/gemini-2.5-pro:generateContent"
        ));
        assert!(!is_llm_inference_request(
            &axum::http::Method::GET,
            "/v1/models"
        ));
        assert!(!is_llm_inference_request(
            &axum::http::Method::POST,
            "/_share-router/request-logs"
        ));
    }

    #[tokio::test]
    async fn unified_model_lists_use_provider_native_envelopes() {
        async fn response_json(response: Response) -> Value {
            let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .expect("read model list response");
            serde_json::from_slice(&body).expect("parse model list response")
        }

        let h = HeaderMap::new();
        let claude = response_json(
            ModelList::parse("/v1/models", &h)
                .unwrap()
                .with_apps(&["claude"], true)
                .names(vec!["claude-sonnet".to_string()], &h),
        )
        .await;
        assert_eq!(claude["data"][0]["type"], "model");
        assert_eq!(claude["data"][0]["display_name"], "claude-sonnet");
        assert_eq!(claude["has_more"], false);
        assert_eq!(claude["first_id"], "claude-sonnet");
        assert_eq!(claude["object"], "list");

        let codex = response_json(
            ModelList::parse("/v1/models", &h)
                .unwrap()
                .names(vec!["gpt-5.6".to_string()], &h),
        )
        .await;
        assert_eq!(codex["object"], "list");
        assert_eq!(codex["data"][0]["object"], "model");
        assert_eq!(
            codex["data"][0]["owned_by"],
            "openai-via-tokenswitch-router"
        );
        assert!(codex.get("has_more").is_none());

        let gemini = response_json(ModelList::parse("/v1beta/models", &h).unwrap().gemini(
            BTreeMap::from([(
                "text-embedding-004".into(),
                std::collections::BTreeSet::from(["embedContent".into()]),
            )]),
            &h,
        ))
        .await;
        assert_eq!(gemini["models"][0]["name"], "models/text-embedding-004");
        assert!(
            gemini["models"][0]["supportedGenerationMethods"]
                .as_array()
                .is_some_and(|methods| methods.iter().any(|method| method == "embedContent"))
        );
    }

    #[test]
    fn unified_api_cors_is_consistent_for_preflight_and_actual_responses() {
        let mut request_headers = HeaderMap::new();
        request_headers.insert(
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            HeaderValue::from_static("authorization, x-stainless-lang"),
        );
        let preflight = with_unified_api_cors(unified_api_preflight_response(&request_headers));
        assert_eq!(
            preflight.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&HeaderValue::from_static("*"))
        );
        assert_eq!(
            preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_HEADERS),
            Some(&HeaderValue::from_static("authorization, x-stainless-lang"))
        );

        let mut actual = unified_api_error_response(
            StatusCode::NOT_FOUND,
            "user_model_route_not_configured",
            "not configured",
            serde_json::json!({}),
        );
        actual.headers_mut().insert(
            header::SET_COOKIE,
            HeaderValue::from_static("should-not-cross=1"),
        );
        actual.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        let actual = with_unified_api_cors(actual);
        assert_eq!(
            actual.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&HeaderValue::from_static("*"))
        );
        assert!(
            actual
                .headers()
                .contains_key(header::ACCESS_CONTROL_EXPOSE_HEADERS)
        );
        assert_eq!(
            actual.headers().get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("no-store"))
        );
        assert!(!actual.headers().contains_key(header::SET_COOKIE));
        assert!(
            !actual
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
        );
    }

    #[test]
    fn browser_share_cors_only_covers_public_model_api_methods_and_paths() {
        use axum::http::Method;
        for path in [
            "/v1/chat/completions",
            "/v1/responses",
            "/v1/messages",
            "/v1/messages/count_tokens",
            "/v1/embeddings",
            "/v1beta/models/test:generateContent",
        ] {
            assert!(is_browser_share_model_api_path(&Method::POST, path));
            assert!(is_browser_share_model_api_path(&Method::OPTIONS, path));
            assert!(!is_browser_share_model_api_path(&Method::DELETE, path));
            assert!(!is_browser_share_model_api_path(&Method::GET, path));
        }
        for path in ["/v1/models", "/v1beta/models", "/gemini/v1beta/models"] {
            assert!(is_browser_share_model_api_path(&Method::GET, path));
            assert!(is_browser_share_model_api_path(&Method::OPTIONS, path));
            assert!(!is_browser_share_model_api_path(&Method::POST, path));
        }
        for path in [
            "/",
            "/_ctl/state",
            "/_share-router/health",
            "/web-api/invoke/test",
            "/v1/auth/session/me",
            "/v1/admin/settings",
            "/v1/me/api-token",
            "/v1/chat/completions/other",
            "/v1beta/models/test:unknownAction",
        ] {
            for method in [Method::GET, Method::POST, Method::OPTIONS] {
                assert!(
                    !is_browser_share_model_api_path(&method, path),
                    "{method} {path}"
                );
            }
        }
    }

    #[test]
    fn browser_share_cors_preserves_success_and_error_statuses_without_cookies() {
        for status in [
            StatusCode::OK,
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::SERVICE_UNAVAILABLE,
        ] {
            let mut response = simple_response(status, "fixture response");
            response.headers_mut().insert(
                header::SET_COOKIE,
                HeaderValue::from_static("fixture=private"),
            );
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
            let response = with_unified_api_cors(response);
            assert_eq!(response.status(), status);
            assert_eq!(
                response
                    .headers()
                    .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                    .unwrap(),
                "*"
            );
            assert_eq!(
                response.headers().get(header::CACHE_CONTROL).unwrap(),
                "no-store"
            );
            assert_eq!(response.headers().get(header::RETRY_AFTER).unwrap(), "30");
            assert!(!response.headers().contains_key(header::SET_COOKIE));
            assert!(
                !response
                    .headers()
                    .contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            );
        }
    }

    #[tokio::test]
    async fn browser_share_cors_preflight_never_authenticates_or_calls_upstream_and_actual_acl_stays_enforced()
     {
        let config = proxy_test_config("browser-share-cors");
        let hits = Arc::new(AtomicUsize::new(0));
        let backend_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let backend_addr = backend_listener.local_addr().unwrap();
        let backend_app = axum::Router::new()
            .fallback(any(|State(hits): State<Arc<AtomicUsize>>| async move {
                hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }))
            .with_state(hits.clone());
        let backend_server = tokio::spawn(async move {
            axum::serve(backend_listener, backend_app).await.unwrap();
        });
        let proxy = Arc::new(ProxyRegistry::default());
        proxy
            .set_route(
                "cors-share".into(),
                backend_addr.to_string(),
                None,
                Some("cors-share".into()),
                None,
                false,
                -1,
                None,
            )
            .await;
        proxy
            .set_route(
                "cors-client".into(),
                backend_addr.to_string(),
                None,
                None,
                None,
                false,
                -1,
                None,
            )
            .await;
        let state = proxy_test_state(&config, proxy.clone());
        {
            let conn = state.store.conn.lock().await;
            // Session-authenticated control requests must work with the debug
            // login shortcut both enabled and disabled.
            conn.execute("INSERT INTO auth_devices(id,public_key,kind,platform,app_version,status,created_at,last_seen_at)
                VALUES('test-login','fixture','browser','test','test','active','2020-01-01','2020-01-01')",[]).unwrap();
            for user in ["owner", "outsider"] {
                let session = crate::market_finance_auth::test_session(&conn, user);
                let hash = base64::engine::general_purpose::STANDARD
                    .encode(Sha256::digest(format!("session-token-{user}")));
                conn.execute(
                    "UPDATE user_sessions SET access_token_hash=?2 WHERE id=?1",
                    crate::db::params![session.session_id, hash],
                )
                .unwrap();
            }
            for (id, subdomain) in [
                ("cors-share", "cors-share"),
                ("offline-share", "offline-share"),
            ] {
                conn.execute(
                    "INSERT INTO shares (share_id, capacity_pool_id, installation_id, share_name,
                     subdomain, owner_email, app_type, enabled_codex, token_limit, parallel_limit,
                     tokens_used, requests_count, share_status, created_at, expires_at, updated_at)
                     VALUES (?1, ?1, 'fixture-installation', 'CORS fixture', ?2, 'owner@example.test',
                     'codex', 1, -1, -1, 0, 0, 'active', '2026-01-01T00:00:00Z',
                     '2099-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                    crate::db::params![id, subdomain],
                ).unwrap();
            }
            conn.execute("INSERT INTO share_bindings (share_id, app_type, provider_id) VALUES ('cors-share', 'codex', 'fixture-provider')", []).unwrap();
        }
        let outsider_key = state
            .store
            .legacy_api_token("outsider@example.test")
            .await
            .unwrap()
            .api_token
            .unwrap();
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let router_state = state.clone();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                crate::api::router(router_state)
                    .into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::new();
        let url = format!("http://{address}/v1/chat/completions");
        for _ in 0..12 {
            let preflight = client
                .request(reqwest::Method::OPTIONS, &url)
                .header("host", "cors-share.router.test")
                .header("origin", "https://llm-api-test.xiecq.top")
                .header("access-control-request-method", "POST")
                .header(
                    "access-control-request-headers",
                    "authorization, content-type",
                )
                .send()
                .await
                .unwrap();
            assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
            assert_eq!(
                preflight
                    .headers()
                    .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                    .unwrap(),
                "*"
            );
            assert_eq!(
                preflight
                    .headers()
                    .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
                    .unwrap(),
                "authorization, content-type"
            );
            assert!(
                !preflight
                    .headers()
                    .contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            );
        }
        assert_eq!(
            proxy
                .route_by_share_id("cors-share")
                .await
                .unwrap()
                .transport
                .inflight
                .load(Ordering::SeqCst),
            0
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        for (key, expected, reason) in [
            (None, StatusCode::UNAUTHORIZED, "missing-router-api-token"),
            (
                Some("ccrt_invalid-fixture"),
                StatusCode::UNAUTHORIZED,
                "invalid-router-api-token",
            ),
            (
                Some(outsider_key.as_str()),
                StatusCode::FORBIDDEN,
                "share-not-authorized-for-user",
            ),
        ] {
            let mut request = client
                .post(&url)
                .header("host", "cors-share.router.test")
                .header("origin", "https://llm-api-test.xiecq.top")
                .json(&serde_json::json!({"model":"fixture-model","messages":[]}));
            if let Some(key) = key {
                request = request.bearer_auth(key);
            }
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), expected);
            assert_eq!(
                response
                    .headers()
                    .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                    .unwrap(),
                "*"
            );
            assert_eq!(response.headers()["x-share-router-error-reason"], reason);
            if expected == StatusCode::FORBIDDEN {
                let json: Value = response.json().await.unwrap();
                assert_eq!(json["error"]["code"], "share_not_purchased");
            } else {
                let json: Value = response.json().await.unwrap();
                assert_eq!(json["error"]["type"], "authentication_error");
            }
        }
        for host in [
            "cors-client.router.test",
            "unknown.router.test",
            "router.test",
            "cors-share.router.test.evil.test",
        ] {
            let response = client
                .request(reqwest::Method::OPTIONS, &url)
                .header("host", host)
                .send()
                .await
                .unwrap();
            assert_ne!(response.status(), StatusCode::NO_CONTENT, "{host}");
            assert!(
                !response
                    .headers()
                    .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
                "{host}"
            );
        }
        for path in [
            "/_ctl/state",
            "/_share-router/health",
            "/v1/auth/session/me",
            "/v1/admin/settings",
            "/web-api/context",
        ] {
            let response = client
                .request(reqwest::Method::OPTIONS, format!("http://{address}{path}"))
                .header("host", "cors-share.router.test")
                .send()
                .await
                .unwrap();
            assert_ne!(response.status(), StatusCode::NO_CONTENT, "{path}");
            assert!(
                !response
                    .headers()
                    .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
                "{path}"
            );
        }
        let offline_preflight = client
            .request(reqwest::Method::OPTIONS, &url)
            .header("host", "offline-share.router.test")
            .send()
            .await
            .unwrap();
        assert_eq!(offline_preflight.status(), StatusCode::NO_CONTENT);
        let offline = client
            .post(&url)
            .header("host", "offline-share.router.test")
            .send()
            .await
            .unwrap();
        // Offline or not, a Share asks for a key first.
        assert_eq!(offline.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            offline
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "*"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        // The public endpoint discloses only active blocks. A valid token cannot
        // bypass the restriction via the direct host or the dashboard probe.
        state
            .store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE shares SET free_access=1 WHERE share_id='cors-share'",
                [],
            )
            .unwrap();
        let protection = format!("http://{address}/v1/shares/cors-share/protection");
        let manage = format!("{protection}/manage");
        let action = serde_json::json!({"action":"block","email":"outsider@example.test","note":"owner only"});
        let refused = client
            .post(&manage)
            .header("host", "router.test")
            .bearer_auth("session-token-outsider")
            .json(&action)
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        let added = client
            .post(&manage)
            .header("host", "router.test")
            .bearer_auth("session-token-owner")
            .json(&action)
            .send()
            .await
            .unwrap();
        assert_eq!(added.status(), StatusCode::OK, "{:?}", added.text().await);
        let public = client
            .get(&protection)
            .header("host", "router.test")
            .send()
            .await
            .unwrap();
        assert_eq!(public.status(), StatusCode::OK);
        let body = public.json::<serde_json::Value>().await.unwrap();
        assert_eq!(body["blocks"][0]["email"], "outsider@example.test");
        assert!(!body.to_string().contains("owner only"));
        let invoke = client
            .post(&url)
            .header("host", "cors-share.router.test")
            .bearer_auth(&outsider_key)
            .json(&serde_json::json!({"model":"fixture-model","messages":[]}))
            .send()
            .await
            .unwrap();
        assert_eq!(invoke.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            invoke.headers()["x-tokenswitch-error-code"],
            "share_user_blacklisted"
        );
        let probe = client
            .post(format!(
                "http://{address}/v1/shares/cors-share/test-connection"
            ))
            .header("host", "router.test")
            .bearer_auth("session-token-outsider")
            .json(&serde_json::json!({"app":"codex"}))
            .send()
            .await
            .unwrap();
        assert_eq!(probe.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            probe.json::<serde_json::Value>().await.unwrap()["code"],
            "share_user_blacklisted"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        state.dynamic.write().await.security.ip_blacklist =
            crate::dynamic_settings::parse_ip_blacklist("127.0.0.1");
        let blocked = client
            .post(&url)
            .header("host", "cors-share.router.test")
            .send()
            .await
            .unwrap();
        assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            blocked
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "*"
        );
        assert_eq!(blocked.text().await.unwrap(), "IP blacklisted");
        server.abort();
        backend_server.abort();
        let _ = std::fs::remove_file(&config.database.path);
    }

    #[test]
    fn image_generation_stream_detection_is_strict() {
        assert!(is_image_generation_submit_path("/v1/images/generations"));
        assert!(is_image_generation_submit_path("/images/generations"));
        assert!(!is_image_generation_submit_path(
            "/v1/images/generations/async"
        ));
        assert!(image_generation_request_wants_stream(
            br#"{"stream":true,"prompt":"draw"}"#
        ));
        assert!(!image_generation_request_wants_stream(
            br#"{"stream":false,"prompt":"draw"}"#
        ));
        assert!(!image_generation_request_wants_stream(b"not json"));
    }

    #[test]
    fn logging_masks_only_values_and_leaves_the_wire_and_signature_target_intact() {
        for (raw, masked) in [
            ("/v1/messages", "/v1/messages"),
            ("/v1/models?", "/v1/models?"),
            ("/x?key=&flag&key=a=b", "/x?key=_&flag&key=_"),
            (
                "/v1beta/models/x:generateContent?key=secret&alt=sse",
                "/v1beta/models/x:generateContent?key=_&alt=_",
            ),
            ("/m%2Fn?%6bey=a%26b%3Dc&x=1+2", "/m%2Fn?%6bey=_&x=_"),
        ] {
            let uri: axum::http::Uri = raw.parse().unwrap();
            let path = uri.path_and_query().unwrap().as_str();
            assert_eq!(log_path(path), masked);
            assert_eq!(path, raw);
            let builder = reqwest::Client::new().get(format!("http://localhost{path}"));
            assert_eq!(outbound_request_path_and_query(&builder).unwrap(), raw);
            assert_eq!(
                builder.build().unwrap().url().as_str(),
                format!("http://localhost{raw}")
            );
        }
    }

    #[test]
    fn only_successful_internal_reads_are_quiet() {
        use axum::http::Method;
        let internal = is_internal_share_router_path("/_share-router/request-logs");
        assert!(quiet_internal_read(
            internal,
            &Method::GET,
            StatusCode::NO_CONTENT
        ));
        assert!(!quiet_internal_read(
            internal,
            &Method::GET,
            StatusCode::FOUND
        ));
        assert!(!quiet_internal_read(
            internal,
            &Method::GET,
            StatusCode::BAD_GATEWAY
        ));
        assert!(!quiet_internal_read(false, &Method::GET, StatusCode::OK));
        assert!(!quiet_internal_read(
            internal,
            &Method::POST,
            StatusCode::OK
        ));
    }

    #[test]
    fn ingress_binding_uses_the_canonical_reqwest_outbound_target() {
        let builder = reqwest::Client::new()
            .post("http://127.0.0.1/prefix/../v1/messages?beta=true&model=claude%2Fsonnet");
        assert_eq!(
            outbound_request_path_and_query(&builder).unwrap(),
            "/v1/messages?beta=true&model=claude%2Fsonnet"
        );

        let empty_query = reqwest::Client::new().get("http://127.0.0.1/v1/models?");
        assert_eq!(
            outbound_request_path_and_query(&empty_query).unwrap(),
            "/v1/models?"
        );
    }

    #[test]
    fn proxy_request_body_limits_match_server_ingress_envelopes() {
        // The shipped defaults must keep matching the client's
        // `router_ingress_body_limit` envelopes, otherwise an oversized body
        // is accepted here only to be rejected on the seller's machine.
        let limits = ProxyStreamConfig::default();
        for path in [
            "/v1/images/generations",
            "/images/generations?stream=true",
            "/v1/images/edits",
            "/images/edits?mask=true",
        ] {
            assert_eq!(
                proxy_request_body_limit(path, &limits),
                48 * 1024 * 1024,
                "{path}"
            );
        }
        for path in [
            "/v1/videos",
            "/v1/videos/generations",
            "/videos/generations?async=true",
        ] {
            assert_eq!(
                proxy_request_body_limit(path, &limits),
                32 * 1024 * 1024,
                "{path}"
            );
        }
        assert_eq!(
            proxy_request_body_limit("/v1/messages?beta=true", &limits),
            10 * 1024 * 1024
        );
    }

    #[test]
    fn proxy_request_body_limits_follow_configured_megabytes() {
        let limits = ProxyStreamConfig {
            request_body_limit_mb: 16,
            media_request_body_limit_mb: 64,
            image_request_body_limit_mb: 96,
            ..Default::default()
        };
        assert!(limits.validate().is_ok());
        assert_eq!(
            proxy_request_body_limit("/v1/responses", &limits),
            16 * 1024 * 1024
        );
        assert_eq!(
            proxy_request_body_limit("/v1/messages?beta=true", &limits),
            16 * 1024 * 1024
        );
        assert_eq!(
            proxy_request_body_limit("/v1/videos/generations", &limits),
            64 * 1024 * 1024
        );
        assert_eq!(
            proxy_request_body_limit("/images/edits?mask=true", &limits),
            96 * 1024 * 1024
        );
    }

    #[tokio::test]
    async fn concurrency_rejections_use_surface_native_bodies_and_stable_headers() {
        for (app, pointer, expected) in [
            (
                "codex",
                "/error/code",
                "tokenswitch_share_concurrency_limit_exceeded",
            ),
            (
                "claude",
                "/error/code",
                "tokenswitch_share_concurrency_limit_exceeded",
            ),
            ("gemini", "/error/status", "ABORTED"),
        ] {
            let response = llm_concurrency_response(
                app,
                "tokenswitch_share_concurrency_limit_exceeded",
                "share",
                ConcurrencyLimitExceeded {
                    current: 4,
                    limit: 4,
                },
                false,
                "request-123",
                "Share concurrency limit has been reached (4/4).".to_string(),
                None,
            );
            assert_eq!(response.status(), StatusCode::CONFLICT);
            assert_eq!(
                response
                    .headers()
                    .get("x-tokenswitch-error-code")
                    .and_then(|value| value.to_str().ok()),
                Some("tokenswitch_share_concurrency_limit_exceeded")
            );
            assert_eq!(
                response
                    .headers()
                    .get("x-request-id")
                    .and_then(|value| value.to_str().ok()),
                Some("request-123")
            );
            assert!(!response.headers().contains_key(header::RETRY_AFTER));
            if app == "claude" {
                assert_eq!(
                    response
                        .headers()
                        .get("x-should-retry")
                        .and_then(|value| value.to_str().ok()),
                    Some("true")
                );
            }
            let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                body.pointer(pointer).and_then(Value::as_str),
                Some(expected)
            );
            if app != "gemini" {
                assert_eq!(body["error"]["details"]["retryable"], true);
            }
        }
    }

    #[tokio::test]
    async fn buffered_upstream_errors_preserve_native_contract() {
        let body = Bytes::from_static(
            br#"{"error":{"message":"Account concurrency reached","code":"tokenswitch_provider_account_concurrency_limit_exceeded"}}"#,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            "x-tokenswitch-error-code",
            HeaderValue::from_static("tokenswitch_provider_account_concurrency_limit_exceeded"),
        );
        headers.insert(
            crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER,
            HeaderValue::from_static("must-not-leak"),
        );

        let response = buffered_upstream_response(StatusCode::CONFLICT, &headers, body.clone());

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response
                .headers()
                .get("x-tokenswitch-error-code")
                .and_then(|value| value.to_str().ok()),
            Some("tokenswitch_provider_account_concurrency_limit_exceeded")
        );
        assert!(
            response
                .headers()
                .get(crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER)
                .is_none()
        );
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap(),
            body
        );
    }

    #[test]
    fn metric_error_kind_only_treats_stable_local_codes_as_concurrency() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-tokenswitch-error-code",
            HeaderValue::from_static("tokenswitch_user_concurrency_limit_exceeded"),
        );
        assert_eq!(
            llm_error_kind(StatusCode::CONFLICT, &headers).as_deref(),
            Some("concurrency_limited")
        );
        assert_eq!(
            llm_error_kind(StatusCode::CONFLICT, &HeaderMap::new()).as_deref(),
            Some("upstream_error")
        );
        assert_eq!(
            llm_error_kind(StatusCode::TOO_MANY_REQUESTS, &HeaderMap::new()).as_deref(),
            Some("rate_limited")
        );
    }

    #[test]
    fn image_generation_completed_event_keeps_result_bytes_for_preview_storage() {
        let event = parse_image_stream_sse_block(
            br#"event: image_generation.completed
data: {"data":[{"b64_json":"iVBORw0KGgo="}]}

"#,
            "png",
        )
        .expect("terminal event");

        assert_eq!(event.status, "succeeded");
        assert_eq!(event.result_mime_type.as_deref(), Some("image/png"));
        assert_eq!(event.result_ext, Some("png"));
        assert_eq!(event.result_size_bytes, Some(8));
        assert_eq!(
            event.image_bytes.as_deref(),
            Some(&b"\x89PNG\r\n\x1a\n"[..])
        );
    }

    #[test]
    fn image_stream_parser_returns_exact_terminal_chunk_boundary() {
        let first = b"event: image_generation.partial\r\ndata: {\"progress\":50}\r\n\r\nevent: image_generation.completed\r\ndata: {\"data\":[{\"b64_json\":\"iVBORw0KGgo=\"}]";
        let second = b"}\r\n\r\n: upstream-keepalive\r\n\r\n";
        let terminal_suffix = b"}\r\n\r\n";
        let mut parser = ImageStreamSseParser::default();

        let first_observation = parser.feed(first, "png").unwrap();
        assert!(first_observation.meaningful_progress);
        assert!(first_observation.terminal.is_none());
        let terminal = parser
            .feed(second, "png")
            .unwrap()
            .terminal
            .expect("terminal event");

        assert_eq!(terminal.event.status, "succeeded");
        assert_eq!(terminal.chunk_end, terminal_suffix.len());
        assert_eq!(&second[..terminal.chunk_end], terminal_suffix);
        assert!(!String::from_utf8_lossy(&second[..terminal.chunk_end]).contains("keepalive"));
    }

    #[test]
    fn image_stream_parser_detects_terminal_event_across_single_byte_chunks() {
        let event = b"event: image_generation.completed\r\ndata: {\"type\":\"image_generation.completed\",\"b64_json\":\"iVBORw0KGgo=\"}\r\n\r\n";
        let mut parser = ImageStreamSseParser::default();

        for (index, byte) in event.iter().enumerate() {
            let observation = parser.feed(std::slice::from_ref(byte), "png").unwrap();
            if index + 1 == event.len() {
                let terminal = observation.terminal.expect("terminal event");
                assert_eq!(terminal.event.status, "succeeded");
                assert_eq!(terminal.chunk_end, 1);
            } else {
                assert!(observation.terminal.is_none(), "index={index}");
            }
        }
    }

    #[test]
    fn image_stream_parser_does_not_treat_partial_image_data_as_terminal() {
        let partial = br#"event: image_generation.partial_image
data: {"type":"image_generation.partial_image","b64_json":"iVBORw0KGgo="}

"#;
        let completed = br#"event: image_generation.completed
data: {"type":"image_generation.completed","b64_json":"iVBORw0KGgo="}

"#;
        let mut parser = ImageStreamSseParser::default();

        let partial_observation = parser.feed(partial, "png").unwrap();
        assert!(partial_observation.meaningful_progress);
        assert!(partial_observation.terminal.is_none());

        let completed_observation = parser.feed(completed, "png").unwrap();
        let terminal = completed_observation.terminal.expect("completed event");
        assert_eq!(terminal.event.status, "succeeded");
        assert_eq!(terminal.chunk_end, completed.len());
    }

    #[test]
    fn image_stream_parser_ignores_protocol_keepalives_for_progress() {
        let mut parser = ImageStreamSseParser::default();
        for keepalive in [
            b": keepalive\n\n".as_slice(),
            b"event: ping\ndata: {\"type\":\"ping\"}\n\n".as_slice(),
            b"data: {\"type\":\"keepalive\"}\n\n".as_slice(),
        ] {
            let observation = parser.feed(keepalive, "png").unwrap();
            assert!(!observation.meaningful_progress);
            assert!(observation.terminal.is_none());
        }
    }

    #[tokio::test]
    async fn share_concurrency_limiter_enforces_limit_and_releases_on_drop() {
        let limiter = Arc::new(KeyedConcurrencyLimiter::default());

        let permit_1 = limiter
            .try_acquire("share-1", 3)
            .await
            .expect("first permit");
        let permit_2 = limiter
            .try_acquire("share-1", 3)
            .await
            .expect("second permit");
        let permit_3 = limiter
            .try_acquire("share-1", 3)
            .await
            .expect("third permit");

        assert!(matches!(
            limiter.try_acquire("share-1", 3).await,
            Err(ConcurrencyLimitExceeded {
                current: 3,
                limit: 3,
            })
        ));

        drop(permit_1);

        let permit_4 = limiter
            .try_acquire("share-1", 3)
            .await
            .expect("permit after release");

        drop(permit_2);
        drop(permit_3);
        drop(permit_4);
    }

    #[tokio::test]
    async fn share_concurrency_limiter_tracks_unlimited_shares_in_snapshot() {
        let limiter = Arc::new(KeyedConcurrencyLimiter::default());

        let permit_a = limiter
            .try_acquire("unlimited-share", -1)
            .await
            .expect("unlimited grants permit");
        let permit_b = limiter
            .try_acquire("unlimited-share", -1)
            .await
            .expect("unlimited grants second permit");
        let _permit_c = limiter
            .try_acquire("limited-share", 5)
            .await
            .expect("limited grants permit");

        let snapshot = limiter.snapshot().await;
        assert_eq!(snapshot.get("unlimited-share").copied(), Some(2));
        assert_eq!(snapshot.get("limited-share").copied(), Some(1));

        drop(permit_a);
        drop(permit_b);

        let snapshot = limiter.snapshot().await;
        assert!(snapshot.get("unlimited-share").is_none());
    }

    #[tokio::test]
    async fn backend_lookup_returns_share_metadata() {
        let registry = ProxyRegistry::default();
        registry
            .set_route(
                "demo".into(),
                "127.0.0.1:3000".into(),
                None,
                Some("share-1".into()),
                Some("Demo Share".into()),
                true,
                5,
                None,
            )
            .await;

        let route = registry
            .backend_for_host("demo.example.com", "example.com")
            .await
            .expect("route metadata");

        assert_eq!(route.backend, "127.0.0.1:3000");
        assert_eq!(route.share_id.as_deref(), Some("share-1"));
        assert!(route.is_free_share);
        assert_eq!(route.parallel_limit, 5);
    }

    #[tokio::test]
    async fn backend_lookup_handles_tunnel_domain_with_port() {
        let registry = ProxyRegistry::default();
        registry
            .set_route(
                "demo".into(),
                "127.0.0.1:3000".into(),
                None,
                Some("share-1".into()),
                None,
                false,
                5,
                None,
            )
            .await;

        assert!(
            registry
                .backend_for_host("demo.127.0.0.1:8787", "127.0.0.1:8787")
                .await
                .is_some()
        );
        assert!(
            registry
                .backend_for_host("demo.127.0.0.1:9999", "127.0.0.1:8787")
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn stale_connection_cannot_remove_replaced_route() {
        let registry = ProxyRegistry::default();
        registry
            .set_route(
                "demo".into(),
                "127.0.0.1:3000".into(),
                Some("old-connection".into()),
                Some("share-1".into()),
                Some("Demo Share".into()),
                false,
                5,
                None,
            )
            .await;
        registry
            .set_route(
                "demo".into(),
                "127.0.0.1:3001".into(),
                Some("new-connection".into()),
                Some("share-1".into()),
                Some("Demo Share".into()),
                false,
                5,
                None,
            )
            .await;

        registry
            .remove_route_if_connection("demo", "old-connection")
            .await;

        let route = registry
            .backend_for_host("demo.example.com", "example.com")
            .await
            .expect("new route should remain");
        assert_eq!(route.backend, "127.0.0.1:3001");
        assert_eq!(route.connection_id(), Some("new-connection"));

        registry
            .remove_route_if_connection("demo", "new-connection")
            .await;
        assert!(
            registry
                .backend_for_host("demo.example.com", "example.com")
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn replacing_or_removing_route_signals_forward_shutdown() {
        let registry = ProxyRegistry::default();
        let (old_shutdown, mut old_rx) = RouteShutdown::new();
        registry
            .set_route(
                "demo".into(),
                "127.0.0.1:3000".into(),
                Some("old-connection".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                Some(old_shutdown),
            )
            .await;

        let (new_shutdown, mut new_rx) = RouteShutdown::new();
        registry
            .set_route(
                "demo".into(),
                "127.0.0.1:3001".into(),
                Some("new-connection".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                Some(new_shutdown),
            )
            .await;

        old_rx
            .changed()
            .await
            .expect("old route should receive shutdown");
        assert!(*old_rx.borrow());
        assert!(!*new_rx.borrow());

        registry
            .remove_route_if_connection("demo", "new-connection")
            .await;
        new_rx
            .changed()
            .await
            .expect("removed route should receive shutdown");
        assert!(*new_rx.borrow());
    }

    #[tokio::test]
    async fn candidate_is_not_routable_until_generation_cas_promotes_it() {
        let registry = ProxyRegistry::default();
        registry
            .set_route(
                "demo".into(),
                "127.0.0.1:3000".into(),
                Some("old-connection".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
            )
            .await;
        registry
            .register_candidate_with_kind(
                "demo".into(),
                "127.0.0.1:3001".into(),
                RouteKind::Share,
                Some("installation-1".into()),
                Some("new-connection".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
                2,
                "rotation-2".into(),
            )
            .await
            .expect("register candidate");

        let before = registry
            .backend_for_host("demo.example.com", "example.com")
            .await
            .expect("old active route");
        assert_eq!(before.backend, "127.0.0.1:3000");

        let conflict = registry
            .promote_candidate("demo", "new-connection", "rotation-2", 2, 0)
            .await
            .expect_err("wrong expected generation must fail");
        assert!(matches!(
            conflict,
            RouteGenerationError::CompareAndSwapConflict { .. }
        ));
        let still_old = registry
            .backend_for_host("demo.example.com", "example.com")
            .await
            .expect("old active survives failed CAS");
        assert_eq!(still_old.backend, "127.0.0.1:3000");

        registry
            .promote_candidate("demo", "new-connection", "rotation-2", 2, 1)
            .await
            .expect("promote candidate");
        let promoted = registry
            .backend_for_host("demo.example.com", "example.com")
            .await
            .expect("promoted route");
        assert_eq!(promoted.backend, "127.0.0.1:3001");
        assert_eq!(promoted.generation(), 2);
    }

    #[tokio::test]
    async fn promoted_route_drains_old_inflight_before_listener_shutdown() {
        let registry = ProxyRegistry::default();
        let (old_shutdown, mut old_rx) = RouteShutdown::new();
        registry
            .set_route(
                "demo".into(),
                "127.0.0.1:3000".into(),
                Some("old-connection".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                Some(old_shutdown),
            )
            .await;
        let inflight = match registry
            .route_for_host_request("demo.example.com", "example.com")
            .await
        {
            RouteLookup::Active(_, guard) => guard,
            other => panic!("expected active route, got {other:?}"),
        };
        registry
            .register_candidate_with_kind(
                "demo".into(),
                "127.0.0.1:3001".into(),
                RouteKind::Share,
                Some("installation-1".into()),
                Some("new-connection".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
                2,
                "rotation-2".into(),
            )
            .await
            .expect("register candidate");
        registry
            .promote_candidate("demo", "new-connection", "rotation-2", 2, 1)
            .await
            .expect("promote candidate");

        assert!(
            tokio::time::timeout(Duration::from_millis(50), old_rx.changed())
                .await
                .is_err(),
            "old listener must remain while its selected request is in flight"
        );
        assert_eq!(
            registry
                .route_state("demo")
                .await
                .expect("route state")
                .draining_generations,
            vec![1]
        );

        drop(inflight);
        tokio::time::timeout(Duration::from_secs(1), old_rx.changed())
            .await
            .expect("old listener shutdown after drain")
            .expect("shutdown sender remains alive");
        assert!(*old_rx.borrow());
    }

    #[tokio::test]
    async fn lease_reissue_only_shuts_down_the_matching_candidate() {
        let registry = ProxyRegistry::default();
        let mut shutdowns = Vec::new();
        let mut inflight = None;
        for (generation, id) in [(1, "draining"), (2, "active"), (3, "candidate")] {
            let (shutdown, rx) = RouteShutdown::new();
            shutdowns.push(rx);
            registry
                .register_candidate_with_kind(
                    "demo".into(),
                    "127.0.0.1:3000".into(),
                    RouteKind::Share,
                    None,
                    Some(id.into()),
                    Some("share".into()),
                    None,
                    false,
                    -1,
                    Some(shutdown),
                    generation,
                    id.into(),
                )
                .await
                .unwrap();
            if generation < 3 {
                registry
                    .promote_candidate("demo", id, id, generation, generation - 1)
                    .await
                    .unwrap();
            }
            if generation == 1 {
                let route = registry.route_by_share_id("share").await.unwrap();
                inflight = Some(route.acquire());
            }
        }

        for (generation, id) in [
            (1, "draining"),
            (2, "active"),
            (3, "stale"),
            (4, "candidate"),
        ] {
            assert!(
                registry
                    .try_remove_candidate_if_generation("demo", id, generation, 2)
                    .unwrap()
            );
        }
        assert!(
            registry
                .try_remove_candidate_if_generation("demo", "active", 2, 1)
                .is_err()
        );
        assert!(shutdowns.iter().all(|rx| !*rx.borrow()));
        let remove = || {
            registry
                .try_remove_candidate_if_generation("demo", "candidate", 3, 2)
                .unwrap()
        };
        let reader = registry.routes.read().await;
        assert!(!remove());
        drop(reader);
        assert!(remove());
        let state = registry.route_state("demo").await.unwrap();
        assert_eq!(state.active_generation, Some(2));
        assert_eq!(state.draining_generations, vec![1]);
        assert!(state.candidate_generations.is_empty());
        assert!(!*shutdowns[0].borrow() && !*shutdowns[1].borrow());
        assert!(*shutdowns[2].borrow());
        drop(inflight);
    }

    #[tokio::test]
    async fn stale_generation_cleanup_cannot_remove_new_active_generation() {
        let registry = ProxyRegistry::default();
        registry
            .set_route(
                "demo".into(),
                "127.0.0.1:3000".into(),
                Some("old-connection".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
            )
            .await;
        registry
            .register_candidate_with_kind(
                "demo".into(),
                "127.0.0.1:3001".into(),
                RouteKind::Share,
                None,
                Some("new-connection".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
                2,
                "rotation-2".into(),
            )
            .await
            .expect("register candidate");
        registry
            .promote_candidate("demo", "new-connection", "rotation-2", 2, 1)
            .await
            .expect("promote candidate");

        registry
            .remove_route_target_if_generation("demo", "old-connection", 1)
            .await;
        let active = registry
            .backend_for_host("demo.example.com", "example.com")
            .await
            .expect("new active remains");
        assert_eq!(active.connection_id(), Some("new-connection"));
        assert_eq!(active.generation(), 2);
    }

    #[tokio::test]
    async fn known_route_without_target_is_reconnecting_not_unknown() {
        let registry = ProxyRegistry::default();
        registry.declare_known_route("known".into()).await;

        assert!(matches!(
            registry
                .route_for_host_request("known.example.com", "example.com")
                .await,
            RouteLookup::Reconnecting
        ));
        assert!(matches!(
            registry
                .route_for_host_request("unknown.example.com", "example.com")
                .await,
            RouteLookup::Unknown
        ));
        let response = reconnecting_response(None);
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    }

    #[tokio::test]
    async fn hydrated_route_transitions_from_reconnecting_to_active_and_back() {
        let registry = ProxyRegistry::default();
        registry
            .declare_known_routes(vec!["known".into(), "second".into()])
            .await;

        assert_eq!(
            registry
                .route_availability("known", Duration::from_secs(180))
                .await
                .expect("known route")
                .state,
            RouteAvailability::Reconnecting
        );
        assert_eq!(
            registry
                .route_availability("known", Duration::ZERO)
                .await
                .expect("known route after grace")
                .state,
            RouteAvailability::Offline
        );

        registry
            .set_route(
                "known".into(),
                "127.0.0.1:3000".into(),
                Some("connection-1".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
            )
            .await;
        assert_eq!(
            registry
                .route_availability("known", Duration::from_secs(180))
                .await
                .expect("active route")
                .state,
            RouteAvailability::Active
        );

        registry
            .remove_route_if_connection("known", "connection-1")
            .await;
        assert_eq!(
            registry
                .route_availability("known", Duration::from_secs(180))
                .await
                .expect("retained route intention")
                .state,
            RouteAvailability::Reconnecting
        );
    }

    #[tokio::test]
    async fn client_entry_requests_follow_the_installation_across_both_public_labels() {
        for label in ["client-probe", "rent-lease"] {
            let registry = ProxyRegistry::default();
            registry
                .set_route_with_kind(
                    "client-probe".into(),
                    "127.0.0.1:3000".into(),
                    RouteKind::ClientWeb,
                    Some("inst".into()),
                    None,
                    None,
                    None,
                    false,
                    -1,
                    None,
                )
                .await;
            let mut route = registry.active_client_route("client-probe").await.unwrap();
            route.subdomain = label.into();
            for source in ["health_probe", "internal", "dashboard_test"] {
                registry.record_client_request(&route, source);
            }
            assert_eq!(registry.last_client_request("inst"), None);
            registry.record_client_request(&route, "user");
            assert!(registry.last_client_request("inst").is_some());
            assert_eq!(registry.last_client_request("different"), None);
            assert_eq!(ProxyRegistry::default().last_client_request("inst"), None);
        }
    }

    #[tokio::test]
    async fn failed_client_web_probe_retires_matching_route_generation() {
        let registry = ProxyRegistry::default();
        registry
            .set_route_with_kind(
                "client-probe".into(),
                "127.0.0.1:3000".into(),
                RouteKind::ClientWeb,
                Some("inst-client-probe".into()),
                Some("connection-client-probe".into()),
                None,
                None,
                false,
                -1,
                None,
            )
            .await;
        let route = registry
            .backend_for_host("client-probe.example.com", "example.com")
            .await
            .expect("client web route should start active");
        assert!(route.is_client_web());
        let revision = route.probe_revision();
        route.observe_web_capacity(&HeaderMap::new());
        assert!(!retire_failed_client_web_probe(&registry, &route, revision).await);
        let guard = registry.web_control(&route).await.unwrap().unwrap();
        assert_eq!(route.transport.inflight.load(Ordering::Acquire), 1);
        drop(guard);
        assert_eq!(route.transport.inflight.load(Ordering::Acquire), 0);

        registry
            .set_route_with_kind(
                "client-probe".into(),
                "127.0.0.1:3001".into(),
                RouteKind::ClientWeb,
                Some("inst-client-probe".into()),
                Some("connection-next".into()),
                None,
                None,
                false,
                -1,
                None,
            )
            .await;
        assert!(!retire_failed_client_web_probe(&registry, &route, route.probe_revision()).await);
        assert!(registry.web_control(&route).await.is_err());
        let current = registry
            .active_client_route(route.subdomain())
            .await
            .unwrap();
        assert!(
            retire_failed_client_web_probe(&registry, &current, current.probe_revision()).await
        );
        assert!(matches!(
            registry
                .route_for_host_request("client-probe.example.com", "example.com")
                .await,
            RouteLookup::Reconnecting
        ));
    }

    #[tokio::test]
    async fn reconnecting_request_waits_for_route_activation() {
        let registry = Arc::new(ProxyRegistry::default());
        registry.declare_known_route("known".into()).await;
        let waiting_registry = registry.clone();
        let waiter = tokio::spawn(async move {
            waiting_registry
                .wait_for_active_subdomain_request("known", ROUTE_RECONNECT_WAIT_TIMEOUT)
                .await
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        registry
            .set_route(
                "known".into(),
                "127.0.0.1:3000".into(),
                Some("connection-1".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
            )
            .await;

        let lookup = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("waiter wakes before timeout")
            .expect("wait task succeeds");
        match lookup {
            RouteLookup::Active(route, _) => assert_eq!(route.backend, "127.0.0.1:3000"),
            other => panic!("expected active route after reconnect, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn reconnecting_request_wakes_as_unknown_when_intent_is_removed() {
        let registry = Arc::new(ProxyRegistry::default());
        registry.declare_known_route("known".into()).await;
        let waiting_registry = registry.clone();
        let waiter = tokio::spawn(async move {
            waiting_registry
                .wait_for_active_subdomain_request("known", ROUTE_RECONNECT_WAIT_TIMEOUT)
                .await
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        registry.remove_route("known").await;

        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(1), waiter)
                .await
                .expect("waiter wakes before timeout")
                .expect("wait task succeeds"),
            RouteLookup::Unknown
        ));
    }

    #[tokio::test]
    async fn authoritative_cleanup_removes_only_the_snapshotted_connection_and_intent() {
        let registry = ProxyRegistry::default();
        registry
            .set_route(
                "known".into(),
                "127.0.0.1:3000".into(),
                Some("connection-1".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
            )
            .await;

        assert!(
            !registry
                .remove_route_intent_if_connection("known", "connection-2")
                .await
        );
        assert!(
            registry
                .route_availability("known", Duration::ZERO)
                .await
                .is_some()
        );

        assert!(
            registry
                .remove_route_intent_if_connection("known", "connection-1")
                .await
        );
        assert!(
            registry
                .route_availability("known", Duration::ZERO)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn authoritative_cleanup_removes_empty_intent_after_snapshotted_connection_closes() {
        let registry = ProxyRegistry::default();
        registry
            .set_route(
                "known".into(),
                "127.0.0.1:3000".into(),
                Some("connection-1".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
            )
            .await;
        assert!(
            registry
                .remove_route_if_connection("known", "connection-1")
                .await
        );

        assert!(
            registry
                .remove_route_intent_if_connection("known", "connection-1")
                .await
        );
        assert!(
            registry
                .route_availability("known", Duration::ZERO)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn authoritative_cleanup_preserves_replacement_candidate() {
        let registry = ProxyRegistry::default();
        registry
            .set_route(
                "known".into(),
                "127.0.0.1:3000".into(),
                Some("connection-1".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
            )
            .await;
        registry
            .register_candidate_with_kind(
                "known".into(),
                "127.0.0.1:3001".into(),
                RouteKind::Share,
                None,
                Some("connection-2".into()),
                Some("share-1".into()),
                None,
                false,
                5,
                None,
                2,
                "rotation-2".into(),
            )
            .await
            .expect("register replacement candidate");

        assert!(
            !registry
                .remove_route_intent_if_connection("known", "connection-1")
                .await
        );
        assert!(
            registry
                .candidate_for_activation("known", "connection-2", "rotation-2", 2)
                .await
                .is_some()
        );
    }

    #[test]
    fn probe_failures_the_backend_chose_do_not_indict_the_route() {
        for status in [
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::BAD_REQUEST,
            StatusCode::CONFLICT,
            StatusCode::PAYLOAD_TOO_LARGE,
            StatusCode::UNPROCESSABLE_ENTITY,
        ] {
            assert!(
                !probe_status_indicts_route(status),
                "{status} is the backend answering, not the route failing"
            );
        }
        for status in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_GATEWAY,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::GATEWAY_TIMEOUT,
            StatusCode::NOT_FOUND,
            // A refused router secret means the registration is stale, which is
            // exactly what retiring the route repairs.
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
        ] {
            assert!(
                probe_status_indicts_route(status),
                "{status} still counts against the route"
            );
        }
    }

    #[tokio::test]
    async fn health_probe_failure_cache_is_scoped_by_subdomain() {
        let registry = ProxyRegistry::default();

        registry.record_health_probe_failure("demo".into()).await;

        assert!(registry.has_cached_health_probe_failure("demo").await);
        assert!(!registry.has_cached_health_probe_failure("other").await);

        registry.clear_health_probe_failure("demo").await;
        assert!(!registry.has_cached_health_probe_failure("demo").await);
    }

    #[test]
    fn host_matching_ignores_request_port_when_tunnel_has_no_port() {
        assert!(host_matches_tunnel_domain(
            "demo.example.com:443",
            "example.com"
        ));
        assert_eq!(
            subdomain_for_host("market-a.example.com:443", "example.com").as_deref(),
            Some("market-a")
        );
    }

    #[test]
    fn muse_helpers_require_the_exact_share_method_and_path() {
        for root in ["/muse-code/", "/v1/muse-code/"] {
            for (suffix, method) in [
                ("models", "GET"),
                ("config", "GET"),
                ("search", "POST"),
                ("browser_open", "POST"),
            ] {
                let path = format!("{root}{suffix}");
                assert!(is_allowed_direct_share_api_path(&path));
                assert!(!is_allowed_direct_share_web_path(&path));
                for verb in ["GET", "POST", "DELETE", "HEAD"] {
                    assert_eq!(is_allowed_direct_share_request(verb, &path), verb == method);
                }
            }
            for invalid in ["key", "models/", "config/extra", "unknown"] {
                assert!(!is_allowed_direct_share_request(
                    "POST",
                    &format!("{root}{invalid}")
                ));
            }
        }
    }

    #[test]
    fn direct_share_proxy_path_allows_gemini_native_api() {
        assert!(is_allowed_direct_share_proxy_path(
            "/v1beta/models/gemini-2.5-flash:streamGenerateContent"
        ));
        assert!(is_allowed_direct_share_proxy_path(
            "/gemini/v1beta/models/gemini-2.5-flash:streamGenerateContent"
        ));
    }

    #[test]
    fn direct_share_proxy_path_allows_web_shell_paths() {
        assert!(is_allowed_direct_share_proxy_path("/"));
        assert!(is_allowed_direct_share_proxy_path("/favicon.ico"));
        assert!(is_allowed_direct_share_proxy_path("/favicon.png"));
        assert!(is_allowed_direct_share_proxy_path("/assets/index-abc.js"));
        assert!(is_allowed_direct_share_proxy_path("/web-api/context"));
        assert!(is_allowed_direct_share_proxy_path(
            "/web-api/invoke/list_shares"
        ));
    }

    #[test]
    fn router_owned_share_context_headers_are_never_forwarded_from_callers() {
        for name in [
            "x-tokenswitch-share-id",
            "x-tokenswitch-share-subdomain",
            "x-tokenswitch-request-id",
            "x-tokenswitch-user-email",
            "x-tokenswitch-user-country",
            "x-tokenswitch-user-country-iso3",
            "x-tokenswitch-data-source",
            "x-tokenswitch-source",
            "x-tokenswitch-health-check",
            "x-tokenswitch-web-user-email",
            "x-tokenswitch-web-role",
            "x-tokenswitch-installation-id",
            "x-tokenswitch-client-tunnel-subdomain",
            "x-user-email",
            "x-user-country",
            "x-user-country-iso3",
            "x-share-router-health-check",
            "x-share-router-probe",
            OPENAI_PERSISTENT_HEADER,
            "x-tokenswitch-dashboard-test",
            crate::ingress_context::INGRESS_CONTEXT_HEADER,
            crate::ingress_context::INGRESS_SIGNATURE_HEADER,
            crate::ingress_context::INGRESS_BODY_LIMIT_HEADER,
        ] {
            assert!(is_internal_share_context_header(name), "{name}");
        }
        assert!(!is_internal_share_context_header("x-api-key"));
        assert!(!is_internal_share_context_header("anthropic-version"));
    }

    #[test]
    fn signed_control_headers_reach_only_internal_share_router_endpoints() {
        for name in [
            "x-ctl-installation-id",
            "x-ctl-timestamp-ms",
            "x-ctl-nonce",
            "x-ctl-signature",
        ] {
            assert!(should_strip_direct_proxy_internal_header(name, false));
            assert!(!should_strip_direct_proxy_internal_header(name, true));
        }
        assert!(should_strip_direct_proxy_internal_header(
            "x-tokenswitch-share-id",
            true
        ));
        assert!(should_strip_direct_proxy_internal_header(
            "x-share-router-probe",
            true
        ));
    }

    #[test]
    fn caller_health_header_does_not_bypass_share_edge_auth() {
        let mut headers = HeaderMap::new();
        headers.insert("x-share-router-health-check", HeaderValue::from_static("1"));

        assert!(headers.contains_key("x-share-router-health-check"));
        assert!(!share_route_skips_edge_auth(
            is_internal_share_router_path("/v1/messages"),
            is_allowed_direct_share_web_path("/v1/messages"),
        ));
        assert!(share_route_skips_edge_auth(
            is_internal_share_router_path("/_share-router/request-logs"),
            false,
        ));
        assert!(!is_internal_share_router_path("/_share-router-evil/logs"));
    }

    #[test]
    fn only_automated_share_probes_are_excluded_from_business_usage() {
        assert!(classify_share_request_as_health_check(true));
        assert!(!classify_share_request_as_health_check(false));
    }

    #[test]
    fn client_web_path_exposes_only_static_and_web_api_namespaces() {
        assert!(is_allowed_client_web_path("/"));
        assert!(is_allowed_client_web_path("/favicon.ico"));
        assert!(is_allowed_client_web_path("/favicon.png"));
        assert!(is_allowed_client_web_path("/assets/index-abc.js"));
        assert!(is_allowed_client_web_path("/web-api/context"));
        assert!(is_allowed_client_web_path("/web-api/auth/password/login"));
        assert!(is_allowed_client_web_path("/web-api/auth/password/set"));
        assert!(!is_allowed_client_web_path("/web-api/auth/password/setup"));
        assert!(is_allowed_client_web_path("/web-api/auth/initial-setup"));
        assert!(is_allowed_client_web_path("/web-api/invoke/get_providers"));
        assert!(is_allowed_client_web_path(
            "/web-api/invoke/get_proxy_takeover_status"
        ));
        assert!(is_allowed_client_web_path("/web-api/events"));
        assert!(is_allowed_client_web_path("/web-api/admin/upgrade/stream"));
        assert!(is_allowed_client_web_path("/web-api/admin/upgrade/status"));
        assert!(is_allowed_client_web_path("/web-api/admin/logs/tail"));
        assert!(!is_allowed_client_web_path("/api/providers"));
        assert!(!is_allowed_client_web_path("/v1/messages"));
        assert!(!is_allowed_client_web_path("/_ctl/apply_share_settings"));
        assert!(!is_allowed_client_web_path("/_share-router/health"));
    }

    #[test]
    fn client_web_auth_policy_defaults_web_api_to_private() {
        assert!(!is_client_web_auth_required_path(
            "/web-api/auth/password/login"
        ));
        assert!(!is_client_web_auth_required_path(
            "/web-api/oauth/openai-cli/callback"
        ));
        assert!(is_client_web_auth_required_path("/web-api/context"));
        assert!(is_client_web_auth_required_path("/web-api/events"));
        assert!(is_client_web_auth_required_path(
            "/web-api/admin/upgrade/stream"
        ));
        assert!(is_client_web_auth_required_path(
            "/web-api/admin/upgrade/status"
        ));
        assert!(is_client_web_auth_required_path("/web-api/admin/logs/tail"));
        assert!(is_client_web_auth_required_path("/web-api/future-command"));
        assert!(!is_client_web_auth_required_path(
            "/web-api/debug/diagnostics"
        ));
        assert!(!is_client_web_auth_required_path(
            "/web-api/debug/operations/0123456789abcdef0123456789abcdef"
        ));
        assert!(is_client_web_auth_required_path(
            "/web-api/debug/operations/not-an-operation-id"
        ));
        assert!(is_client_web_auth_required_path(
            "/web-api/debug/future-capability"
        ));
    }

    #[test]
    fn debug_api_public_paths_are_explicit() {
        for path in [
            "/web-api/debug/runtime",
            "/web-api/debug/diagnostics",
            "/web-api/debug/logs/tail",
            "/web-api/debug/restart",
            "/web-api/debug/upgrade",
            "/web-api/debug/upgrade/status",
            "/web-api/debug/upgrade/stream",
            "/web-api/debug/operations/0123456789abcdef0123456789abcdef",
        ] {
            assert!(is_public_client_debug_path(path), "{path}");
        }
        for path in [
            "/web-api/debug",
            "/web-api/debug/",
            "/web-api/debug/restart/extra",
            "/web-api/debug/operations/",
            "/web-api/debug/operations/../../admin",
            "/web-api/debug/future",
            "/web-api/invoke/restart_server_service",
        ] {
            assert!(!is_public_client_debug_path(path), "{path}");
        }
    }

    #[test]
    fn client_web_rejects_query_string_tokens() {
        assert!(has_client_web_query_token(Some("token=secret")));
        assert!(has_client_web_query_token(Some(
            "taskId=task-1&accessToken=secret"
        )));
        assert!(has_client_web_query_token(Some("%74oken=secret")));
        assert!(!has_client_web_query_token(Some("taskId=task-1")));
        assert!(!has_client_web_query_token(Some("Token=secret")));
        assert!(!has_client_web_query_token(None));
    }

    #[test]
    fn event_stream_content_type_allows_parameters_and_mixed_case() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("Text/Event-Stream; charset=utf-8"),
        );
        assert!(is_event_stream_response(&headers));
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        assert!(!is_event_stream_response(&headers));
    }

    pub(crate) fn responses_body(
        upstream: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
        model: &str,
    ) -> Body {
        responses_reply(upstream, model, false).into_body()
    }

    pub(crate) fn responses_reply(
        upstream: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
        model: &str,
        market: bool,
    ) -> Response {
        let config = proxy_test_config("responses-failure");
        let mut output = StreamOutput::new(Some(model.into()), Language::English);
        let delivery = market.then(|| output.defer_until_delivery());
        let mut response = Response::new(Body::from_stream(proxy_response_body_stream(
            upstream,
            Some(ProxyStreamProtocol::OpenAiResponses),
            true,
            output,
            ProxyResponseTimeouts::from(&config.proxy_stream),
            MetricsRegistry::new(config.metrics),
            ProxyResponseLifecycle::default(),
        )));
        if let Some(delivery) = delivery {
            response.extensions_mut().insert(delivery);
        }
        response
    }

    #[tokio::test(start_paused = true)]
    async fn proxy_response_forwards_each_text_fragment_before_the_next_exists() {
        let (tx, mut rx) = mpsc::channel(1);
        let upstream = async_stream::stream! {
            while let Some(bytes) = rx.recv().await { yield Ok(bytes); }
        };
        let mut stream = responses_body(upstream, "requested").into_data_stream();
        for fragment in [
            "event: response.output_text.delta\ndata: {\"type\":\"response.output",
            "_text.delta\",\"delta\":\"response.failed",
            " event: error\"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"a",
            "b\"}\n\n",
        ] {
            tx.send(Bytes::from_static(fragment.as_bytes()))
                .await
                .unwrap();
            // No next fragment (or EOF) until this one arrives.
            assert_eq!(stream.next().await.unwrap().unwrap(), fragment);
        }
        drop(tx);
        let failure = stream.next().await.unwrap().unwrap();
        assert!(failure.starts_with(b"event: response.failed\n"));
        assert!(stream.next().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn proxy_response_discards_a_partial_failure_on_reset_eof_or_timeout() {
        for (reset, pending, text, expected) in [
            (true, false, true, ProxyStreamFailure::UpstreamError),
            (false, false, true, ProxyStreamFailure::UpstreamError),
            (false, true, true, ProxyStreamFailure::IdleTimeout),
            (false, true, false, ProxyStreamFailure::FirstEventTimeout),
            (false, false, false, ProxyStreamFailure::UpstreamError),
        ] {
            let prefix = if text {
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"abcd\"}\n\n"
            } else {
                ""
            };
            let half = Bytes::from(format!(
                "{prefix}event: response.failed\ndata: {{\"type\":\"response.failed\",\"private\":"
            ));
            let upstream = futures_util::stream::iter([Ok(half)])
                .chain(futures_util::stream::iter(
                    reset.then(|| Err(std::io::Error::other("private upstream"))),
                ))
                .chain(futures_util::stream::pending().take(usize::from(pending)));
            let body = axum::body::to_bytes(responses_body(upstream, "requested"), 4096)
                .await
                .unwrap();
            let tail = std::str::from_utf8(&body)
                .unwrap()
                .strip_prefix(prefix)
                .unwrap();
            assert_eq!(tail.matches("event: response.failed").count(), 1);
            assert!(!tail.contains("private"));
            let data = tail.strip_prefix("event: response.failed\ndata: ").unwrap();
            let v: Value = serde_json::from_str(data).unwrap();
            assert_eq!(v["response"]["error"]["code"], expected.code());
            assert_eq!(v["response"]["model"], "requested");
            assert_eq!(
                v["response"]["error"]["message"],
                expected.message(Language::English)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn proxy_response_clean_and_cancelled_ends_never_add_failures() {
        for raw in [
            "",
            ": keepalive\n\n",
            "data: [DONE]\n\n",
            "event: response.completed\ndata: {\"type\":\"response.completed\"}\r\n\r\n",
            "data: { \"type\": \"response.incomplete\" }\n\n",
            "data: {\"type\":\"response.cancelled\"}\n\n",
        ] {
            let body = responses_body(
                futures_util::stream::iter([Ok(Bytes::from_static(raw.as_bytes()))]),
                "model",
            );
            assert_eq!(axum::body::to_bytes(body, 4096).await.unwrap(), raw);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn proxy_response_held_error_preserves_timeout_and_cancellation_release() {
        for cancel in [false, true] {
            let config = proxy_test_config("responses-release");
            let registry = ProxyRegistry::default();
            let permit = registry
                .try_acquire_share_permit("req", "share", Some("codex"), 1, None)
                .await
                .unwrap();
            let token = permit.cancellation_token();
            let upstream = futures_util::stream::iter([
                Ok::<_, std::io::Error>(Bytes::from_static(
                    b"data: {\"type\":\"response.created\"}\n\n",
                )),
                Ok(Bytes::from_static(b"event: error\ndata: {")),
            ])
            .chain(futures_util::stream::pending());
            let body = proxy_response_body_stream(
                upstream,
                Some(ProxyStreamProtocol::OpenAiResponses),
                true,
                StreamOutput::default(),
                ProxyResponseTimeouts {
                    first_event: Duration::from_secs(10),
                    idle: Duration::from_secs(5),
                    downstream_stall: Duration::from_secs(2),
                    max_lifetime: Duration::from_secs(30),
                },
                MetricsRegistry::new(config.metrics),
                ProxyResponseLifecycle {
                    share: Some(permit),
                    ..Default::default()
                },
            );
            futures_util::pin_mut!(body);
            assert!(body.next().await.unwrap().unwrap().starts_with(b"data: "));
            tokio::time::advance(Duration::from_secs(4)).await;
            assert!(futures_util::poll!(body.next()).is_pending());
            assert!(!registry.inflight_by_share().await.is_empty());
            if cancel {
                token.cancel();
            } else {
                tokio::time::advance(Duration::from_secs(1)).await;
                let frame = body.next().await.unwrap().unwrap();
                assert!(
                    String::from_utf8_lossy(&frame)
                        .contains(ProxyStreamFailure::IdleTimeout.code())
                );
            }
            assert!(body.next().await.is_none());
            assert!(registry.inflight_by_share().await.is_empty());
        }
    }

    #[tokio::test]
    async fn protocol_terminal_ends_pending_upstream_and_releases_registry() {
        let config = proxy_test_config("terminal-pending-stream");
        let proxy = Arc::new(ProxyRegistry::default());
        let metrics = crate::metrics::MetricsRegistry::new(config.metrics.clone());
        let permit = proxy
            .try_acquire_share_permit(
                "req-terminal",
                "share-terminal",
                Some("codex"),
                1,
                Some("user@example.com"),
            )
            .await
            .unwrap();
        let terminal = Bytes::from_static(concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ready\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
        ).as_bytes());
        let upstream = futures_util::stream::once(async move { Ok::<_, std::io::Error>(terminal) })
            .chain(futures_util::stream::pending());
        let body = proxy_response_body_stream(
            upstream,
            Some(ProxyStreamProtocol::OpenAiResponses),
            true,
            StreamOutput::default(),
            ProxyResponseTimeouts {
                first_event: Duration::from_secs(1),
                idle: Duration::from_secs(1),
                downstream_stall: Duration::from_secs(1),
                max_lifetime: Duration::from_secs(5),
            },
            metrics.clone(),
            ProxyResponseLifecycle {
                share: Some(permit),
                _metrics: Some(metrics.proxy_request_started()),
                ..Default::default()
            },
        );

        futures_util::pin_mut!(body);
        let chunk = tokio::time::timeout(Duration::from_millis(250), body.next())
            .await
            .expect("protocol terminal must produce the terminal chunk")
            .expect("protocol terminal chunk")
            .unwrap();
        assert!(String::from_utf8_lossy(&chunk).contains("response.completed"));
        assert!(proxy.inflight_by_share().await.is_empty());
        assert!(proxy.inflight_by_share_app().await.is_empty());
        assert!(proxy.inflight_by_share_user().await.is_empty());
        assert!(
            tokio::time::timeout(Duration::from_millis(250), body.next())
                .await
                .expect("protocol terminal must end a pending upstream stream")
                .is_none()
        );
        assert_eq!(
            metrics
                .router_status(&proxy)
                .await
                .proxy_stream_semantic_terminal_total,
            1
        );
    }

    #[tokio::test]
    async fn share_registry_keeps_all_concurrency_views_consistent() {
        let proxy = ProxyRegistry::default();
        let first = proxy
            .try_acquire_share_permit("req-a", "share-a", Some("codex"), 2, Some("A@example.com"))
            .await
            .unwrap();
        let second = proxy
            .try_acquire_share_permit("req-b", "share-a", Some("claude"), 2, Some("b@example.com"))
            .await
            .unwrap();
        assert_eq!(proxy.inflight_by_share().await.get("share-a"), Some(&2));
        assert_eq!(
            proxy.inflight_by_share_app().await["share-a"].get("codex"),
            Some(&1)
        );
        assert_eq!(
            proxy.inflight_by_share_user().await["share-a"]["codex"].get("a@example.com"),
            Some(&1)
        );
        assert_eq!(
            proxy
                .try_acquire_share_permit("req-c", "share-a", Some("gemini"), 2, None)
                .await
                .unwrap_err(),
            ConcurrencyLimitExceeded {
                current: 2,
                limit: 2
            }
        );

        drop(first);
        assert_eq!(proxy.inflight_by_share().await.get("share-a"), Some(&1));
        assert!(!proxy.inflight_by_share_app().await["share-a"].contains_key("codex"));
        drop(second);
        assert!(proxy.inflight_by_share().await.is_empty());
        assert!(proxy.inflight_by_share_app().await.is_empty());
        assert!(proxy.inflight_by_share_user().await.is_empty());
    }

    #[tokio::test]
    async fn stream_keepalives_do_not_extend_first_event_timeout() {
        let config = proxy_test_config("stream-keepalive-timeout");
        let proxy = ProxyRegistry::default();
        let metrics = crate::metrics::MetricsRegistry::new(config.metrics.clone());
        let upstream = futures_util::stream::unfold((), |_| async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Some((
                Ok::<_, std::io::Error>(Bytes::from_static(b": keepalive\n\n")),
                (),
            ))
        });
        let body = proxy_response_body_stream(
            upstream,
            Some(ProxyStreamProtocol::OpenAiResponses),
            true,
            StreamOutput::default(),
            ProxyResponseTimeouts {
                first_event: Duration::from_millis(60),
                idle: Duration::from_secs(1),
                downstream_stall: Duration::from_secs(1),
                max_lifetime: Duration::from_secs(5),
            },
            metrics.clone(),
            ProxyResponseLifecycle {
                _metrics: Some(metrics.proxy_request_started()),
                ..Default::default()
            },
        );

        let chunks = tokio::time::timeout(Duration::from_millis(250), body.collect::<Vec<_>>())
            .await
            .expect("keepalive-only stream must hit the first-event deadline");
        let terminal = chunks
            .last()
            .and_then(|chunk| chunk.as_ref().ok())
            .expect("an SSE timeout must end with a protocol error event");
        assert!(String::from_utf8_lossy(terminal).contains("router_stream_first_event_timeout"));
        let status = metrics.router_status(&proxy).await;
        assert_eq!(status.proxy_inflight, 0);
        assert_eq!(status.proxy_requests_total, 1);
        assert_eq!(status.proxy_stream_first_event_timeout_total, 1);
    }

    #[tokio::test]
    async fn unpolled_response_body_still_releases_on_first_event_timeout() {
        let config = proxy_test_config("unpolled-first-event-timeout");
        let proxy = ProxyRegistry::default();
        let metrics = crate::metrics::MetricsRegistry::new(config.metrics.clone());
        let permit = proxy
            .try_acquire_share_permit(
                "req-unpolled",
                "share-unpolled",
                Some("codex"),
                1,
                Some("user@example.com"),
            )
            .await
            .unwrap();
        let body = proxy_response_body_stream(
            futures_util::stream::pending::<Result<Bytes, std::io::Error>>(),
            Some(ProxyStreamProtocol::OpenAiResponses),
            true,
            StreamOutput::default(),
            ProxyResponseTimeouts {
                first_event: Duration::from_millis(40),
                idle: Duration::from_secs(1),
                downstream_stall: Duration::from_secs(1),
                max_lifetime: Duration::from_secs(5),
            },
            metrics.clone(),
            ProxyResponseLifecycle {
                share: Some(permit),
                _metrics: Some(metrics.proxy_request_started()),
                ..Default::default()
            },
        );

        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(proxy.inflight_by_share().await.is_empty());
        assert_eq!(
            metrics
                .router_status(&proxy)
                .await
                .proxy_stream_first_event_timeout_total,
            1
        );
        drop(body);
    }

    #[tokio::test]
    async fn unpolled_image_response_still_releases_on_first_event_timeout() {
        let config = proxy_test_config("unpolled-image-first-event-timeout");
        let proxy = Arc::new(ProxyRegistry::default());
        let state = proxy_test_state(&config, proxy.clone());
        let permit = proxy
            .try_acquire_share_permit(
                "req-image-unpolled",
                "share-image-unpolled",
                Some("codex"),
                1,
                Some("user@example.com"),
            )
            .await
            .unwrap();
        let body = image_response_body_stream(
            futures_util::stream::pending::<Result<Bytes, std::io::Error>>(),
            "png".into(),
            state.store.clone(),
            config.clone(),
            state.metrics.clone(),
            ProxyResponseTimeouts {
                first_event: Duration::from_millis(40),
                idle: Duration::from_secs(1),
                downstream_stall: Duration::from_secs(1),
                max_lifetime: Duration::from_secs(5),
            },
            ProxyResponseLifecycle {
                share: Some(permit),
                ..Default::default()
            },
            ImageStreamLogMeta {
                request_id: "req-image-unpolled".into(),
                share_id: "share-image-unpolled".into(),
                installation_id: "installation-image-unpolled".into(),
                share_name: "Image Share".into(),
                provider_id: "provider-image".into(),
                provider_name: "Image Provider".into(),
                app_type: "codex".into(),
                model: "gpt-image".into(),
                created_at: Utc::now().timestamp(),
                prompt_preview: None,
                created_by_email: Some("user@example.com".into()),
                client_ip: None,
                user_country: None,
            },
            Instant::now(),
            StatusCode::OK.as_u16(),
        );

        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(proxy.inflight_by_share().await.is_empty());
        drop(body);
        let _ = std::fs::remove_file(&config.database.path);
        let _ = std::fs::remove_file(&config.metrics.db_path);
    }

    #[tokio::test]
    async fn downstream_backpressure_releases_unpolled_response_body() {
        let config = proxy_test_config("downstream-backpressure");
        let proxy = ProxyRegistry::default();
        let metrics = crate::metrics::MetricsRegistry::new(config.metrics.clone());
        let permit = proxy
            .try_acquire_share_permit(
                "req-backpressure",
                "share-backpressure",
                Some("codex"),
                1,
                Some("user@example.com"),
            )
            .await
            .unwrap();
        let upstream = futures_util::stream::unfold(0_u64, |sequence| async move {
            Some((
                Ok::<_, std::io::Error>(Bytes::from(format!("chunk-{sequence}"))),
                sequence + 1,
            ))
        });
        let body = proxy_response_body_stream(
            upstream,
            None,
            false,
            StreamOutput::default(),
            ProxyResponseTimeouts {
                first_event: Duration::from_secs(1),
                idle: Duration::from_secs(1),
                downstream_stall: Duration::from_millis(40),
                max_lifetime: Duration::from_secs(5),
            },
            metrics.clone(),
            ProxyResponseLifecycle {
                share: Some(permit),
                _metrics: Some(metrics.proxy_request_started()),
                ..Default::default()
            },
        );

        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(proxy.inflight_by_share().await.is_empty());
        let status = metrics.router_status(&proxy).await;
        assert_eq!(status.proxy_inflight, 0);
        assert_eq!(status.proxy_requests_total, 1);
        assert_eq!(status.proxy_downstream_stall_timeout_total, 1);
        drop(body);
    }

    #[tokio::test]
    async fn hard_lifetime_releases_even_when_business_data_keeps_arriving() {
        let config = proxy_test_config("hard-lifetime");
        let proxy = ProxyRegistry::default();
        let metrics = crate::metrics::MetricsRegistry::new(config.metrics.clone());
        let permit = proxy
            .try_acquire_share_permit("req-hard", "share-hard", Some("codex"), 1, None)
            .await
            .unwrap();
        let upstream = futures_util::stream::unfold(0_u64, |sequence| async move {
            tokio::time::sleep(Duration::from_millis(2)).await;
            Some((
                Ok::<_, std::io::Error>(Bytes::from(format!("chunk-{sequence}"))),
                sequence + 1,
            ))
        });
        let mut body = Box::pin(proxy_response_body_stream(
            upstream,
            None,
            false,
            StreamOutput::default(),
            ProxyResponseTimeouts {
                first_event: Duration::from_secs(1),
                idle: Duration::from_secs(1),
                downstream_stall: Duration::from_secs(1),
                max_lifetime: Duration::from_millis(50),
            },
            metrics.clone(),
            ProxyResponseLifecycle {
                share: Some(permit),
                ..Default::default()
            },
        ));
        while tokio::time::timeout(Duration::from_millis(150), body.next())
            .await
            .ok()
            .flatten()
            .is_some_and(|chunk| chunk.is_ok())
        {}

        assert!(proxy.inflight_by_share().await.is_empty());
        assert_eq!(
            metrics
                .router_status(&proxy)
                .await
                .proxy_request_hard_timeout_total,
            1
        );
    }

    #[tokio::test]
    async fn non_sse_error_stream_persists_verbatim_body_snapshot() {
        let config = proxy_test_config("error-snapshot-buffered");
        let proxy = Arc::new(ProxyRegistry::default());
        let state = proxy_test_state(&config, proxy);
        state
            .store
            .conn
            .lock()
            .await
            .execute(
                "INSERT INTO shares (
                    share_id, capacity_pool_id, installation_id, share_name,
                    app_type, token_limit, parallel_limit, tokens_used,
                    requests_count, share_status, created_at, expires_at,
                    updated_at
                 ) VALUES (
                    'share-snap', 'pool-snap', 'installation-snap', 'Snap Share',
                    'codex', -1, -1, 0, 0, 'active',
                    '2026-01-01T00:00:00Z', '2099-12-31T23:59:59Z',
                    '2026-01-01T00:00:00Z'
                 )",
                [],
            )
            .expect("insert snapshot share");
        let history_scope = state
            .store
            .conn
            .lock()
            .await
            .query_row(
                "SELECT error_history_scope FROM shares WHERE share_id=?1",
                crate::db::params!["share-snap"],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        let body_bytes = Bytes::from_static(br#"{"error":{"code":"tokenswitch_rate_limited"}}"#);
        let stream = proxy_response_body_stream(
            futures_util::stream::once(async move { Ok::<_, std::io::Error>(body_bytes) }),
            None,
            false,
            StreamOutput::default(),
            ProxyResponseTimeouts {
                first_event: Duration::from_secs(1),
                idle: Duration::from_secs(1),
                downstream_stall: Duration::from_secs(1),
                max_lifetime: Duration::from_secs(5),
            },
            state.metrics.clone(),
            ProxyResponseLifecycle {
                error_snapshot: Some(ShareErrorSnapshotContext {
                    history_scope,
                    store: state.store.clone(),
                    share_id: "share-snap".into(),
                    request_id: Some("req-snap".into()),
                    method: "POST".into(),
                    path: "/v1/responses".into(),
                    content_type: Some("application/json".into()),
                    caller_email: Some("alice@example.com".into()),
                    status_code: 429,
                    is_event_stream: false,
                    request_source: "user".into(),
                }),
                ..Default::default()
            },
        );
        let chunks = stream.collect::<Vec<_>>().await;
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            chunks[0].as_ref().unwrap().as_ref(),
            br#"{"error":{"code":"tokenswitch_rate_limited"}}"#
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        let listed = state
            .store
            .list_share_request_error_snapshots("share-snap")
            .await
            .expect("list snapshots");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].status_code, 429);
        assert_eq!(
            listed[0].body_text,
            r#"{"error":{"code":"tokenswitch_rate_limited"}}"#
        );
        assert_eq!(listed[0].body_capture_reason, "buffered");
        assert_eq!(listed[0].caller_email.as_deref(), Some("alice@example.com"));
        let _ = std::fs::remove_file(&config.database.path);
        let _ = std::fs::remove_file(&config.metrics.db_path);
    }

    #[test]
    fn share_error_snapshot_context_keeps_health_probe_and_test_connection_failures() {
        let config = proxy_test_config("error-snapshot-health-keep");
        let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));

        let snapshot = share_error_snapshot_context(
            &state,
            Some("share-probe"),
            Some(1),
            "GET",
            "/_share-router/health",
            Some("req-probe"),
            None,
            StatusCode::SERVICE_UNAVAILABLE,
            &headers,
            false,
            "health_probe",
        )
        .expect("health probe failure should snapshot");
        assert_eq!(snapshot.share_id, "share-probe");
        assert_eq!(snapshot.path, "/_share-router/health");
        assert_eq!(snapshot.status_code, 503);
        assert_eq!(snapshot.request_source, "health_probe");

        let snapshot = share_error_snapshot_context(
            &state,
            Some("share-test"),
            Some(1),
            "POST",
            "/v1/messages",
            Some("req-test"),
            None,
            StatusCode::TOO_MANY_REQUESTS,
            &headers,
            false,
            "dashboard_test",
        )
        .expect("dashboard test-connection failure should snapshot");
        assert_eq!(snapshot.path, "/v1/messages");
        assert_eq!(snapshot.status_code, 429);
        assert_eq!(snapshot.request_source, "dashboard_test");
        assert!(
            share_error_snapshot_context(
                &state,
                Some("share-ok"),
                Some(1),
                "GET",
                "/_share-router/health",
                None,
                None,
                StatusCode::NO_CONTENT,
                &headers,
                false,
                "health_probe",
            )
            .is_none()
        );

        let _ = std::fs::remove_file(&config.database.path);
        let _ = std::fs::remove_file(&config.metrics.db_path);
    }

    #[tokio::test]
    async fn sse_error_stream_does_not_buffer_body() {
        let config = proxy_test_config("error-snapshot-sse");
        let proxy = Arc::new(ProxyRegistry::default());
        let state = proxy_test_state(&config, proxy);
        state
            .store
            .conn
            .lock()
            .await
            .execute(
                "INSERT INTO shares (
                    share_id, capacity_pool_id, installation_id, share_name,
                    app_type, token_limit, parallel_limit, tokens_used,
                    requests_count, share_status, created_at, expires_at,
                    updated_at
                 ) VALUES (
                    'share-sse', 'pool-sse', 'installation-sse', 'SSE Share',
                    'codex', -1, -1, 0, 0, 'active',
                    '2026-01-01T00:00:00Z', '2099-12-31T23:59:59Z',
                    '2026-01-01T00:00:00Z'
                 )",
                [],
            )
            .expect("insert sse share");
        let history_scope = state
            .store
            .conn
            .lock()
            .await
            .query_row(
                "SELECT error_history_scope FROM shares WHERE share_id=?1",
                crate::db::params!["share-sse"],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        let body_bytes = Bytes::from_static(b"data: nope\n\n");
        let stream = proxy_response_body_stream(
            futures_util::stream::once(async move { Ok::<_, std::io::Error>(body_bytes) }),
            None,
            true,
            StreamOutput::default(),
            ProxyResponseTimeouts {
                first_event: Duration::from_secs(1),
                idle: Duration::from_secs(1),
                downstream_stall: Duration::from_secs(1),
                max_lifetime: Duration::from_secs(5),
            },
            state.metrics.clone(),
            ProxyResponseLifecycle {
                error_snapshot: Some(ShareErrorSnapshotContext {
                    history_scope,
                    store: state.store.clone(),
                    share_id: "share-sse".into(),
                    request_id: Some("req-sse".into()),
                    method: "POST".into(),
                    path: "/v1/responses".into(),
                    content_type: Some("text/event-stream".into()),
                    caller_email: None,
                    status_code: 429,
                    is_event_stream: true,
                    request_source: "user".into(),
                }),
                ..Default::default()
            },
        );
        let _ = stream.collect::<Vec<_>>().await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        let listed = state
            .store
            .list_share_request_error_snapshots("share-sse")
            .await
            .expect("list sse snapshots");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].body_capture_reason, "sse_not_buffered");
        assert_eq!(listed[0].body_text, "");
        let _ = std::fs::remove_file(&config.database.path);
        let _ = std::fs::remove_file(&config.metrics.db_path);
    }

    #[tokio::test]
    async fn rejected_history_keeps_an_error_record_without_the_upstream_text() {
        let config = proxy_test_config("error-snapshot-history");
        let proxy = Arc::new(ProxyRegistry::default());
        let state = proxy_test_state(&config, proxy);
        state
            .store
            .conn
            .lock()
            .await
            .execute(
                "INSERT INTO shares (
                    share_id, capacity_pool_id, installation_id, share_name,
                    app_type, token_limit, parallel_limit, tokens_used,
                    requests_count, share_status, created_at, expires_at,
                    updated_at
                 ) VALUES (
                    'share-history', 'pool-history', 'installation-history', 'History Share',
                    'codex', -1, -1, 0, 0, 'active',
                    '2026-01-01T00:00:00Z', '2099-12-31T23:59:59Z',
                    '2026-01-01T00:00:00Z'
                 )",
                [],
            )
            .expect("insert history share");
        let history_scope = state
            .store
            .conn
            .lock()
            .await
            .query_row(
                "SELECT error_history_scope FROM shares WHERE share_id=?1",
                crate::db::params!["share-history"],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        let body_bytes = Bytes::from_static(
            br#"{"error":{"code":"invalid_encrypted_content","message":"upstream secret"}}"#,
        );
        let stream = proxy_response_body_stream(
            futures_util::stream::once(async move { Ok::<_, std::io::Error>(body_bytes) }),
            None,
            false,
            StreamOutput::default(),
            ProxyResponseTimeouts {
                first_event: Duration::from_secs(1),
                idle: Duration::from_secs(1),
                downstream_stall: Duration::from_secs(1),
                max_lifetime: Duration::from_secs(5),
            },
            state.metrics.clone(),
            ProxyResponseLifecycle {
                error_snapshot: Some(ShareErrorSnapshotContext {
                    history_scope,
                    store: state.store.clone(),
                    share_id: "share-history".into(),
                    request_id: Some("req-history".into()),
                    method: "POST".into(),
                    path: "/v1/responses".into(),
                    content_type: Some("application/json".into()),
                    caller_email: None,
                    status_code: 400,
                    is_event_stream: false,
                    request_source: "user".into(),
                }),
                ..Default::default()
            },
        );
        let _ = stream.collect::<Vec<_>>().await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        let listed = state
            .store
            .list_share_request_error_snapshots("share-history")
            .await
            .expect("list history snapshots");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].body_capture_reason, "buffered");
        assert_eq!(
            listed[0].body_text,
            r#"{"error":{"code":"invalid_encrypted_content"}}"#
        );
        let _ = std::fs::remove_file(&config.database.path);
        let _ = std::fs::remove_file(&config.metrics.db_path);
    }

    #[tokio::test]
    async fn manual_release_is_cancelling_and_idempotent() {
        let proxy = ProxyRegistry::default();
        let permit = proxy
            .try_acquire_share_permit(
                "req-manual",
                "share-manual",
                Some("claude"),
                1,
                Some("user@example.com"),
            )
            .await
            .unwrap();
        let cancellation = permit.cancellation_token();

        let released =
            proxy.force_release_share_requests(Some("req-manual"), None, "operator recovery");
        assert_eq!(released.len(), 1);
        assert_eq!(released[0].reason, "operator recovery");
        assert!(cancellation.is_cancelled());
        assert!(proxy.inflight_by_share().await.is_empty());
        assert!(
            proxy
                .force_release_share_requests(Some("req-manual"), None, "repeat")
                .is_empty()
        );
        drop(permit);
        assert!(proxy.inflight_by_share().await.is_empty());
    }

    #[tokio::test]
    async fn response_pump_and_watchdog_share_one_release_owner() {
        let proxy = ProxyRegistry::default();
        let watchdog_permit = proxy
            .try_acquire_share_permit("req-watchdog", "share-a", Some("codex"), 1, None)
            .await
            .unwrap();
        let mut watchdog_lifecycle = Some(ProxyResponseLifecycle {
            share: Some(watchdog_permit),
            ..Default::default()
        });
        let keyed_permit = proxy
            .free_share_ip_limiter
            .try_acquire("127.0.0.1", 1)
            .await
            .unwrap();
        watchdog_lifecycle
            .as_ref()
            .and_then(|lifecycle| lifecycle.share.as_ref())
            .unwrap()
            .register_keyed_permit(&keyed_permit);
        assert_eq!(
            proxy
                .free_share_ip_limiter
                .snapshot()
                .await
                .get("127.0.0.1"),
            Some(&1)
        );
        assert_eq!(
            proxy
                .force_release_share_requests(Some("req-watchdog"), None, "watchdog")
                .len(),
            1
        );
        assert!(proxy.free_share_ip_limiter.snapshot().await.is_empty());
        assert!(!finish_proxy_response_lifecycle(&mut watchdog_lifecycle));
        drop(keyed_permit);

        let pump_permit = proxy
            .try_acquire_share_permit("req-pump", "share-a", Some("codex"), 1, None)
            .await
            .unwrap();
        let mut pump_lifecycle = Some(ProxyResponseLifecycle {
            share: Some(pump_permit),
            ..Default::default()
        });
        let pump_keyed_permit = proxy
            .free_share_ip_limiter
            .try_acquire("127.0.0.2", 1)
            .await
            .unwrap();
        pump_lifecycle
            .as_ref()
            .and_then(|lifecycle| lifecycle.share.as_ref())
            .unwrap()
            .register_keyed_permit(&pump_keyed_permit);
        assert!(finish_proxy_response_lifecycle(&mut pump_lifecycle));
        assert!(!finish_proxy_response_lifecycle(&mut pump_lifecycle));
        assert!(proxy.inflight_by_share().await.is_empty());
        assert!(proxy.free_share_ip_limiter.snapshot().await.is_empty());
        drop(pump_keyed_permit);
    }

    #[tokio::test]
    async fn response_headers_switch_watchdog_to_first_event_deadline() {
        let proxy = ProxyRegistry::default();
        let permit = proxy
            .try_acquire_share_permit("req-first-event", "share-a", Some("codex"), 1, None)
            .await
            .unwrap();
        permit.mark_response_headers_received();
        {
            let mut requests = proxy.share_requests.lock();
            let entry = requests.running.values_mut().next().unwrap();
            entry.phase_started_at = Instant::now() - Duration::from_secs(6);
        }
        let config = crate::config::ProxyStreamConfig {
            response_header_timeout_secs: 5,
            first_event_timeout_secs: 600,
            ..Default::default()
        };
        assert!(proxy.release_stale_share_requests(&config).is_empty());

        {
            let mut requests = proxy.share_requests.lock();
            let entry = requests.running.values_mut().next().unwrap();
            entry.phase_started_at = Instant::now() - Duration::from_secs(601);
        }
        let released = proxy.release_stale_share_requests(&config);
        assert_eq!(released.len(), 1);
        assert_eq!(released[0].reason, "first_event_timeout");
        drop(permit);
    }

    #[tokio::test]
    async fn openai_persistent_watchdog_preserves_hard_deadline_and_normal_requests() {
        let mut body = serde_json::json!({"model":"gpt-6.3-astra","reasoning":{"experimental":{"persistent":{"deadline":"24h"}}},"tools":[{"type":"clock"}]});
        assert!(persistent_request(body.to_string().as_bytes()));
        let bytes = Bytes::from(zstd::stream::encode_all(body.to_string().as_bytes(), 1).unwrap());
        let mut request = Request::builder()
            .header(header::CONTENT_ENCODING, "zstd")
            .body(Body::empty())
            .unwrap();
        let context = BodyContext::attach(&mut request, "127.0.0.1:1999".parse().unwrap());
        assert!(
            persistent_candidate_body(
                &bytes,
                request.headers(),
                &context,
                &ProxyStreamConfig::default(),
                &Arc::new(BodyBudget::default())
            )
            .await
        );
        body["reasoning"]["effort"] = serde_json::json!("persistent");
        assert!(!persistent_request(body.to_string().as_bytes()));
        assert!(!persistent_request(
            serde_json::json!({"input":body}).to_string().as_bytes()
        ));
        let proxy = ProxyRegistry::default();
        let permit = proxy
            .try_acquire_share_permit("req-persistent", "share-1", Some("codex"), -1, None)
            .await
            .unwrap();
        let config = crate::config::ProxyStreamConfig {
            response_header_timeout_secs: 10,
            first_event_timeout_secs: 10,
            idle_timeout_secs: 15,
            max_request_lifetime_secs: 1000,
            ..Default::default()
        };
        permit.persistent_reasoning(true);
        let mut entry = proxy
            .share_requests
            .lock()
            .running
            .values()
            .next()
            .unwrap()
            .clone();
        let at = entry.started_at;
        for phase in [
            ShareRequestPhase::AwaitingResponseHeaders,
            ShareRequestPhase::AwaitingFirstEvent,
            ShareRequestPhase::Streaming,
        ] {
            entry.phase = phase;
            assert_eq!(
                stale_share_request_reason(&entry, &config, at + Duration::from_secs(599)),
                None
            );
            assert_eq!(
                stale_share_request_reason(&entry, &config, at + Duration::from_secs(1000)),
                Some("hard_lifetime_timeout")
            );
            entry.persistent_reasoning = false;
            assert!(
                stale_share_request_reason(&entry, &config, at + Duration::from_secs(16)).is_some()
            );
            entry.persistent_reasoning = true;
        }
    }

    #[tokio::test]
    async fn watchdog_releases_each_stale_phase_once() {
        let proxy = ProxyRegistry::default();
        let permits = vec![
            proxy
                .try_acquire_share_permit("req-headers", "share-a", Some("codex"), -1, None)
                .await
                .unwrap(),
            proxy
                .try_acquire_share_permit("req-first", "share-a", Some("codex"), -1, None)
                .await
                .unwrap(),
            proxy
                .try_acquire_share_permit("req-idle", "share-a", Some("codex"), -1, None)
                .await
                .unwrap(),
            proxy
                .try_acquire_share_permit("req-hard", "share-a", Some("codex"), -1, None)
                .await
                .unwrap(),
        ];
        let now = Instant::now();
        {
            let mut requests = proxy.share_requests.lock();
            for entry in requests.running.values_mut() {
                match entry.request_id.as_str() {
                    "req-headers" => entry.phase_started_at = now - Duration::from_secs(121),
                    "req-first" => {
                        entry.phase = ShareRequestPhase::AwaitingFirstEvent;
                        entry.phase_started_at = now - Duration::from_secs(121);
                    }
                    "req-idle" => {
                        entry.phase = ShareRequestPhase::Streaming;
                        entry.last_progress_at = now - Duration::from_secs(901);
                    }
                    "req-hard" => entry.started_at = now - Duration::from_secs(7_201),
                    _ => unreachable!(),
                }
            }
        }

        let mut reasons = proxy
            .release_stale_share_requests(&crate::config::ProxyStreamConfig::default())
            .into_iter()
            .map(|released| released.reason)
            .collect::<Vec<_>>();
        reasons.sort();
        assert_eq!(
            reasons,
            vec![
                "business_idle_timeout",
                "first_event_timeout",
                "hard_lifetime_timeout",
                "response_header_timeout",
            ]
        );
        assert!(proxy.inflight_by_share().await.is_empty());
        assert!(
            proxy
                .release_stale_share_requests(&crate::config::ProxyStreamConfig::default())
                .is_empty()
        );
        for permit in permits {
            assert!(permit.cancellation_token().is_cancelled());
            drop(permit);
        }
    }

    #[tokio::test]
    async fn request_body_and_response_header_reads_are_bounded() {
        // Body first-byte/idle/hard deadlines have independent virtual-clock
        // coverage in proxy_request_body::tests.
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            futures_util::future::pending::<()>().await;
        });
        let client = reqwest::Client::new();
        let result = send_proxy_upstream_request(
            client.get(format!("http://{address}/pending")),
            Duration::from_millis(30),
            None,
            None,
        )
        .await;
        assert!(matches!(
            result,
            Err(ProxyUpstreamRequestError::ResponseHeaderTimeout)
        ));
        server.abort();

        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let result = send_proxy_upstream_request(
            client.get("http://127.0.0.1:1/cancelled"),
            Duration::from_secs(1),
            Some(cancellation),
            None,
        )
        .await;
        assert!(matches!(result, Err(ProxyUpstreamRequestError::Cancelled)));
    }

    #[tokio::test]
    async fn upstream_error_body_reads_are_size_bounded_and_cancellable() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().fallback(any(|| async { "oversized error body" })),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::new();
        let response = client
            .get(format!("http://{address}/large"))
            .send()
            .await
            .unwrap();
        assert!(matches!(
            read_proxy_upstream_body(
                response,
                4,
                Duration::from_secs(1),
                CancellationToken::new(),
            )
            .await,
            Err(ProxyUpstreamBodyReadError::TooLarge)
        ));

        let response = client
            .get(format!("http://{address}/cancelled"))
            .send()
            .await
            .unwrap();
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        assert!(matches!(
            read_proxy_upstream_body(response, 1024, Duration::from_secs(1), cancellation).await,
            Err(ProxyUpstreamBodyReadError::Cancelled)
        ));
        server.abort();
    }

    #[test]
    fn direct_share_proxy_path_still_rejects_unknown_paths() {
        assert!(!is_allowed_direct_share_proxy_path("/health"));
        assert!(!is_allowed_direct_share_proxy_path("/settings"));
    }

    #[test]
    fn unified_model_test_probe_rejects_wildcard_and_encodes_gemini_paths() {
        assert!(build_user_model_route_test_probe("codex", "*").is_err());
        assert!(build_user_model_route_test_probe("claude", " ").is_err());
        assert!(build_user_model_route_test_probe("palm", "gemini-pro").is_err());

        let gemini =
            build_user_model_route_test_probe("gemini", "publishers/google/gemini:pro?mode#one")
                .expect("gemini probe");
        assert_eq!(
            gemini.path,
            "/v1beta/models/publishers%2Fgoogle%2Fgemini%3Apro%3Fmode%23one:generateContent"
        );
        assert!(gemini.body.contains("Hello"));

        let curl = unified_model_test_curl("https://api.example.com/", &gemini);
        assert!(curl.contains("https://api.example.com/v1beta/models/"));
        assert!(curl.contains("x-goog-api-key: <YOUR_API_KEY>"));
        assert!(!curl.contains("\"https://api.example.com/"));
        assert!(curl.contains(" -d '"));
    }

    #[test]
    fn unified_model_test_curl_shell_quotes_the_json_body() {
        let probe = build_user_model_route_test_probe("codex", "owner's-model").expect("codex");
        let curl = unified_model_test_curl("https://api.example.com", &probe);
        assert!(curl.contains("/v1/responses"));
        assert!(curl.contains("Authorization: Bearer <YOUR_API_KEY>"));
        assert!(curl.contains("owner's-model") || curl.contains("owner'\"'\"'s-model"));
        assert!(!curl.contains(r#"-d "{\"model\""#));

        let claude = build_user_model_route_test_probe("claude", "claude-opus-4").expect("claude");
        let claude_curl = unified_model_test_curl("https://api.example.com", &claude);
        assert!(claude_curl.contains("anthropic-version: 2023-06-01"));
        assert!(claude_curl.contains("x-api-key: <YOUR_API_KEY>"));
    }

    #[test]
    fn ordinary_downstream_auth_status_is_not_a_share_abuse_signal() {
        let headers = HeaderMap::new();
        assert_eq!(share_abuse_signal(StatusCode::FORBIDDEN, &headers), None);
        assert_eq!(share_abuse_signal(StatusCode::UNAUTHORIZED, &headers), None);
    }

    #[test]
    fn share_abuse_signal_requires_typed_scope_and_allowlisted_reason() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-tokenswitch-error-code",
            HeaderValue::from_static("tokenswitch_share_client_abuse"),
        );
        headers.insert(
            "x-tokenswitch-error-scope",
            HeaderValue::from_static("share"),
        );
        headers.insert(
            "x-tokenswitch-abuse-reason",
            HeaderValue::from_static("invalid_share_client_credential"),
        );
        assert_eq!(
            share_abuse_signal(StatusCode::FORBIDDEN, &headers),
            Some("invalid_share_client_credential")
        );

        headers.insert(
            "x-tokenswitch-abuse-reason",
            HeaderValue::from_static("provider_forbidden"),
        );
        assert_eq!(share_abuse_signal(StatusCode::FORBIDDEN, &headers), None);
    }
}

fn mask_token(token: &str) -> String {
    if token.len() <= 8 {
        return "*".repeat(token.len());
    }
    format!("{}...{}", &token[..4], &token[token.len() - 4..])
}

pub(crate) fn subdomain_for_host(host: &str, tunnel_domain: &str) -> Option<String> {
    let host = parse_authority(host)?;
    let tunnel = parse_authority(tunnel_domain)?;
    if let Some(tunnel_port) = tunnel.port {
        if host.port != Some(tunnel_port) {
            return None;
        }
    }
    let suffix = format!(".{}", tunnel.host);
    if !host.host.ends_with(&suffix) {
        return None;
    }
    let subdomain = host.host.trim_end_matches(&suffix);
    if subdomain.is_empty() || subdomain.contains('.') {
        return None;
    }
    Some(subdomain.to_string())
}

fn host_matches_tunnel_domain(host: &str, tunnel_domain: &str) -> bool {
    let Some(host) = parse_authority(host) else {
        return false;
    };
    let Some(tunnel) = parse_authority(tunnel_domain) else {
        return false;
    };
    if let Some(tunnel_port) = tunnel.port {
        if host.port != Some(tunnel_port) {
            return false;
        }
    }
    host.host == tunnel.host || host.host.ends_with(&format!(".{}", tunnel.host))
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedAuthority {
    host: String,
    port: Option<u16>,
}

fn parse_authority(value: &str) -> Option<ParsedAuthority> {
    let value = value.trim().trim_end_matches('/').to_ascii_lowercase();
    if value.is_empty() {
        return None;
    }
    let authority = if value.starts_with("http://") || value.starts_with("https://") {
        let url = url::Url::parse(&value).ok()?;
        let host = url.host_str()?.trim_end_matches('.').to_string();
        return Some(ParsedAuthority {
            host,
            port: url.port(),
        });
    } else {
        value.split('/').next()?.to_string()
    };

    if authority.starts_with('[') {
        let end = authority.find(']')?;
        let host = authority[..=end].trim_end_matches('.').to_string();
        let port = authority[end + 1..]
            .strip_prefix(':')
            .and_then(|port| port.parse::<u16>().ok());
        return Some(ParsedAuthority { host, port });
    }

    match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|ch| ch.is_ascii_digit()) => Some(ParsedAuthority {
            host: host.trim_end_matches('.').to_string(),
            port: port.parse::<u16>().ok(),
        }),
        _ => Some(ParsedAuthority {
            host: authority.trim_end_matches('.').to_string(),
            port: None,
        }),
    }
}
