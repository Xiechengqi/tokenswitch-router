mod abuse;
mod account_credits;
mod admin;
mod agent_audit;
mod agent_detect;
mod alerting;
mod api;
mod bark;
mod cf;
mod client_chat;
mod client_clock;
mod client_logs;
mod client_market_audit;
mod client_market_coordination;
mod client_market_termination;
mod client_meta;
mod client_server_release;
mod client_subdomain_takeover;
mod client_web_probe;
mod clock_health;
mod config;
mod ctl_client;
mod database_backup;
mod database_lock;
mod database_restore;
mod database_watch;
mod db;
mod debug_capture;
mod dynamic_settings;
mod email_health;
mod embed_usage;
mod entry_health;
mod error;
mod fd;
mod federation;
mod gemini_ingress;
mod geo;
mod http_listener;
mod ingress_context;
mod ip_blacklist_stats;
mod key_errors;
mod market_access;
mod market_alerts;
mod market_claims;
mod market_client_trials;
mod market_commission;
mod market_common;
mod market_earning_conversions;
mod market_finance;
mod market_finance_auth;
mod market_fx;
mod market_guide;
mod market_notifications;
mod market_payments;
mod market_platform_contracts;
mod market_provider_contacts;
mod market_provider_finance;
mod market_provider_identity;
mod market_provider_rank;
mod market_providers;
mod market_reconcile;
mod market_risk;
mod market_security;
mod market_service_disputes;
mod market_share_trials;
mod market_todos;
mod market_trial_policy;
mod market_vouchers;
mod market_wallet;
mod market_wallet_policy;
mod market_wallet_transfers;
mod metrics;
mod model_price_catalog;
mod model_pricing;
mod model_route_runtime;
mod model_route_traffic;
mod models;
mod namespace;
mod notification_channels;
mod notification_compose;
mod notification_kinds;
mod notifications;
mod online_client_market;
mod online_client_seller_summary;
mod process_lock;
mod provider_presentation;
mod proxy;
mod proxy_request_body;
mod proxy_stream;
mod public_hosts;
mod recent_traffic;
mod registration_admission;
mod request_model_filter;
mod request_moderation;
mod route_affinity;
mod route_answers;
mod route_breaker;
mod router_log;
mod run_health;
mod scheduling_signals;
mod schema;
mod secret_protection;
mod secret_ring;
mod secure_file;
mod server_logs;
mod server_state;
mod service_activity;
mod share_account_identity;
mod share_capabilities;
mod share_daily;
mod share_favorites;
mod share_market;
mod share_market_audit;
mod share_market_termination;
mod share_market_termination_contract;
mod share_market_value_usage;
mod share_model_health;
mod share_route_probe;
mod share_value_pricing;
mod share_value_quotas;
mod shutdown;
mod ssh;
#[cfg(test)]
mod stack_budget;
mod startup_config;
mod store;
mod subscription_usage;
mod supplier_prices;
mod telegram;
#[cfg(test)]
mod test_support;
mod token_market;
mod tunnel_http;
mod usage_account;
mod user_cli;
mod user_notification_health;
mod user_notifications;

use std::collections::HashSet;
use std::env;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use anyhow::Result;
use futures_util::{StreamExt, stream};
use proxy::{ProxyRegistry, RouteAvailability};
use resend_rs::Resend;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, RwLock, broadcast, watch};
use tracing::info;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;
use uuid::Uuid;

use crate::abuse::{AbuseTracker, ShareAbuseTracker};
use crate::config::{Config, DatabaseMode, ensure_default_env_file, load_env_file};
use crate::dynamic_settings::DynamicSettings;
use crate::ip_blacklist_stats::{IpBlacklistStats, format_top_counts};
use crate::metrics::MetricsRegistry;
use crate::models::ShareRuntimeSnapshotResponse;
use crate::recent_traffic::RecentTraffic;
use crate::registration_admission::RegistrationAdmissionLimiter;
use crate::scheduling_signals::OverrideStore;
use crate::startup_config::{StartupConfigMode, ensure_startup_config};
use crate::store::{
    AppStore, RouteHealthStatus, RouteIntentKind, ShareRouteTarget,
    fetch_share_runtime_snapshot_from_route,
};

pub use crate::server_state::{ResendUsageCache, ServerGeo, ServerState};

const APP_NAME: &str = "tokenswitch-router";
const ROUTE_HEALTH_PROBE_CONCURRENCY: usize = 16;
const SHARE_RUNTIME_REFRESH_CONCURRENCY: usize = 16;
/// Rebuild horizon for the public usage rollup. One day of slack past the
/// 30-day public window so a bucket is never missed at the boundary.
const USAGE_ROLLUP_WINDOW_DAYS: u32 = 31;

/// glibc gives every busy thread its own heap, up to eight per core, and each
/// keeps the memory of its largest burst. Four shared heaps hold 40 % less
/// under the same load and are as fast. `MALLOC_ARENA_MAX` still wins.
fn limit_heaps() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if env::var_os("MALLOC_ARENA_MAX").is_none() {
        // SAFETY: plain setting, made before any other thread starts.
        unsafe { libc::mallopt(libc::M_ARENA_MAX, 4) };
    }
}

fn main() -> Result<()> {
    limit_heaps();
    // 4 MiB is headroom only. The real paths must pass on a 1.25 MiB worker.
    let stack_size = env::var("RUST_MIN_STACK")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or_default()
        .max(4 * 1024 * 1024);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(stack_size)
        .enable_all()
        .build()
        .expect("Failed building the Runtime");
    let result = runtime.block_on(Box::pin(run()));
    runtime.shutdown_timeout(shutdown::RUNTIME_GRACE);
    result
}

