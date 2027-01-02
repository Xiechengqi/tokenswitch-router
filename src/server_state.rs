use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use resend_rs::Resend;
use tokio::sync::{Mutex, RwLock, broadcast};
use tokio::time::Instant as CacheInstant;

use crate::abuse::{AbuseTracker, ShareAbuseTracker};
use crate::admin::settings::SettingsRuntimeSnapshot;
use crate::admin::upgrade::SharedUpgradeRegistry;
use crate::alerting::AlertingService;
use crate::api::dashboard_patch::{EncodedPatch, Fingerprint};
use crate::client_logs::ClientLogAccessLimiter;
use crate::clock_health::ClockHealthService;
use crate::config::Config;
use crate::dynamic_settings::DynamicSettings;
use crate::error::AppError;
use crate::ip_blacklist_stats::IpBlacklistStats;
use crate::metrics::MetricsRegistry;
use crate::models::{ResendUsageResponse, ShareEditAvailableEvent};
use crate::proxy::ProxyRegistry;
use crate::recent_traffic::RecentTraffic;
use crate::registration_admission::RegistrationAdmissionLimiter;
use crate::scheduling_signals::OverrideStore;
use crate::store::AppStore;

#[derive(Clone)]
pub struct ServerState {
    pub federation: Arc<crate::federation::Federation>,
    pub config: Config,
    pub server_geo: ServerGeo,
    pub store: AppStore,
    /// Router-owned, file-backed audit events uploaded by Server installations.
    pub server_logs: Arc<crate::server_logs::ServerLogStore>,
    /// Bounds on-demand Client log reads without retaining log content.
    pub client_logs: Arc<ClientLogAccessLimiter>,
    pub proxy: Arc<ProxyRegistry>,
    /// Shared HTTP client for proxied tunnel traffic. It keeps connection pools
    /// bounded and avoids allocating a new client for every request.
    pub proxy_http: reqwest::Client,
    pub resend: Option<Arc<Resend>>,
    pub resend_usage_cache: Arc<Mutex<Option<ResendUsageCache>>>,
    pub dynamic: Arc<RwLock<DynamicSettings>>,
    /// Cached, single-flight GitHub validator for the tokenswitch-client release
    /// selected by the dynamic Client installation setting.
    pub client_server_release_validator:
        Arc<crate::client_server_release::ClientServerReleaseValidator>,
    /// SSH host key 指纹（`SHA256:<base64-nopad>` 格式），在 /lease 响应中回传给客户端。
    pub ssh_host_fingerprint: Option<String>,
    /// Serializes conflicting Client Market lifecycle actions per installation.
    pub client_market_actions: Arc<crate::client_market_coordination::ClientMarketActionLocks>,
    /// Ensures Client subdomain takeover reconciliation has only one active worker.
    pub client_subdomain_takeover_recovery_running: Arc<std::sync::atomic::AtomicBool>,
    /// Serializes external billing suspend/resume/terminate effects across API and worker tasks.
    pub market_wallet_controls: Arc<Mutex<()>>,
    /// Independent encrypted DujiaoPay credentials and signed API client.
    pub market_payments: Arc<crate::market_payments::MarketPaymentsRuntime>,
    /// Request moderation rules, guard model and counters.
    pub request_moderation: Arc<crate::request_moderation::ModerationRuntime>,
    /// In-memory rolling tracker of proxy traffic by user origin. Drives the dashboard
    /// "demand" overlay and burst-arc animation; not persisted across restarts.
    pub recent_traffic: RecentTraffic,
    /// Bounded admission control for failed API key lookups.
    pub abuse: Arc<AbuseTracker>,
    /// Share-scoped client abuse windows and the hot cache of persisted active bans.
    pub share_abuse: Arc<ShareAbuseTracker>,
    /// In-memory aggregation for blocked IP blacklist requests. Flushed to logs periodically.
    pub ip_blacklist_stats: Arc<IpBlacklistStats>,
    /// Single-flight upgrade orchestrator with SSE log fan-out.
    pub upgrade_registry: SharedUpgradeRegistry,
    /// Fan-out control channel for online tokenswitch-client clients. Events are wake-ups only;
    /// clients still pull signed pending edits before applying anything.
    pub share_edit_events: broadcast::Sender<ShareEditAvailableEvent>,
    /// Path to the live env file (also the apply target).
    pub env_path: PathBuf,
    /// Immutable boot-time values used to distinguish live settings from
    /// persisted values waiting for a restart.
    pub settings_runtime: SettingsRuntimeSnapshot,
    /// When the process started; powers the uptime value on /v1/admin/version.
    pub start_instant: Instant,
    pub(crate) recovery: Arc<crate::share_daily::Recovery>,
    /// Per-owner penalty multipliers seeded by market 429/rate-limit feedback.
    /// Decays via TTL; never persisted.
    pub scheduling_overrides: Arc<OverrideStore>,
    /// Separate metrics collector/store for host, router, and LLM observability.
    pub metrics: Arc<MetricsRegistry>,
    /// Independent external-reference clock monitor used by ingress diagnostics.
    pub clock_health: Arc<ClockHealthService>,
    /// Persistent operator incidents and channel-neutral delivery outbox.
    pub alerting: Arc<AlertingService>,
    /// Bounded in-memory admission limiter for the public installation registration endpoint.
    pub registration_admission: Arc<RegistrationAdmissionLimiter>,
    /// Short-lived `/v1/dashboard` snapshots. A user write bumps the generation
    /// and drops every viewer's copy so the next poll rebuilds.
    pub dashboard_cache: Arc<DashboardSnapshotCache>,
    pub(crate) board_history: Arc<crate::store::BoardHistoryCache>,
}