async fn run() -> Result<()> {
    let start_instant = Instant::now();
    if try_handle_cli().await? {
        return Ok(());
    }

    let env_path = ensure_default_env_file()?;
    load_env_file(&env_path)?;
    ensure_startup_config(&env_path, StartupConfigMode::Start)?;
    let settings_runtime = crate::admin::settings::SettingsRuntimeSnapshot::capture(&env_path)?;

    let env_filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env_lossy();
    let log_queue = router_log::init(env_filter);

    let config = Config::from_env();
    validate_runtime_config(&config)?;
    let http_connection_limit = http_listener::connection_budget(
        fd::configure_process_limit(),
        config.http_max_connections,
    );
    if crate::config::legacy_request_body_timeout_in_use() {
        tracing::warn!(
            effective_hard_timeout_secs = config.proxy_stream.request_body_timeout_secs,
            "legacy request body TIMEOUT is still an absolute upload deadline; set TOKENSWITCH_ROUTER_PROXY_REQUEST_BODY_MAX_DURATION_SECS=300 to enable longer progressing uploads"
        );
    }
    let process_lock = Arc::new(crate::process_lock::ProcessLock::acquire(&config.data_dir)?);
    database_restore::resume(&config)?;
    let _log_worker = log_queue.start(&config.data_dir);
    let entries = entry_health::EntryHealth::new(&config);
    let metrics = MetricsRegistry::with_entries(config.metrics.clone(), entries.clone());
    let background_task_health = metrics.run_health.clone();
    let run = background_task_health
        .start(&config.data_dir, metrics.store())
        .await;
    let server_geo = resolve_server_geo().await;
    info!(
        api_addr = %config.api_addr,
        http_connection_limit,
        ssh_addr = %config.ssh_addr,
        tunnel_domain = %config.tunnel_domain,
        router_owner_email = config.official_provider_email().unwrap_or("-"),
        ssh_public_addr = %config.effective_ssh_public_addr(),
        ssh_inactivity_timeout_secs = config.ssh_transport.inactivity_timeout_secs,
        ssh_keepalive_interval_secs = config.ssh_transport.keepalive_interval_secs,
        ssh_keepalive_max = config.ssh_transport.keepalive_max,
        ssh_channel_open_timeout_secs = config.ssh_transport.channel_open_timeout_secs,
        ssh_bridge_write_stall_timeout_secs = config.ssh_transport.bridge_write_stall_timeout_secs,
        ssh_bridge_half_close_idle_timeout_secs = config.ssh_transport.bridge_half_close_idle_timeout_secs,
        ssh_max_forward_connections = config.ssh_transport.max_forward_connections,
        ssh_max_forward_connections_per_tunnel = config
            .ssh_transport
            .max_forward_connections_per_tunnel,
        proxy_request_body_max_duration_secs = config.proxy_stream.request_body_timeout_secs,
        proxy_request_body_first_byte_timeout_secs = config.proxy_stream.request_body_first_byte_timeout_secs,
        proxy_request_body_idle_timeout_secs = config.proxy_stream.request_body_idle_timeout_secs,
        proxy_request_memory_budget_mb = config.proxy_stream.request_memory_budget_mb,
        proxy_response_header_timeout_secs = config.proxy_stream.response_header_timeout_secs,
        proxy_stream_first_event_timeout_secs = config.proxy_stream.first_event_timeout_secs,
        proxy_responses_ws_idle_timeout_secs = config.proxy_stream.responses_ws_idle_timeout_secs,
        proxy_responses_ws_max_connections = config.proxy_stream.responses_ws_max_connections,
        proxy_stream_idle_timeout_secs = config.proxy_stream.idle_timeout_secs,
        proxy_downstream_stall_timeout_secs = config.proxy_stream.downstream_stall_timeout_secs,
        proxy_max_request_lifetime_secs = config.proxy_stream.max_request_lifetime_secs,
        proxy_request_body_limit_mb = config.proxy_stream.request_body_limit_mb,
        proxy_media_request_body_limit_mb = config.proxy_stream.media_request_body_limit_mb,
        proxy_image_request_body_limit_mb = config.proxy_stream.image_request_body_limit_mb,
        server_label = "server",
        server_lat = server_geo.lat,
        server_lon = server_geo.lon,
        data_dir = %config.data_dir.display(),
        db_mode = config.database.mode.as_str(),
        db_path = %config.database.path.display(),
        turso_url = %router_log::log_path(config.database.turso_url.as_deref().unwrap_or("-")),
        db_sync_interval_secs = config.database.sync_interval_secs,
        env_path = %env_path.display(),
        use_localhost = config.use_localhost,
        cleanup_interval_secs = config.cleanup_interval_secs,
        lease_retention_secs = config.lease_retention_secs,
        request_log_retention_days = config.request_log_retention_days,
        share_error_retention_days = config.share_error_retention_days,
        client_stale_secs = config.client_stale_secs,
        client_installation_retention_secs = config.client_installation_retention_secs,
        paused_share_stale_secs = config.paused_share_stale_secs,
        client_email_notifications_enabled = config.client_notifications.enabled,
        client_notification_recipient_mode = "owner_email",
        client_offline_alert_secs = config.client_notifications.offline_alert_secs,
        db_exists = config.database.path.exists(),
        host_key_path = %config.host_key_path.display(),
        host_key_exists = config.host_key_path.exists(),
        env_exists = env_path.exists(),
        "starting tokenswitch-router"
    );
    // 预加载 SSH host key 并计算指纹，提前失败在配置错误；也作为 lease 响应返回给客户端。
    let ssh_host_key = ssh::load_or_generate_host_key(&config.host_key_path)?;
    let ssh_host_fingerprint = ssh::host_key_fingerprint(&ssh_host_key).ok();
    let resend = if let Some(key) = config.resend_api_key.as_deref() {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .retry(reqwest::retry::never())
            .build()
            .context("build login email client failed")?;
        Some(Arc::new(Resend::with_client(key, http)))
    } else {
        None
    };
    let default_admin_email = config.default_admin_email();
    info!(
        admin_emails = config.admin_emails.len(),
        default_admin = default_admin_email.as_deref().unwrap_or("-"),
        "router administration configured"
    );
    if let Some(ref fp) = ssh_host_fingerprint {
        info!("ssh host key fingerprint: {}", fp);
    }
    info!("router dashboard branding enabled: Switch Router logo + favicon");
    let proxy_http = reqwest::Client::builder()
        .user_agent("tokenswitch-router/0.1 proxy")
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(64)
        .tcp_keepalive(Duration::from_secs(60))
        .build()
        .context("build proxy http client failed")?;
    let server_logs = Arc::new(server_logs::ServerLogStore::from_env(&config.data_dir)?);
    server_logs.spawn_maintenance(&background_task_health);
    let clock_health = crate::clock_health::ClockHealthService::new(config.clock_health.clone())?;
    let dynamic = Arc::new(RwLock::new(DynamicSettings::from_config(&config)));
    let client_server_release_validator = Arc::new(
        crate::client_server_release::ClientServerReleaseValidator::new()
            .context("build tokenswitch-client release validator HTTP client failed")?,
    );
    let federation = federation::Federation::open(&config);
    let alerting = crate::alerting::AlertingService::new(
        config.metrics.db_path.clone(),
        dynamic.clone(),
        &config,
        federation.clone(),
    )?;
    // Bind before the backup, migrations and other slow startup work: callers
    // then wait in the accept queue instead of being refused.
    let http_listener = TcpListener::bind(config.api_addr).await?;
    let startup_config = config.clone();
    let store = tokio::task::spawn_blocking(move || AppStore::new(&startup_config))
        .await??
        .with_presence_checks(&metrics);
    // A blocking copy can outlive cancellation of the async supervisor.
    let _ = store.backups.process_lock.set(process_lock.clone());
    store.restore_gateway_sessions(&config.data_dir).await;
    match alerting.store().open_email_failure().await {
        Ok(Some(details)) => store.platform_email.resume(&details),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "open email alert could not be resumed"),
    }
    // A missing master key may be generated only for a database that has never
    // stored payment credentials; otherwise every stored secret would become
    // unreadable without any visible error.
    let market_payment_secrets_exist = {
        let conn = store.conn.lock().await;
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_payment_channel_revisions)",
            [],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(true)
    };
    let market_payments = Arc::new(
        crate::market_payments::MarketPaymentsRuntime::from_data_dir(
            &config.data_dir,
            market_payment_secrets_exist,
        )
        .context("configure platform wallet payments failed")?,
    );
    // Same rule as payments: a fresh key may be generated only while nothing
    // sealed with the old one exists.
    let request_moderation_secrets_exist = {
        let conn = store.conn.lock().await;
        crate::request_moderation::store::secrets_exist(&conn)
    };
    let request_moderation = Arc::new(crate::request_moderation::ModerationRuntime::new(
        crate::secret_ring::SecretRing::load(
            &crate::request_moderation::KEY_RING,
            &config.data_dir,
            request_moderation_secrets_exist,
        )
        .context("configure request moderation key failed")?,
        config.tunnel_domain.clone(),
    ));
    if let Err(error) = request_moderation.start(&store).await {
        // Moderation stays off (empty snapshot) rather than blocking startup.
        tracing::error!(%error, "request moderation failed to load; moderation is off");
    }
    if let Err(error) = store.sync_value_tariff_from_catalog().await {
        tracing::warn!(%error, "USD quota tariff could not be derived from model prices at startup");
    }
    if let Err(error) = market_fx::refresh_on_startup(&store).await {
        tracing::warn!(error = %format_args!("{error:#}"), "initial USD/CNY rate refresh failed; using verified cache if fresh");
    }
    let share_abuse = Arc::new(ShareAbuseTracker::new(
        store.load_active_share_client_bans().await?,
    ));
    let proxy = Arc::new(ProxyRegistry::default());
    proxy.configure_request_body_budget(&config.proxy_stream);
    let started_ms =
        chrono::Utc::now().timestamp_millis() - start_instant.elapsed().as_millis() as i64;
    let recovery = crate::share_daily::Recovery::load(&*store.conn.lock().await, started_ms)
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "could not restore pre-restart Share availability");
            Default::default()
        });
    let state = ServerState {
        federation,
        config: config.clone(),
        server_geo: server_geo.clone(),
        store,
        server_logs,
        client_logs: Arc::new(crate::client_logs::ClientLogAccessLimiter::default()),
        proxy,
        proxy_http,
        resend,
        resend_usage_cache: Arc::new(Mutex::new(None)),
        dynamic,
        client_server_release_validator,
        ssh_host_fingerprint: ssh_host_fingerprint.clone(),
        client_market_actions: Arc::new(
            crate::client_market_coordination::ClientMarketActionLocks::default(),
        ),
        client_subdomain_takeover_recovery_running: Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        )),
        market_wallet_controls: Arc::new(Mutex::new(())),
        market_payments,
        request_moderation: request_moderation.clone(),
        recent_traffic: RecentTraffic::new(),
        abuse: Arc::new(AbuseTracker::new()),
        share_abuse,
        ip_blacklist_stats: Arc::new(IpBlacklistStats::new()),
        upgrade_registry: Arc::new(
            crate::admin::upgrade::UpgradeRegistry::open(&config.data_dir).await,
        ),
        share_edit_events: broadcast::channel(512).0,
        env_path: env_path.clone(),
        settings_runtime,
        start_instant,
        recovery: Arc::new(recovery),
        scheduling_overrides: OverrideStore::new(),
        metrics: metrics.clone(),
        clock_health: clock_health.clone(),
        alerting: alerting.clone(),
        registration_admission: Arc::new(RegistrationAdmissionLimiter::from_env()),
        dashboard_cache: Arc::new(crate::server_state::DashboardSnapshotCache::new()),
        board_history: Arc::default(),
    };
    crate::share_daily::maintenance::refresh(
        &*state.store.conn.lock().await,
        chrono::Utc::now().timestamp_millis(),
    )?;
    crate::token_market::worker::start(state.clone());
    crate::share_daily::worker::start(state.clone(), started_ms);
    crate::market_alerts::worker::start(state.clone());
    let startup_reconnect_grace =
        crate::notifications::route_reconnect_grace(&config.client_notifications);

    let route_intents = state.store.list_route_intents().await?;
    let share_route_count = route_intents
        .iter()
        .filter(|intent| intent.kind == RouteIntentKind::Share)
        .count();
    let client_route_count = route_intents
        .iter()
        .filter(|intent| intent.kind == RouteIntentKind::Client)
        .count();
    state
        .proxy
        .declare_known_routes(
            route_intents
                .iter()
                .map(|intent| intent.subdomain.trim().to_ascii_lowercase()),
        )
        .await;
    info!(
        total = route_intents.len(),
        shares = share_route_count,
        clients = client_route_count,
        "restored known route intentions"
    );
    crate::client_subdomain_takeover::spawn_recovery(state.clone());
    crate::store::client_lifecycle::spawn_recovery(state.clone());

    let ssh_server = ssh::SshServer {
        store: state.store.clone(),
        proxy: state.proxy.clone(),
        host_key: ssh_host_key,
        metrics: state.metrics.clone(),
        transport: config.ssh_transport.clone(),
    };
    let cleanup_store = state.store.clone();
    let cleanup_config = config.clone();
    let cleanup_dynamic = state.dynamic.clone();
    let cleanup_proxy = state.proxy.clone();
    let cleanup_dashboard = state.dashboard_cache.clone();
    let cleanup_overrides = state.scheduling_overrides.clone();
    let ip_blacklist_stats = state.ip_blacklist_stats.clone();
    let probe_store = state.store.clone();
    let probe_metrics = state.metrics.clone();
    let probe_proxy = state.proxy.clone();
    let probe_config = config.clone();
    let probe_dynamic = state.dynamic.clone();
    let router_epoch = Uuid::new_v4().to_string();
    let runtime_store = state.store.clone();
    let runtime_proxy = state.proxy.clone();
    let runtime_config = config.clone();
    let runtime_traffic = state.recent_traffic.clone();
    let model_health_store = state.store.clone();
    let usage_rollup_store = state.store.clone();
    let subscription_usage_store = state.store.clone();
    let subscription_usage_retention = config.request_log_retention_days;
    let model_health_proxy = state.proxy.clone();
    let model_health_config = config.clone();
    let request_log_recovery_store = state.store.clone();
    let request_log_recovery_proxy = state.proxy.clone();
    let request_log_recovery_config = config.clone();
    let resend_usage_cache = state.resend_usage_cache.clone();
    let resend_usage_api_key = config.resend_api_key.clone();
    let metrics_config = config.clone();
    let metrics_proxy = state.proxy.clone();
    let metrics_registry = state.metrics.clone();
    let metrics_store = state.store.clone();
    let metrics_alerting = state.alerting.clone();
    let share_request_watchdog_proxy = state.proxy.clone();
    let share_request_watchdog_config = config.proxy_stream.clone();
    let share_request_watchdog_metrics = state.metrics.clone();
    let clock_metrics = state.metrics.clone();
    let clock_alerting = state.alerting.clone();
    let alerting_service = state.alerting.clone();
    let alerting_store = state.store.clone();
    let notification_store = state.store.clone();
    let notification_dynamic = state.dynamic.clone();
    let notification_config = config.clone();
    let telegram_bot_store = state.store.clone();
    let telegram_bot_dynamic = state.dynamic.clone();
    let telegram_bot_config = config.clone();
    let chat_notification_store = state.store.clone();
    let chat_notification_config = config.clone();
    let online_client_state = state.clone();
    let share_market_state = state.clone();
    let market_platform_state = state.clone();
    let market_provider_rank_store = state.store.clone();
    let market_payments_state = state.clone();
    let market_notifications_state = state.clone();
    let market_fx_store = state.store.clone();
    let database_sync_store = state.store.clone();
    let shutdown_database_sync_store = state.store.clone();
    let database_sync_interval_secs = config.database.sync_interval_secs;
    let database_sync_enabled = config.database.mode == DatabaseMode::Turso;
    let shutdown_ip_blacklist_stats = state.ip_blacklist_stats.clone();

    let ssh_listener = TcpListener::bind(config.ssh_addr).await?;
    let upgrade_recovery_address = http_listener.local_addr()?;
    let upgrade_recovery_ssh_address = ssh_listener.local_addr()?;
    let upgrade_recovery_registry = state.upgrade_registry.clone();
    info!("http listening on {}", config.api_addr);
    info!("ssh listener bound on {}", config.ssh_addr);

    let background_shutdown_tx = &background_task_health.shutdown;

    let federation_task = spawn_background_task(
        "Router federation",
        background_task_health.clone(),
        federation::run(state.clone()),
    );
    let peer_task = spawn_background_task(
        entry_health::peers::TASK,
        background_task_health.clone(),
        entry_health::peers::run(state.clone()),
    );
    let password_notice_store = state.store.clone();
    let password_notice_config = config.clone();
    let password_notice_task = spawn_background_task(
        "password security notifications",
        background_task_health.clone(),
        async move {
            crate::store::password_auth::deliver_notices(
                password_notice_store,
                password_notice_config,
            )
            .await
        },
    );
    #[cfg(unix)]
    let user_admin_task = {
        let listener = user_cli::bind(&config)?;
        let store = state.store.clone();
        let admin_config = config.clone();
        spawn_background_task(
            "local user administration",
            background_task_health.clone(),
            async move { user_cli::serve(listener, store, admin_config).await },
        )
    };

    let ip_blacklist_log_task = spawn_background_task(
        "IP blacklist logger",
        background_task_health.clone(),
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(600)).await;
                if let Some(summary) = ip_blacklist_stats.flush() {
                    tracing::warn!(
                        blocked = summary.blocked,
                        unique_ips = summary.unique_ips,
                        window_secs = summary.window_secs,
                        top_ips = %format_top_counts(&summary.top_ips),
                        top_paths = %format_top_counts(&summary.top_paths),
                        "IP blacklist summary"
                    );
                }
            }
            #[allow(unreachable_code)]
            Ok(())
        },
    );

    let database_sync_task = database_sync_enabled.then(|| {
        spawn_background_task(
            "database sync",
            background_task_health.clone(),
            async move {
                let mut interval =
                    tokio::time::interval(Duration::from_secs(database_sync_interval_secs));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                interval.tick().await;
                loop {
                    interval.tick().await;
                    match database_sync_store.sync_database() {
                        Ok(health) => {
                            tracing::debug!(
                                frames_synced = health.last_frames_synced,
                                "Turso Embedded Replica synchronized"
                            );
                        }
                        Err(error) => {
                            tracing::warn!(error = %error, "Turso Embedded Replica sync failed");
                        }
                    }
                }
                #[allow(unreachable_code)]
                Ok(())
            },
        )
    });

    let cleanup_task =
        spawn_background_task("cleanup", background_task_health.clone(), async move {
            tokio::time::sleep(startup_reconnect_grace).await;
            let mut interval =
                tokio::time::interval(Duration::from_secs(cleanup_config.cleanup_interval_secs));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                cleanup_overrides.cleanup_expired();
                let mut cycle_config = cleanup_config.clone();
                cycle_config.client_notifications =
                    cleanup_dynamic.read().await.client_notifications.clone();
                match cleanup_store
                    .cleanup_expired_data(&cycle_config, &cleanup_proxy)
                    .await
                {
                    Ok(result) if result.has_changes() => {
                        if result.unlisted_clients > 0 || result.deleted_installations > 0 {
                            cleanup_dashboard.invalidate();
                        }
                        info!(
                            unlisted_clients = result.unlisted_clients,
                            leases = result.deleted_leases,
                            share_errors = result.deleted_share_errors,
                            shares = result.deleted_shares,
                            installations = result.deleted_installations,
                            notification_batches = result.deleted_notification_batches,
                            notification_events = result.deleted_notification_events,
                            notification_send_logs = result.deleted_notification_send_logs,
                            chat_rooms = result.deleted_chat_rooms,
                            routes = result.removed_routes,
                            "cleanup removed stale data"
                        );
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!("cleanup failed: {err}");
                    }
                }
            }
            #[allow(unreachable_code)]
            Ok(())
        });
    // Plan §4.6 / §10.3: other instances converge on the Owner detection mode
    // and the active capture session within one interval.
    let agent_detect_store = state.store.clone();
    let agent_detect_task = spawn_background_task(
        "Agent detection policy",
        background_task_health.clone(),
        async move {
            let mut interval = tokio::time::interval(Duration::from_secs(
                crate::agent_detect::policy::REFRESH_INTERVAL_SECS,
            ));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if let Err(error) = agent_detect_store.refresh_agent_detect_policy().await {
                    tracing::warn!(error = %error, "Agent detection policy refresh failed");
                }
            }
            #[allow(unreachable_code)]
            Ok(())
        },
    );
    // Keep the writers alive through the last HTTP request.
    let writers_stopped = background_shutdown_tx.subscribe();
    let gateway_writer = background_task_health.spawn_loop(
        "gateway request writer",
        state
            .metrics
            .clone()
            .run_gateway_writer(state.store.clone(), writers_stopped.clone()),
    );
    let session_writer = background_task_health.spawn_loop(
        "gateway session writer",
        state
            .store
            .route_affinity
            .clone()
            .run_writer(config.data_dir.clone(), writers_stopped.clone()),
    );
    let moderation_writer = background_task_health.clone().spawn(
        "moderation event writer",
        crate::request_moderation::run_writer(
            request_moderation.clone(),
            state.store.clone(),
            writers_stopped,
        ),
    );
    let protection_task = spawn_background_task(
        "Free Share protection",
        background_task_health.clone(),
        store::share_protection::run(state.store.clone()),
    );
    let request_moderation_task = spawn_background_task(
        "request moderation",
        background_task_health.clone(),
        crate::request_moderation::run_flusher(request_moderation.clone(), state.store.clone()),
    );
    let agent_capture_task = spawn_background_task(
        "Agent capture writer",
        background_task_health.clone(),
        crate::agent_audit::run_writer(state.store.conn.clone(), state.store.agent_audit.clone()),
    );
    let share_request_watchdog_task = spawn_background_task(
        "Share request watchdog",
        background_task_health.clone(),
        async move {
            let mut interval = tokio::time::interval(Duration::from_secs(10));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                for released in share_request_watchdog_proxy
                    .release_stale_share_requests(&share_request_watchdog_config)
                {
                    share_request_watchdog_metrics
                        .record_share_request_watchdog_release(&released.reason);
                    tracing::warn!(
                        request_id = %released.request_id,
                        lease_id = %released.lease_id,
                        share_id = %released.share_id,
                        app = released.app.as_deref().unwrap_or("-"),
                        user_email = released.user_email.as_deref().unwrap_or("-"),
                        phase = %released.phase,
                        age_secs = released.age_secs,
                        progress_age_secs = released.progress_age_secs,
                        reason = %released.reason,
                        "Share request watchdog force-released a stale lease"
                    );
                }
            }
            #[allow(unreachable_code)]
            Ok::<_, anyhow::Error>(())
        },
    );
    let entry_task = entries.map(|entries| {
        spawn_background_task(
            "public entry probe",
            background_task_health.clone(),
            entries.run(
                config.web_origin(),
                config.tunnel_url("api"),
                config.api_addr,
                state.store.clone(),
            ),
        )
    });
    let probe_task = spawn_background_task(
        "route health probe",
        background_task_health.clone(),
        async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let reconnect_grace = crate::notifications::route_reconnect_grace(
                    &probe_dynamic.read().await.client_notifications,
                );
                if let Err(err) = run_route_health_probe_cycle(
                    &probe_store,
                    &probe_metrics,
                    &probe_proxy,
                    &probe_config,
                    reconnect_grace,
                    &router_epoch,
                )
                .await
                {
                    tracing::warn!("route health probe failed: {err}");
                }
            }
            #[allow(unreachable_code)]
            Ok::<_, anyhow::Error>(())
        },
    );
    // Catalog discovery must not delay the health and market runtime sweep.
    let catalog_store = runtime_store.clone();
    let catalog_proxy = runtime_proxy.clone();
    let catalog_config = runtime_config.clone();
    let catalog_task = spawn_background_task(
        "Share catalog refresh",
        background_task_health.clone(),
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let active = catalog_proxy.active_subdomains().await;
                catalog_store
                    .refresh_active_catalogs(&catalog_config, active.into_iter().collect())
                    .await;
            }
            #[allow(unreachable_code)]
            Ok::<_, anyhow::Error>(())
        },
    );
    let runtime_task = spawn_background_task(
        "Share runtime refresh",
        background_task_health.clone(),
        async move {
            let client = reqwest::Client::builder()
                .user_agent("tokenswitch-router/0.1 share-runtime")
                .timeout(Duration::from_secs(5))
                .build()?;

            // Keep three refresh opportunities inside the 15-minute Share Market
            // freshness fence, so a single missed cycle or route rotation cannot
            // make an otherwise healthy listing temporarily unrentable.
            let mut interval = tokio::time::interval(Duration::from_secs(5 * 60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if let Err(err) = run_share_runtime_refresh_cycle(
                    &runtime_store,
                    &runtime_proxy,
                    &runtime_config,
                    &runtime_traffic,
                    &client,
                )
                .await
                {
                    tracing::warn!("share runtime refresh failed: {err}");
                }
            }
            #[allow(unreachable_code)]
            Ok::<_, anyhow::Error>(())
        },
    );
    let supplier_models_task = spawn_background_task(
        "Supplier models",
        background_task_health.clone(),
        crate::supplier_prices::run(state.store.clone(), state.proxy.clone()),
    );
    let model_retention_task = spawn_background_task(
        "Share model health retention",
        background_task_health.clone(),
        crate::share_model_health::run_retention(state.store.clone()),
    );
    let model_health_task = spawn_background_task(
        "Share model health",
        background_task_health.clone(),
        async move {
            let client = reqwest::Client::builder()
                .user_agent("tokenswitch-router/0.1 share-model-health")
                .timeout(crate::share_model_health::BATCH_REQUEST_TIMEOUT)
                .build()?;
            let mut rechecks = crate::share_model_health::Rechecks::default();
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if let Err(error) = crate::share_model_health::run_cycle(
                    &model_health_store,
                    &model_health_proxy,
                    &model_health_config,
                    &client,
                    &mut rechecks,
                    chrono::Utc::now(),
                )
                .await
                {
                    tracing::warn!(error = %error, "Share model health cycle failed");
                }
            }
            #[allow(unreachable_code)]
            Ok::<_, anyhow::Error>(())
        },
    );
    // §8.5: the public usage mix is materialised, never scanned live. Day
    // buckets, so hourly is well inside the freshness the surface needs; the
    // rebuild is idempotent, so a missed tick costs nothing but staleness.
    let usage_rollup_task = spawn_background_task(
        "Share listing usage rollup",
        background_task_health.clone(),
        async move {
            let mut interval = tokio::time::interval(Duration::from_secs(60 * 60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                match usage_rollup_store
                    .rebuild_share_listing_usage_rollup(USAGE_ROLLUP_WINDOW_DAYS)
                    .await
                {
                    Ok(rows) => {
                        tracing::debug!(rows, "rebuilt Share listing usage rollup")
                    }
                    Err(error) => {
                        tracing::warn!(error = %error, "Share listing usage rollup rebuild failed")
                    }
                }
            }
            #[allow(unreachable_code)]
            Ok::<_, anyhow::Error>(())
        },
    );
    let subscription_usage_task = spawn_background_task(
        "Subscription usage",
        background_task_health.clone(),
        async move {
            let mut worker = subscription_usage::Worker::default();
            let mut interval = tokio::time::interval(Duration::from_secs(60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                if let Err(error) = worker
                    .run(&subscription_usage_store, subscription_usage_retention)
                    .await
                {
                    tracing::warn!(error = %error, "Subscription usage refresh failed");
                }
            }
            #[allow(unreachable_code)]
            Ok::<_, anyhow::Error>(())
        },
    );
    let market_provider_rank_task = spawn_background_task(
        "Market Provider rank",
        background_task_health.clone(),
        async move {
            let (immediate, next) = market_provider_rank_store
                .market_provider_rank_start()
                .await;
            let mut interval = tokio::time::interval_at(
                next,
                Duration::from_secs(crate::market_provider_rank::REFRESH_INTERVAL_SECS),
            );
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            if !immediate {
                interval.tick().await;
            }
            loop {
                match market_provider_rank_store
                    .refresh_market_provider_rank(chrono::Utc::now())
                    .await
                {
                    Ok(providers) => tracing::debug!(
                        providers,
                        algorithm = crate::market_provider_rank::ALGORITHM_VERSION,
                        "published Market Provider rank"
                    ),
                    Err((category, error)) => tracing::warn!(
                        check = "market_provider_rank",
                        category,
                        error = %error,
                        "Market Provider rank refresh failed, retaining last published generation"
                    ),
                }
                interval.tick().await;
            }
            #[allow(unreachable_code)]
            Ok::<_, anyhow::Error>(())
        },
    );
    let request_log_recovery_task = spawn_background_task(
        "Share request log recovery",
        background_task_health.clone(),
        async move {
            let mut interval = tokio::time::interval(Duration::from_secs(15));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                match request_log_recovery_store
                    .recover_share_request_logs_cycle(
                        &request_log_recovery_config,
                        &request_log_recovery_proxy,
                    )
                    .await
                {
                    Ok(summary) if summary.recovered > 0 => info!(
                        shares = summary.shares_checked,
                        pages = summary.pages,
                        recovered = summary.recovered,
                        failed = summary.failed,
                        "Share request log recovery synchronized entries"
                    ),
                    Ok(_) => {}
                    Err(error) => tracing::warn!(
                        error = %error,
                        "Share request log recovery cycle failed"
                    ),
                }
            }
            #[allow(unreachable_code)]
            Ok::<_, anyhow::Error>(())
        },
    );
    let resend_usage_task = spawn_background_task(
        "Resend usage refresh",
        background_task_health.clone(),
        async move {
            let client = reqwest::Client::builder()
                .user_agent("tokenswitch-router/0.1 resend-usage")
                .timeout(Duration::from_secs(10))
                .build()?;

            let mut interval = tokio::time::interval(Duration::from_secs(10 * 60));
            loop {
                interval.tick().await;
                match refresh_resend_usage_cache(
                    resend_usage_cache.clone(),
                    resend_usage_api_key.as_deref(),
                    &client,
                )
                .await
                {
                    Ok(Some(label)) => {
                        info!(resend_daily_usage = %label, "updated resend daily usage")
                    }
                    Ok(None) => info!("resend daily quota header missing, footer hidden"),
                    Err(err) => tracing::warn!("refresh resend usage failed: {err}"),
                }
            }
            #[allow(unreachable_code)]
            Ok::<_, anyhow::Error>(())
        },
    );
    let backups = state.store.backups.clone();
    let backup_task =
        background_task_health.supervise(run_health::BACKUPS, move || backups.clone().run());
    let offsite = state.store.backups.clone();
    let offsite_task = background_task_health
        .supervise(run_health::OFFSITE, move || offsite.clone().run_offsite());
    let metrics_task = background_task_health.supervise(run_health::METRICS, move || {
        let registry = metrics_registry.clone();
        let store = metrics_store.clone();
        let collector = crate::metrics::run_collector(
            registry.clone(),
            metrics_config.clone(),
            metrics_proxy.clone(),
            store.clone(),
            metrics_alerting.clone(),
        );
        async move {
            tokio::join!(registry.run_writer(&store), collector);
            Ok(())
        }
    });
    let clock_health_task =
        spawn_background_task("clock health", background_task_health.clone(), async move {
            crate::clock_health::run_clock_health_service(
                clock_health,
                clock_metrics,
                clock_alerting,
            )
            .await;
            Ok(())
        });
    let database_task = spawn_background_task(
        "database watch",
        background_task_health.clone(),
        state
            .metrics
            .database
            .clone()
            .run(state.store.clone(), state.alerting.clone()),
    );
    let alerting_task = background_task_health.supervise(run_health::ALERTING, move || {
        crate::alerting::run_alerting_service(alerting_service.clone(), alerting_store.clone())
    });
    let notification_task = spawn_background_task(
        "client notifications",
        background_task_health.clone(),
        async move {
            let result = crate::notifications::run_client_notification_service(
                notification_store,
                notification_dynamic,
                notification_config,
                startup_reconnect_grace,
            )
            .await;
            if let Err(error) = &result {
                tracing::error!(error = %error, "client notification service stopped");
            }
            result
        },
    );
    // Inbound half of the user-facing Telegram bot. Idles cheaply when the bot
    // is disabled, and picks up settings changes without a restart.
    let telegram_bot_task =
        spawn_background_task("telegram bot", background_task_health.clone(), async move {
            let result = crate::telegram::service::run_telegram_bot_service(
                telegram_bot_store,
                telegram_bot_dynamic,
                telegram_bot_config,
            )
            .await;
            if let Err(error) = &result {
                tracing::error!(error = %error, "telegram bot service stopped");
            }
            result
        });
    let chat_notification_task = spawn_background_task(
        "chat email notifications",
        background_task_health.clone(),
        async move {
            let result = crate::client_chat::run_client_chat_email_service(
                chat_notification_store,
                chat_notification_config,
            )
            .await;
            if let Err(error) = &result {
                tracing::error!(error = %error, "client chat email service stopped");
            }
            result
        },
    );
    let online_client_task = spawn_background_task(
        "online Client Market",
        background_task_health.clone(),
        crate::online_client_market::run(online_client_state),
    );
    let share_market_task =
        spawn_background_task("Share Market", background_task_health.clone(), async move {
            let result = crate::share_market::run_service(share_market_state).await;
            if let Err(error) = &result {
                tracing::error!(error = %error, "Share Market service stopped");
            }
            result
        });
    let market_platform_task = spawn_background_task(
        "Market wallet delivery",
        background_task_health.clone(),
        async move { crate::market_platform_contracts::run_service(market_platform_state).await },
    );
    let market_payments_shutdown_rx = background_task_health.shutdown.subscribe();
    let market_notifications_shutdown_rx = background_task_health.shutdown.subscribe();
    let market_fx_shutdown_rx = background_task_health.shutdown.subscribe();
    let market_fx_task = spawn_background_task(
        "USD/CNY market FX",
        background_task_health.clone(),
        async move { crate::market_fx::run_service(market_fx_store, market_fx_shutdown_rx).await },
    );
    let value_tariff_store = state.store.clone();
    let value_tariff_task = spawn_background_task(
        "USD tariff delivery",
        background_task_health.clone(),
        async move { value_tariff_store.run_value_tariff_delivery().await },
    );
    let market_payments_task = background_task_health.clone().spawn("Market payments", {
        let shutdown = market_payments_shutdown_rx;
        async move { crate::market_payments::run_service(market_payments_state, shutdown).await }
    });
    let market_notification_tracking_state = market_notifications_state.clone();
    let market_notification_tracking_shutdown = background_task_health.shutdown.subscribe();
    let market_notification_tracking_task = spawn_background_task(
        "Market notification tracking",
        background_task_health.clone(),
        async move {
            crate::market_notifications::run_tracking_service(
                market_notification_tracking_state,
                market_notification_tracking_shutdown,
            )
            .await
        },
    );
    let market_notifications_task = background_task_health
        .clone()
        .spawn("Market notifications", {
            let shutdown = market_notifications_shutdown_rx;
            async move {
                crate::market_notifications::run_service(market_notifications_state, shutdown).await
            }
        });
    let ssh_shutdown_rx = background_shutdown_tx.subscribe();
    let final_metrics = metrics.clone();
    let mut ssh_task = tokio::spawn(async move {
        ssh_server
            .run_with_listener(ssh_listener, ssh_shutdown_rx)
            .await
    });
    let mut http_task = tokio::spawn(async move {
        Box::pin(http_listener::serve(
            http_listener,
            api::router(state),
            http_connection_limit,
            metrics,
        ))
        .await;
        Ok::<_, anyhow::Error>(())
    });

    let upgrade_recovery_task = spawn_background_task(
        "Router upgrade recovery",
        background_task_health.clone(),
        async move {
            upgrade_recovery_registry
                .confirm_after_startup(upgrade_recovery_address, upgrade_recovery_ssh_address)
                .await
                .map_err(anyhow::Error::from)
        },
    );

    enum ServiceExit {
        Signal(&'static str),
        Http(Result<Result<()>, tokio::task::JoinError>),
        Ssh(Result<Result<()>, tokio::task::JoinError>),
    }

    let exit = tokio::select! {
        signal = shutdown_signal() => ServiceExit::Signal(signal?),
        result = &mut ssh_task => ServiceExit::Ssh(result),
        result = &mut http_task => ServiceExit::Http(result),
    };
    let drain = &background_task_health.drain;
    drain.begin();
    let (result, http, ssh) = match exit {
        ServiceExit::Signal(signal) => {
            run.stop(&config.data_dir, chrono::Utc::now().timestamp());
            info!(signal, "graceful shutdown started");
            (Ok(()), Some(http_task), Some(ssh_task))
        }
        ServiceExit::Http(result) => (service_task_result("http", result), None, Some(ssh_task)),
        ServiceExit::Ssh(result) => (service_task_result("ssh", result), Some(http_task), None),
    };
    let service_result = combine_service_results(result, drain.stop_http(http).await);

    let mut background_tasks = vec![
        ("gateway request writer", gateway_writer),
        ("gateway session writer", session_writer),
        ("moderation event writer", moderation_writer),
        ("Router federation", federation_task),
        (entry_health::peers::TASK, peer_task),
        ("Router upgrade recovery", upgrade_recovery_task),
        ("password security notifications", password_notice_task),
        ("cleanup", cleanup_task),
        ("Share request watchdog", share_request_watchdog_task),
        ("Agent detection policy", agent_detect_task),
        ("Agent capture writer", agent_capture_task),
        ("Free Share protection", protection_task),
        ("request moderation", request_moderation_task),
        ("IP blacklist logger", ip_blacklist_log_task),
        ("route health probe", probe_task),
        ("Share runtime refresh", runtime_task),
        ("Share catalog refresh", catalog_task),
        ("Share model health", model_health_task),
        ("Supplier models", supplier_models_task),
        ("Share model health retention", model_retention_task),
        ("Share request log recovery", request_log_recovery_task),
        ("Share listing usage rollup", usage_rollup_task),
        ("Subscription usage", subscription_usage_task),
        ("Market Provider rank", market_provider_rank_task),
        ("Resend usage refresh", resend_usage_task),
        (run_health::BACKUPS, backup_task),
        (run_health::OFFSITE, offsite_task),
        ("metrics collector", metrics_task),
        ("clock health", clock_health_task),
        ("database watch", database_task),
        ("operator alerting", alerting_task),
        ("client notifications", notification_task),
        ("telegram bot", telegram_bot_task),
        ("chat email notifications", chat_notification_task),
        ("online Client Market", online_client_task),
        ("Share Market", share_market_task),
        ("Market wallet delivery", market_platform_task),
        ("USD/CNY market FX", market_fx_task),
        ("USD tariff delivery", value_tariff_task),
        ("Market payments", market_payments_task),
        ("Market notifications", market_notifications_task),
        (
            "Market notification tracking",
            market_notification_tracking_task,
        ),
    ];
    #[cfg(unix)]
    background_tasks.push(("local user administration", user_admin_task));
    if let Some(task) = database_sync_task {
        background_tasks.push(("database sync", task));
    }
    if let Some(task) = entry_task {
        background_tasks.push(("public entry probe", task));
    }
    if let Some(task) = ssh {
        background_tasks.push(("ssh", task));
    }
    let background_result = drain
        .stop_services(background_shutdown_tx, background_tasks)
        .await;
    drain
        .flush(
            shutdown_database_sync_store,
            final_metrics,
            database_sync_enabled,
        )
        .await;
    if let Some(summary) = shutdown_ip_blacklist_stats.flush() {
        tracing::warn!(
            blocked = summary.blocked,
            unique_ips = summary.unique_ips,
            window_secs = summary.window_secs,
            top_ips = %format_top_counts(&summary.top_ips),
            top_paths = %format_top_counts(&summary.top_paths),
            "final IP blacklist summary"
        );
    }
    let (ai_requests, cut_short) = drain.summary();
    info!(
        elapsed_secs = drain.elapsed().as_secs_f64(),
        ai_requests, cut_short, "graceful shutdown completed"
    );
    combine_service_results(service_result, background_result)
}

fn spawn_background_task<F>(
    service: &'static str,
    health: Arc<run_health::RunHealth>,
    future: F,
) -> tokio::task::JoinHandle<Result<()>>
where
    F: Future<Output = Result<()>> + Send + 'static,
{
    // Keep select! and the health monitor independent of the service's size.
    let future: futures_util::future::BoxFuture<'static, _> = Box::pin(future);
    let shutdown = health.shutdown.subscribe();
    health.spawn(service, async move {
        tokio::select! {
            biased;
            _ = wait_for_shutdown(shutdown) => {
                info!(service, "background service received shutdown");
                Ok(())
            }
            result = future => result.with_context(|| format!("{service} background service stopped")),
        }
    })
}

fn service_task_result(
    service: &str,
    result: std::result::Result<Result<()>, tokio::task::JoinError>,
) -> Result<()> {
    match result {
        Ok(result) => result.with_context(|| format!("{service} service stopped with an error")),
        Err(error) => {
            Err(anyhow::Error::new(error)).with_context(|| format!("{service} service task failed"))
        }
    }
}

fn combine_service_results(primary: Result<()>, secondary: Result<()>) -> Result<()> {
    if let Err(error) = secondary {
        tracing::error!(error = %error, "secondary service shutdown failed");
        if primary.is_ok() {
            return Err(error);
        }
    }
    primary
}

async fn wait_for_shutdown(mut shutdown: watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }
    while shutdown.changed().await.is_ok() {
        if *shutdown.borrow() {
            return;
        }
    }
}

async fn shutdown_signal() -> Result<&'static str> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .context("install SIGTERM handler failed")?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => {
                result.context("install Ctrl-C handler failed")?;
                Ok("ctrl-c")
            }
            _ = terminate.recv() => Ok("sigterm"),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c()
            .await
            .context("install Ctrl-C handler failed")?;
        Ok("ctrl-c")
    }
}

async fn refresh_resend_usage_cache(
    cache: Arc<Mutex<Option<ResendUsageCache>>>,
    api_key: Option<&str>,
    client: &reqwest::Client,
) -> Result<Option<String>> {
    let value = fetch_resend_usage(api_key, client).await?;
    let label = if value.available && !value.daily_usage_label.is_empty() {
        Some(value.daily_usage_label.clone())
    } else {
        None
    };
    let mut guard = cache.lock().await;
    *guard = Some(ResendUsageCache {
        fetched_at_unix_secs: chrono::Utc::now().timestamp(),
        value,
    });
    Ok(label)
}

async fn fetch_resend_usage(
    api_key: Option<&str>,
    client: &reqwest::Client,
) -> Result<crate::models::ResendUsageResponse> {
    let Some(api_key) = api_key.filter(|value| !value.trim().is_empty()) else {
        return Ok(crate::models::ResendUsageResponse {
            available: false,
            daily_usage_percent: None,
            daily_usage_label: String::new(),
            quota_header: None,
        });
    };

    let response = client
        .get("https://api.resend.com/domains")
        .bearer_auth(api_key)
        .send()
        .await
        .context("request resend domains failed")?;

    let headers = response.headers().clone();
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!("resend usage request failed: HTTP {status} {body}");
    }

    let quota_header = headers
        .get("x-resend-daily-quota")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    let Some(quota_header) = quota_header else {
        return Ok(crate::models::ResendUsageResponse {
            available: false,
            daily_usage_percent: None,
            daily_usage_label: String::new(),
            quota_header: None,
        });
    };

    let used_quota: f64 = quota_header
        .parse()
        .with_context(|| format!("parse x-resend-daily-quota failed: {quota_header}"))?;
    let percent = used_quota;
    let label = format!("{percent:.0}%");

    Ok(crate::models::ResendUsageResponse {
        available: true,
        daily_usage_percent: Some(percent),
        daily_usage_label: label,
        quota_header: Some(quota_header),
    })
}