#[derive(Default)]
pub struct DashboardSnapshotCache {
    inner: StdMutex<DashboardSnapshots>,
}

#[derive(Default)]
struct DashboardSnapshots {
    generation: u64,
    entries: VecDeque<DashboardSnapshotCacheEntry>,
    history: VecDeque<(String, Arc<Fingerprint>)>,
    builders: HashMap<String, Weak<Mutex<()>>>,
}

struct DashboardSnapshotCacheEntry {
    viewer_key: String,
    expires_at: CacheInstant,
    snapshot: DashboardSnapshot,
}

#[derive(Clone, Default)]
pub(crate) struct DashboardSnapshot {
    pub body: Bytes,
    pub gzip: Option<Bytes>,
    pub etag: String,
    pub patches: Arc<[EncodedPatch]>,
    pub fingerprint: Option<Arc<Fingerprint>>,
}

impl DashboardSnapshot {
    pub(crate) fn new(body: Bytes, etag: String) -> Self {
        Self {
            gzip: Self::compress(&body),
            body,
            etag,
            ..Self::default()
        }
    }

    pub(crate) fn compress(source: &[u8]) -> Option<Bytes> {
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(5));
        encoder.write_all(source).ok()?;
        encoder.finish().ok().map(Bytes::from)
    }
}

impl DashboardSnapshotCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn inner(&self) -> MutexGuard<'_, DashboardSnapshots> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn generation(&self) -> u64 {
        self.inner().generation
    }

    pub fn invalidate(&self) -> u64 {
        let mut inner = self.inner();
        inner.generation += 1;
        inner.entries.clear();
        inner.generation
    }

    pub(crate) fn fingerprints(&self, viewer_key: &str) -> Vec<Arc<Fingerprint>> {
        self.inner()
            .history
            .iter()
            .filter(|(key, _)| key == viewer_key)
            .map(|(_, fingerprint)| fingerprint.clone())
            .collect()
    }

    pub(crate) fn get(&self, viewer_key: &str) -> Option<DashboardSnapshot> {
        let inner = self.inner();
        let now = CacheInstant::now();
        let entry = inner
            .entries
            .iter()
            .find(|entry| entry.viewer_key == viewer_key && entry.expires_at > now)?;
        Some(entry.snapshot.clone())
    }

    /// A snapshot started before a write must not repopulate the cache.
    pub(crate) fn insert_if_current(
        &self,
        generation: u64,
        viewer_key: String,
        mut snapshot: DashboardSnapshot,
    ) -> bool {
        let mut inner = self.inner();
        // Even a build overtaken by a write goes back to its caller.
        if let Some(fingerprint) = snapshot.fingerprint.take() {
            let history = &mut inner.history;
            history.retain(|(key, old)| *key != viewer_key || old.base != fingerprint.base);
            let mut viewer = history
                .iter()
                .enumerate()
                .filter(|(_, (key, _))| *key == viewer_key);
            if let Some((oldest, _)) = viewer.nth_back(3) {
                history.remove(oldest);
            }
            if history.len() == 64 {
                history.pop_front();
            }
            history.push_back((viewer_key.clone(), fingerprint));
        }
        if generation != inner.generation {
            return false;
        }
        let now = CacheInstant::now();
        // TTL starts at completion, so it must be shorter than the page's 5-second poll interval.
        let ttl = Duration::from_secs(if viewer_key == "anonymous" { 4 } else { 2 });
        inner
            .entries
            .retain(|entry| entry.expires_at > now && entry.viewer_key != viewer_key);
        if inner.entries.len() >= 16 {
            inner.entries.pop_front();
        }
        inner.entries.push_back(DashboardSnapshotCacheEntry {
            viewer_key,
            expires_at: now + ttl,
            snapshot,
        });
        true
    }

    pub(crate) async fn get_or_build(
        &self,
        viewer_key: String,
        build: impl Future<Output = Result<DashboardSnapshot, AppError>>,
    ) -> Result<DashboardSnapshot, AppError> {
        if let Some(hit) = self.get(&viewer_key) {
            return Ok(hit);
        }
        // Only builders and their waiters keep a viewer's lock alive.
        let lock = {
            let mut inner = self.inner();
            inner.builders.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = inner.builders.get(&viewer_key).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(Mutex::new(()));
                inner
                    .builders
                    .insert(viewer_key.clone(), Arc::downgrade(&lock));
                lock
            }
        };
        let _builder = lock.lock().await;
        if let Some(hit) = self.get(&viewer_key) {
            return Ok(hit);
        }
        let generation = self.generation();
        let snapshot = build.await?;
        self.insert_if_current(generation, viewer_key, snapshot.clone());
        Ok(snapshot)
    }
}

#[derive(Debug, Clone)]
pub struct ResendUsageCache {
    pub fetched_at_unix_secs: i64,
    pub value: ResendUsageResponse,
}

#[derive(Debug, Clone)]
pub struct ServerGeo {
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}