async fn run_route_health_probe_cycle(
    store: &AppStore,
    metrics: &MetricsRegistry,
    proxy: &ProxyRegistry,
    config: &Config,
    reconnect_grace: Duration,
    router_epoch: &str,
) -> Result<()> {
    let reasons = stream::iter(store.list_share_route_targets().await?.into_iter().map(
        |target| async move {
            let (status, reason) = match proxy
                .route_availability(&target.subdomain, reconnect_grace)
                .await
                .map(|snapshot| snapshot.state)
            {
                Some(RouteAvailability::Active) => {
                    let Some(result) =
                        share_route_probe::observe(store, proxy, config, &target).await
                    else {
                        return None; // The target rotated while this check was in flight.
                    };
                    result
                }
                Some(RouteAvailability::Reconnecting) => {
                    (RouteHealthStatus::Unknown, "route_reconnecting")
                }
                Some(RouteAvailability::Offline) => (RouteHealthStatus::Unhealthy, "route_offline"),
                None => (RouteHealthStatus::Unknown, "route_not_hydrated"),
            };
            if let Err(err) = store
                .record_share_route_health(&target.share_id, status, reason, router_epoch)
                .await
            {
                tracing::warn!(share_id = %target.share_id, "record route health failed: {err}");
            }
            Some(reason)
        },
    ))
    .buffer_unordered(ROUTE_HEALTH_PROBE_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;
    if let Err(err) = store
        .reconcile_share_presence_chat(chrono::Utc::now())
        .await
    {
        tracing::warn!("reconcile Share presence chat failed: {err}");
    }
    if let Some(entries) = &metrics.entry_health {
        entries.record_shares(
            reasons.into_iter().flatten(),
            chrono::Utc::now().timestamp(),
        );
    }
    let client_targets = store.list_client_tunnel_route_targets().await?;
    stream::iter(client_targets.into_iter().map(|target| async move {
        let (status, reason) = match proxy
            .route_availability(&target.subdomain, reconnect_grace)
            .await
            .map(|snapshot| snapshot.state)
        {
            Some(RouteAvailability::Active) => {
                client_web_probe::observe(store, proxy, config, &target).await
            }
            Some(RouteAvailability::Reconnecting) => {
                (RouteHealthStatus::Unknown, "route_reconnecting")
            }
            Some(RouteAvailability::Offline) => (RouteHealthStatus::Unhealthy, "route_offline"),
            None => (RouteHealthStatus::Unknown, "route_not_hydrated"),
        };
        if reason == "route_changed" {
            return;
        }
        store.client_clock.record_probe(
            &target.installation_id,
            reason,
            chrono::Utc::now().timestamp(),
        );
        metrics.record_web_probe_result(reason);
        if let Err(err) = store
            .record_installation_route_health(&target.installation_id, status, reason, router_epoch)
            .await
        {
            tracing::warn!(
                installation_id = %target.installation_id,
                "record client tunnel route health failed: {err}"
            );
        }
    }))
    .buffer_unordered(ROUTE_HEALTH_PROBE_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;
    Ok(())
}

async fn run_share_runtime_refresh_cycle(
    store: &AppStore,
    proxy: &ProxyRegistry,
    config: &Config,
    recent_traffic: &RecentTraffic,
    client: &reqwest::Client,
) -> Result<()> {
    let targets = filter_registered_route_targets(
        store.list_share_route_targets().await?,
        proxy.active_subdomains().await,
    );
    stream::iter(targets.into_iter().map(|target| async move {
        match fetch_share_runtime_snapshot_from_route(
            store, config, client, &target.subdomain, &target.share_id, &target.installation_id,
        ).await {
            Ok(snapshot) => {
                record_runtime_model_health_traffic(recent_traffic, &target, &snapshot).await;
                if let Err(err) = store.record_share_runtime_snapshot(snapshot).await {
                    tracing::warn!(share_id = %target.share_id, "record share runtime failed: {err}");
                }
            }
            Err(err) => {
                tracing::warn!(share_id = %target.share_id, "fetch share runtime failed: {err}");
            }
        }
    }))
    .buffer_unordered(SHARE_RUNTIME_REFRESH_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;
    Ok(())
}

async fn record_runtime_model_health_traffic(
    recent_traffic: &RecentTraffic,
    target: &ShareRouteTarget,
    snapshot: &ShareRuntimeSnapshotResponse,
) {
    for summary in snapshot
        .model_health
        .claude
        .iter()
        .chain(snapshot.model_health.codex.iter())
        .chain(snapshot.model_health.gemini.iter())
    {
        let checked_at = summary.last_checked_at.unwrap_or(snapshot.queried_at);
        let model = if summary.actual_model.trim().is_empty() {
            summary.requested_model.clone()
        } else {
            summary.actual_model.clone()
        };
        let request_id = format!(
            "tokenswitch-health:{}:{}:{}:{}",
            snapshot.share_id, summary.app_type, model, checked_at
        );
        recent_traffic
            .record_health_check(
                request_id,
                target.share_id.clone(),
                Some(target.share_name.clone()),
                Some(target.subdomain.clone()),
                summary.status.clone(),
                summary.app_type.clone(),
                model,
            )
            .await;
    }
}

fn filter_registered_route_targets(
    targets: Vec<ShareRouteTarget>,
    active_subdomains: Vec<String>,
) -> Vec<ShareRouteTarget> {
    let active = active_subdomains.into_iter().collect::<HashSet<_>>();
    targets
        .into_iter()
        .filter(|target| active.contains(&target.subdomain))
        .collect()
}

async fn resolve_server_geo() -> ServerGeo {
    let client = match reqwest::Client::builder()
        .user_agent("tokenswitch-router/0.1")
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(client) => client,
        Err(_) => {
            return ServerGeo {
                lat: None,
                lon: None,
            };
        }
    };

    if let Some(geo) = resolve_server_geo_from_json(&client).await {
        return geo;
    }
    if let Some(geo) = resolve_server_geo_from_ip_im(&client).await {
        return geo;
    }
    ServerGeo {
        lat: None,
        lon: None,
    }
}

#[derive(serde::Deserialize)]
struct JsonServerGeoResponse {
    latitude: Option<f64>,
    longitude: Option<f64>,
}

async fn resolve_server_geo_from_json(client: &reqwest::Client) -> Option<ServerGeo> {
    let response = client.get("http://3.0.3.0/ips").send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let payload: JsonServerGeoResponse = response.json().await.ok()?;
    Some(ServerGeo {
        lat: payload.latitude,
        lon: payload.longitude,
    })
    .filter(|geo| geo.lat.is_some() && geo.lon.is_some())
}

async fn resolve_server_geo_from_ip_im(client: &reqwest::Client) -> Option<ServerGeo> {
    let response = client.get("https://ip.im/info").send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response.text().await.ok()?;
    for raw_line in body.lines() {
        let line = raw_line.trim();
        if let Some(value) = line.strip_prefix("Loc:") {
            if let Some((lat, lon)) = value.trim().split_once(',') {
                return Some(ServerGeo {
                    lat: lat.trim().parse().ok(),
                    lon: lon.trim().parse().ok(),
                });
            }
        }
    }
    None
}

async fn try_handle_cli() -> Result<bool> {
    let mut args = env::args().skip(1);
    let Some(arg) = args.next() else {
        return Ok(false);
    };

    match arg.as_str() {
        "user" => {
            user_cli::run(args.collect()).await?;
            Ok(true)
        }
        "build-info" => {
            println!(
                "{}",
                serde_json::to_string(&crate::admin::version::build_info())?
            );
            Ok(true)
        }
        "verify-release-attestation" => {
            let [asset, proof]: [String; 2] = args
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|_| anyhow::anyhow!("expected an asset path and a release proof path"))?;
            crate::admin::upgrade::verify_release_files(asset.as_ref(), proof.as_ref()).await?;
            println!("release identity, size and SHA-256 verified");
            Ok(true)
        }
        "help" | "--help" | "-h" => {
            print_help();
            Ok(true)
        }
        "setup" => {
            let env_path = ensure_default_env_file()?;
            load_env_file(&env_path)?;
            ensure_startup_config(&env_path, StartupConfigMode::SetupOnly)?;
            let config = Config::from_env();
            validate_runtime_config(&config)?;
            if !config.use_localhost {
                println!("{}", entry_health::setup::next_steps(&config));
            }
            Ok(true)
        }
        "check-config" => {
            let env_path = ensure_default_env_file()?;
            load_env_file(&env_path)?;
            ensure_startup_config(&env_path, StartupConfigMode::CheckOnly)?;
            validate_runtime_config(&Config::from_env())?;
            Ok(true)
        }
        "restore-db" => {
            let env_path = ensure_default_env_file()?;
            load_env_file(&env_path)?;
            let config = Config::from_env();
            config
                .validate_database_config()
                .map_err(anyhow::Error::msg)?;
            let args = args.collect();
            tokio::task::spawn_blocking(move || database_restore::command(config, args)).await??;
            Ok(true)
        }
        "check-db" => {
            let env_path = ensure_default_env_file()?;
            load_env_file(&env_path)?;
            let config = Config::from_env();
            config
                .validate_database_config()
                .map_err(anyhow::Error::msg)?;
            check_database_compatibility(&config)?;
            println!("database schema is compatible");
            Ok(true)
        }
        other => anyhow::bail!("unknown command: {other}\n\nRun `{APP_NAME} help` for usage."),
    }
}

fn validate_runtime_config(config: &Config) -> Result<()> {
    config
        .validate_http_connection_config()
        .map_err(anyhow::Error::msg)?;
    config
        .validate_database_config()
        .map_err(anyhow::Error::msg)?;
    config
        .validate_official_provider_config()
        .map_err(anyhow::Error::msg)?;
    config
        .validate_clock_health_config()
        .map_err(anyhow::Error::msg)?;
    config
        .validate_ssh_transport_config()
        .map_err(anyhow::Error::msg)?;
    config
        .validate_proxy_stream_config()
        .map_err(anyhow::Error::msg)?;
    config.validate_bark_config().map_err(anyhow::Error::msg)?;
    Ok(())
}

fn print_help() {
    println!(
        "\
tokenswitch-router

Usage:
  tokenswitch-router
  tokenswitch-router setup
  tokenswitch-router check-config
  tokenswitch-router check-db
  tokenswitch-router restore-db FILE [--yes]   Restore a local database while Router is stopped
  tokenswitch-router build-info
  tokenswitch-router verify-release-attestation ASSET PROOF
  tokenswitch-router user password status --email EMAIL [--env-file PATH] [--offline]
  tokenswitch-router user password set --email EMAIL [--env-file PATH] [--offline]
  tokenswitch-router user password set --email EMAIL --password-stdin --yes
  tokenswitch-router user password result --operation-id UUID [--env-file PATH] [--offline]
  tokenswitch-router help
  tokenswitch-router --help
  tokenswitch-router -h

Environment:
  TOKENSWITCH_ROUTER_API_ADDR              HTTP listen address, default 0.0.0.0:80
  TOKENSWITCH_ROUTER_HTTP_MAX_CONNECTIONS  Inbound TCP connections, default 8192, capped at half the process FD limit
  TOKENSWITCH_ROUTER_SSH_ADDR              SSH listen address, default 0.0.0.0:2222
  TOKENSWITCH_ROUTER_TUNNEL_DOMAIN         Public tunnel domain, required
  TOKENSWITCH_ROUTER_SSH_PUBLIC_ADDR       SSH address sent to clients, required
  TOKENSWITCH_ROUTER_SSH_INACTIVITY_TIMEOUT_SECS Inbound SSH inactivity timeout, default 300
  TOKENSWITCH_ROUTER_SSH_KEEPALIVE_INTERVAL_SECS SSH keepalive interval, default 30
  TOKENSWITCH_ROUTER_SSH_KEEPALIVE_MAX     Unanswered keepalive limit, default 3
  TOKENSWITCH_ROUTER_SSH_CHANNEL_OPEN_TIMEOUT_SECS Forward channel open timeout, default 15
  TOKENSWITCH_ROUTER_SSH_BRIDGE_WRITE_STALL_TIMEOUT_SECS Bridge write-progress timeout, default 300
  TOKENSWITCH_ROUTER_SSH_BRIDGE_HALF_CLOSE_IDLE_TIMEOUT_SECS Half-close idle timeout, default 300
  TOKENSWITCH_ROUTER_SSH_MAX_FORWARD_CONNECTIONS Global pending + active forward limit, default 2048
  TOKENSWITCH_ROUTER_SSH_MAX_FORWARD_CONNECTIONS_PER_TUNNEL Per-tunnel pending + active limit, default 256
  TOKENSWITCH_ROUTER_PROXY_REQUEST_BODY_TIMEOUT_SECS Deprecated hard deadline alias (5-300); MAX_DURATION overrides it
  TOKENSWITCH_ROUTER_PROXY_REQUEST_BODY_MAX_DURATION_SECS Upload hard deadline, default 300 (legacy alias fallback)
  TOKENSWITCH_ROUTER_PROXY_REQUEST_BODY_FIRST_BYTE_TIMEOUT_SECS First nonempty body data timeout, default 30
  TOKENSWITCH_ROUTER_PROXY_REQUEST_BODY_IDLE_TIMEOUT_SECS Body data idle timeout, default 30
  TOKENSWITCH_ROUTER_PROXY_REQUEST_MEMORY_BUDGET_MB Shared ingress buffer/workspace budget, default 256 MiB
  TOKENSWITCH_ROUTER_PROXY_RESPONSE_HEADER_TIMEOUT_SECS Upstream response header timeout, default 120
  TOKENSWITCH_ROUTER_PROXY_STREAM_FIRST_EVENT_TIMEOUT_SECS Share stream first business-event timeout, default 120
  TOKENSWITCH_ROUTER_PROXY_RESPONSES_WS_IDLE_TIMEOUT_SECS Responses WebSocket idle timeout (seconds), default 300
  TOKENSWITCH_ROUTER_PROXY_RESPONSES_WS_MAX_CONNECTIONS Responses WebSocket connection limit, default 64
  TOKENSWITCH_ROUTER_PROXY_STREAM_IDLE_TIMEOUT_SECS Share stream business-idle timeout, default 900
  TOKENSWITCH_ROUTER_PROXY_DOWNSTREAM_STALL_TIMEOUT_SECS Downstream response stall timeout, default 120
  TOKENSWITCH_ROUTER_PROXY_MAX_REQUEST_LIFETIME_SECS Share request hard lifetime, default 7200
  TOKENSWITCH_ROUTER_RESEND_API_KEY        Resend API key for email login, required
  TOKENSWITCH_ROUTER_RESEND_FROM           Sender email, default noreply@[TUNNEL_DOMAIN]
  TOKENSWITCH_ROUTER_USE_LOCALHOST         Use http for localhost-style domains, default false
  TOKENSWITCH_ROUTER_LEASE_TTL_SECS        Tunnel lease ttl, default 60
  TOKENSWITCH_ROUTER_DATA_DIR              Router-owned local data directory
  TOKENSWITCH_ROUTER_DB_MODE               Business database mode: local or turso, default local
  TOKENSWITCH_ROUTER_DB_PATH               Local libSQL or Embedded Replica file path
  TOKENSWITCH_ROUTER_TURSO_URL              Turso URL, required in turso mode
  TOKENSWITCH_ROUTER_TURSO_AUTH_TOKEN       Turso token, required in turso mode
  TOKENSWITCH_ROUTER_DB_SYNC_INTERVAL_SECS  Embedded Replica pull interval, default 60
  TOKENSWITCH_ROUTER_CLEANUP_INTERVAL_SECS Cleanup interval, default 300
  TOKENSWITCH_ROUTER_LEASE_RETENTION_SECS  Lease retention period, default 86400
  TOKENSWITCH_ROUTER_REQUEST_LOG_RETENTION_DAYS Request history retention, default 30 (1-365)
  TOKENSWITCH_ROUTER_SHARE_ERROR_RETENTION_DAYS Share error history retention, default 3 (1-365)
  TOKENSWITCH_ROUTER_CLIENT_STALE_SECS     Remove ordinary Shares after no heartbeat, default 3600. Listings and unfinished subscriptions retain Shares for at least 7 days
  TOKENSWITCH_ROUTER_CLIENT_INSTALLATION_RETENTION_SECS Unlist offline Clients and remove runtime records once obligations and Share retention end, default 21600
  TOKENSWITCH_ROUTER_PAUSED_SHARE_STALE_SECS Delete paused Shares without market commitments after no update, default 3600
Default env file:
  $HOME/.tokenswitch-router/.env
  The file is auto-created on first start when missing.
"
    );
}

fn check_database_compatibility(config: &Config) -> Result<()> {
    if config.database.mode == DatabaseMode::Local {
        database_restore::ensure_idle(&config.database.path)?;
    }
    let connection =
        match config.database.mode {
            DatabaseMode::Local => crate::db::Connection::open(&config.database.path),
            DatabaseMode::Turso => crate::db::Connection::open_remote_replica(
                &config.database.path,
                config
                    .database
                    .turso_url
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("Turso database URL is not configured"))?,
                config.database.turso_auth_token.clone().ok_or_else(|| {
                    anyhow::anyhow!("Turso database auth token is not configured")
                })?,
            ),
        }?;
    crate::schema::check_compatibility(&connection)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{filter_registered_route_targets, validate_runtime_config};
    use crate::config::Config;
    use crate::store::ShareRouteTarget;

    #[test]
    fn filter_registered_route_targets_only_keeps_active_subdomains() {
        let filtered = filter_registered_route_targets(
            vec![
                ShareRouteTarget {
                    share_id: "share-1".into(),
                    installation_id: "inst-1".into(),
                    share_name: "Share 1".into(),
                    subdomain: "aaa".into(),
                    contract_version: 4,
                    capacity_pool_id: "pool-1".into(),
                    bindings: Default::default(),
                    support: Default::default(),
                    app_runtimes: Default::default(),
                },
                ShareRouteTarget {
                    share_id: "share-2".into(),
                    installation_id: "inst-2".into(),
                    share_name: "Share 2".into(),
                    subdomain: "bbb".into(),
                    contract_version: 4,
                    capacity_pool_id: "pool-2".into(),
                    bindings: Default::default(),
                    support: Default::default(),
                    app_runtimes: Default::default(),
                },
            ],
            vec!["bbb".into()],
        );

        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].share_id, "share-2");
        assert_eq!(filtered[0].subdomain, "bbb");
    }

    #[test]
    fn check_config_runtime_path_rejects_invalid_bark_configuration() {
        let mut config = Config::from_env();
        config.use_localhost = true;
        config.bark.enabled = false;
        config.bark.server_url = "http://bark.example.com".into();
        let error = validate_runtime_config(&config)
            .expect_err("check-config validation must include Bark settings");
        assert!(
            error
                .to_string()
                .contains("TOKENSWITCH_ROUTER_BARK_SERVER_URL")
        );
    }
}
