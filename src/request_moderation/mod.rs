//! Request moderation: local rules plus an optional guard model decide
//! whether an inbound inference request is let through, recorded or
//! blocked. See docs/routing/router-request-moderation-plan.md.
//!
//! The request path only reads an immutable [`Snapshot`] (settings,
//! categories, compiled rules) that is swapped whole on every change, so a
//! bad edit never half-applies and matching takes no locks beyond one
//! `RwLock` read.

mod activity;
pub mod api;
mod writer;
pub use writer::run_writer;
pub mod builtin;
pub mod events;
pub(crate) mod feedback;
pub mod guard;
pub mod hook;
pub mod input;
pub mod manage;
mod media;
pub mod normalize;
pub mod redact;
pub mod rules;
pub mod samples;
pub mod store;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

use self::guard::{GuardClient, GuardConfig, GuardFailure, Safety};
use self::input::Extracted;
use self::rules::{RuleHit, RuleSet, RuleStatus, Span, Tier};
use self::store::{CategoryRow, DailyCount, NewEvent, NewHit, SettingsRow};
use crate::error::AppError;
use crate::secret_ring::{KeyRingSpec, SecretRing};
use crate::store::AppStore;

pub const KEY_RING: KeyRingSpec = KeyRingSpec {
    label: "request moderation",
    key_file: "request-moderation-master-key",
    ring_env: "TOKENSWITCH_ROUTER_REQUEST_MODERATION_MASTER_KEYS",
    single_env: "TOKENSWITCH_ROUTER_REQUEST_MODERATION_MASTER_KEY",
};
pub const GUARD_KEY_AAD: &str = "request-moderation-guard-key:v1";
const CONTENT_TAG_DOMAIN: &str = "moderation-content:v1";
/// Observed and trial events kept per rule per UTC day.
pub const DAILY_EVENT_CAP: i64 = 200;
/// Rule id the guard model's hits are counted under.
pub const GUARD_RULE_ID: i64 = 0;
const FLUSH_INTERVAL: Duration = Duration::from_secs(30);

pub fn evidence_aad(request_id: &str) -> String {
    format!("request-moderation-evidence:v1:{request_id}")
}

pub fn sample_aad(category: &str) -> String {
    format!("request-moderation-sample:v1:{category}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Off,
    Observe,
    Enforce,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Observe => "observe",
            Self::Enforce => "enforce",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "observe" => Some(Self::Observe),
            "enforce" => Some(Self::Enforce),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CategoryMode {
    Inherit,
    Observe,
    Enforce,
}

impl CategoryMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Observe => "observe",
            Self::Enforce => "enforce",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "inherit" => Some(Self::Inherit),
            "observe" => Some(Self::Observe),
            "enforce" => Some(Self::Enforce),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GuardScope {
    /// Only requests with a signal-rule hit go to the guard model.
    Signal,
    /// Every request without a strict hit goes to the guard model.
    All,
}

impl GuardScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Signal => "signal",
            Self::All => "all",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "signal" => Some(Self::Signal),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CountPolicy {
    #[default]
    Auto,
    Manual,
    None,
}

impl CountPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
            Self::None => "none",
        }
    }

    fn parse(raw: &str) -> Self {
        match raw {
            "auto" => Self::Auto,
            "manual" => Self::Manual,
            _ => Self::None,
        }
    }
}

/// Which entrance a request came through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ingress {
    Share,
    Unified,
    Image,
    Gateway,
}

impl Ingress {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Share => "share",
            Self::Unified => "unified",
            Self::Image => "image",
            Self::Gateway => "gateway",
        }
    }
}

/// One inbound request to judge.
#[derive(Debug, Clone, Copy)]
pub struct ModerationRequest<'a> {
    /// The ingress request id; stable across unified-API candidates.
    pub request_id: &'a str,
    pub ingress: Ingress,
    pub app: &'a str,
    pub method: &'a str,
    pub path: &'a str,
    pub content_type: Option<&'a str>,
    pub body: &'a [u8],
    pub model: Option<&'a str>,
    pub user_id: Option<&'a str>,
    pub gateway_id: Option<&'a str>,
    pub share_id: Option<&'a str>,
    pub share_name: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Block(Block),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub request_id: String,
    pub category: String,
    pub category_name: String,
    /// `rule` or `model`.
    pub source: &'static str,
}

/// Everything the request path reads, swapped whole on every change.
pub struct Snapshot {
    pub settings: SettingsRow,
    pub guard: Option<Arc<GuardConfig>>,
    client: Arc<GuardClient>,
    /// The stored guard key could not be decrypted.
    pub guard_key_error: Option<String>,
    pub categories: Vec<CategoryRow>,
    pub rules: RuleSet,
    pub trials: RuleSet,
    /// Rule id → compile or parse error, for the admin view.
    pub rule_errors: HashMap<i64, String>,
}

impl Snapshot {
    fn empty() -> Self {
        Self {
            settings: SettingsRow {
                mode: Mode::Off,
                policy_session: false,
                guard_images: false,
                check_files: false,
                force_observe: false,
                guard_url: String::new(),
                guard_model: String::new(),
                guard_key: None,
                guard_scope: GuardScope::Signal,
                guard_timeout_ms: 1500,
                guard_concurrency: 16,
                ruleset_version: 0,
                revision: 0,
                updated_by: None,
                updated_ms: 0,
            },
            guard: None,
            client: Arc::new(GuardClient::new()),
            guard_key_error: None,
            categories: Vec::new(),
            rules: RuleSet::default(),
            trials: RuleSet::default(),
            rule_errors: HashMap::new(),
        }
    }

    pub fn category(&self, key: &str) -> Option<&CategoryRow> {
        self.categories.iter().find(|category| category.key == key)
    }

    /// The mode a category runs in: off when moderation is off, otherwise
    /// its own mode or the global one.
    pub fn effective_mode(&self, category: &str) -> Mode {
        let global = self.settings.mode;
        if global == Mode::Off {
            return Mode::Off;
        }
        if self.settings.force_observe {
            return Mode::Observe;
        }
        match self.category(category).map(|c| c.mode) {
            Some(CategoryMode::Observe) => Mode::Observe,
            Some(CategoryMode::Enforce) => Mode::Enforce,
            Some(CategoryMode::Inherit) | None => global,
        }
    }

    fn category_name(&self, key: &str) -> String {
        self.category(key)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| key.to_string())
    }
}

/// Counters for the settings page and alerting. Monotonic since start.
#[derive(Default)]
pub struct Metrics {
    pub checked: AtomicU64,
    pub skipped: AtomicU64,
    pub eval_micros: AtomicU64,
    pub signal_only: AtomicU64,
    pub guard_calls: AtomicU64,
    pub guard_cache_hits: AtomicU64,
    pub guard_unsafe: AtomicU64,
    pub guard_failures: [AtomicU64; 6],
    pub blocked: AtomicU64,
    pub observed: AtomicU64,
    pub events_capped: AtomicU64,
    pub event_write_failures: AtomicU64,
}

const FAILURES: [GuardFailure; 6] = [
    GuardFailure::Busy,
    GuardFailure::BreakerOpen,
    GuardFailure::Timeout,
    GuardFailure::Http,
    GuardFailure::Transport,
    GuardFailure::Format,
];

impl Metrics {
    fn bump(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    fn failure(&self, failure: GuardFailure) {
        if let Some(index) = FAILURES.iter().position(|f| *f == failure) {
            Self::bump(&self.guard_failures[index]);
        }
    }

    pub fn to_json(&self) -> Value {
        let load = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        let checked = load(&self.checked);
        let failures: serde_json::Map<String, Value> = FAILURES
            .iter()
            .zip(&self.guard_failures)
            .map(|(failure, counter)| (failure.as_str().to_string(), json!(load(counter))))
            .collect();
        json!({
            "checked": checked,
            "skipped": load(&self.skipped),
            "avgEvalMicros": if checked == 0 { 0 } else { load(&self.eval_micros) / checked },
            "signalOnly": load(&self.signal_only),
            "guardCalls": load(&self.guard_calls),
            "guardCacheHits": load(&self.guard_cache_hits),
            "guardUnsafe": load(&self.guard_unsafe),
            "guardFailures": failures,
            "blocked": load(&self.blocked),
            "observed": load(&self.observed),
            "eventsCapped": load(&self.events_capped),
            "eventWriteFailures": load(&self.event_write_failures),
        })
    }
}

#[derive(Default)]
struct ReloadState {
    loaded_ms: Option<i64>,
    error: Option<String>,
}

struct CompiledRules {
    rules: RuleSet,
    trials: RuleSet,
    errors: HashMap<i64, String>,
}

async fn compile_rows(version: i64, rows: Vec<store::RuleRow>) -> Result<CompiledRules, AppError> {
    tokio::task::spawn_blocking(move || {
        let mut live = Vec::with_capacity(rows.len());
        let mut drafts = Vec::new();
        let mut errors = HashMap::new();
        for mut row in rows {
            if let Some(error) = row.parse_error {
                errors.insert(row.def.id, error);
                continue;
            }
            if row.def.status == RuleStatus::Active
                && let Some(trial) = &row.trial
            {
                drafts.push(trial.trial_def(&row));
            }
            row.def.revision = row.live_revision.unwrap_or(row.def.revision);
            live.push(row.def);
        }
        let (rules, failures) = RuleSet::compile(version, live);
        let (trials, trial_failures) = RuleSet::compile(version, drafts);
        for (def, error) in failures.into_iter().chain(trial_failures) {
            errors.insert(def.id, error.to_string());
        }
        CompiledRules {
            rules,
            trials,
            errors,
        }
    })
    .await
    .map_err(|error| AppError::Internal(format!("compile moderation rules: {error}")))
}

/// What a judged request produces.
struct Outcome {
    blocked: bool,
    mode: Mode,
    source: &'static str,
    category: String,
    /// The rule the event is attributed to (cap and daily counts).
    primary_rule: i64,
    submitted: Option<String>,
}

pub struct ModerationRuntime {
    ring: SecretRing,
    state: RwLock<Arc<Snapshot>>,
    daily: Mutex<HashMap<(i64, String), DailyCount>>,
    writer: writer::EventWriter,
    activity: activity::Activity,
    last_reload: Mutex<ReloadState>,
    tunnel_domain: String,
    reload_lock: tokio::sync::Mutex<()>,
    pub metrics: Metrics,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl ModerationRuntime {
    pub fn new(ring: SecretRing, tunnel_domain: String) -> Self {
        Self {
            ring,
            state: RwLock::new(Arc::new(Snapshot::empty())),
            daily: Mutex::new(HashMap::new()),
            writer: writer::EventWriter::new(),
            activity: activity::Activity::default(),
            last_reload: Mutex::new(ReloadState::default()),
            tunnel_domain,
            reload_lock: tokio::sync::Mutex::new(()),
            metrics: Metrics::default(),
        }
    }

    #[cfg(test)]
    pub fn for_test() -> Self {
        Self::new(
            SecretRing::for_test_ring("request moderation", &[(1, 7)]),
            "router.example".into(),
        )
    }

    pub fn ring(&self) -> &SecretRing {
        &self.ring
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.state.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Syncs the built-in rules, then loads everything. Called at startup.
    pub async fn start(&self, store: &AppStore) -> Result<(), AppError> {
        {
            let conn = store.conn.lock().await;
            store::sync_builtin_rules(&conn, now_ms())?;
        }
        self.reload(store).await
    }

    /// Rebuilds the snapshot from the database and swaps it in. Rules that
    /// fail to compile are skipped and their error is stored.
    pub async fn reload(&self, store: &AppStore) -> Result<(), AppError> {
        let _guard = self.reload_lock.lock().await;
        let result = self.reload_inner(store).await;
        if result.is_err() {
            self.last_reload
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .error = Some("reload_failed".into());
        }
        result
    }

    async fn reload_inner(&self, store: &AppStore) -> Result<(), AppError> {
        let (settings, categories, rows) = {
            let conn = store.conn.lock().await;
            let tx = conn
                .transaction()
                .map_err(crate::market_wallet_policy::db_error(
                    "read moderation snapshot",
                ))?;
            let loaded = (
                store::load_settings(&tx)?,
                store::load_categories(&tx)?,
                store::load_rules(&tx)?,
            );
            tx.commit().map_err(crate::market_wallet_policy::db_error(
                "read moderation snapshot",
            ))?;
            loaded
        };
        let stored: HashMap<i64, String> = rows
            .iter()
            .filter_map(|row| row.compile_error.clone().map(|e| (row.def.id, e)))
            .collect();
        let compiled = compile_rows(settings.ruleset_version, rows).await?;
        // Recheck even when no compilation errors changed. A second
        // instance may have committed a new policy during compilation.
        let conn = store.conn.lock().await;
        if store::load_settings(&conn)?.ruleset_version != settings.ruleset_version {
            return Err(manage::conflict("policy", settings.ruleset_version));
        }
        if compiled.errors != stored {
            let list = compiled
                .errors
                .iter()
                .map(|(id, e)| (*id, e.clone()))
                .collect::<Vec<_>>();
            let tx = conn
                .transaction_with_behavior(crate::db::TransactionBehavior::Immediate)
                .map_err(crate::market_wallet_policy::db_error("save rule errors"))?;
            if store::load_settings(&tx)?.ruleset_version != settings.ruleset_version {
                return Err(manage::conflict("policy", settings.ruleset_version));
            }
            store::set_compile_errors(&tx, &list)?;
            tx.commit()
                .map_err(crate::market_wallet_policy::db_error("save rule errors"))?;
        }
        self.install(settings, categories, compiled);
        Ok(())
    }

    fn install(
        &self,
        settings: SettingsRow,
        categories: Vec<CategoryRow>,
        compiled: CompiledRules,
    ) {
        let previous = self.snapshot();
        let (guard, guard_key_error) = self.guard_config(&settings, previous.guard.as_deref());
        let client = if previous.settings.revision == settings.revision {
            previous.client.clone()
        } else {
            Arc::new(GuardClient::new())
        };
        let snapshot = Snapshot {
            settings,
            guard,
            guard_key_error,
            client,
            categories,
            rules: compiled.rules,
            trials: compiled.trials,
            rule_errors: compiled.errors,
        };
        *self.state.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(snapshot);
        *self.last_reload.lock().unwrap_or_else(|e| e.into_inner()) = ReloadState {
            loaded_ms: Some(now_ms()),
            error: None,
        };
    }

    fn guard_config(
        &self,
        settings: &SettingsRow,
        previous: Option<&GuardConfig>,
    ) -> (Option<Arc<GuardConfig>>, Option<String>) {
        let url = settings.guard_url.trim();
        let model = settings.guard_model.trim();
        if url.is_empty() || model.is_empty() {
            return (None, None);
        }
        if !guard::valid_endpoint(url, &self.tunnel_domain) {
            return (None, Some("invalid_endpoint".into()));
        }
        let api_key = match &settings.guard_key {
            Some((ciphertext, nonce, version)) => {
                match self.ring.open(ciphertext, nonce, GUARD_KEY_AAD, *version) {
                    Ok(key) => Some(key),
                    Err(error) => {
                        tracing::warn!(%error, "request moderation guard key unreadable");
                        return (None, Some("key_unreadable".into()));
                    }
                }
            }
            None => None,
        };
        let concurrency = usize::try_from(settings.guard_concurrency.clamp(1, 256)).unwrap_or(16);
        // Keep the semaphore (and its in-flight permits) when the limit is
        // unchanged.
        let slots = match previous {
            Some(old) if old.concurrency == concurrency => old.slots.clone(),
            _ => Arc::new(Semaphore::new(concurrency)),
        };
        let config = GuardConfig {
            endpoint: guard::chat_endpoint(url),
            model: model.to_string(),
            api_key,
            timeout: Duration::from_millis(
                u64::try_from(settings.guard_timeout_ms.clamp(200, 10_000)).unwrap_or(1500),
            ),
            concurrency,
            slots,
        };
        (Some(Arc::new(config)), None)
    }

    /// A guard config from unsaved form values, for "test connection".
    pub fn draft_guard_config(
        url: &str,
        model: &str,
        api_key: Option<Zeroizing<String>>,
        timeout_ms: i64,
    ) -> GuardConfig {
        GuardConfig {
            endpoint: guard::chat_endpoint(url),
            model: model.trim().to_string(),
            api_key,
            timeout: Duration::from_millis(
                u64::try_from(timeout_ms.clamp(200, 10_000)).unwrap_or(1500),
            ),
            concurrency: 1,
            slots: Arc::new(Semaphore::new(1)),
        }
    }

    fn count(&self, rule_id: i64, day: &str, update: impl FnOnce(&mut DailyCount)) {
        let mut daily = self.daily.lock().unwrap_or_else(|e| e.into_inner());
        update(daily.entry((rule_id, day.to_string())).or_default());
    }

    /// Decisions are made on one immutable snapshot per request.
    #[cfg(test)]
    pub async fn moderate(self: &Arc<Self>, request: ModerationRequest<'_>) -> Verdict {
        self.moderate_with(request, None).await
    }

    async fn moderate_with(
        self: &Arc<Self>,
        request: ModerationRequest<'_>,
        subject: Option<&mut feedback::Subject>,
    ) -> Verdict {
        let snap = self.snapshot();
        if snap.settings.mode == Mode::Off {
            return Verdict::Allow;
        }
        let started = Instant::now();
        let mut media = media::Media::new(
            snap.settings.guard_images && snap.guard.is_some(),
            snap.settings.check_files,
        );
        let (text, mut coverage) = match input::extract_with(
            request.method,
            request.path,
            request.content_type,
            request.body,
            &mut media,
        ) {
            Extracted::Skip => {
                self.activity.add(&request, "skipped");
                Metrics::bump(&self.metrics.skipped);
                return Verdict::Allow;
            }
            Extracted::Text { text, coverage } => (text, coverage),
        };
        if coverage.images > 0 {
            self.activity.add(&request, "has_images");
        }
        if coverage.files > 0 {
            self.activity.add(&request, "has_files");
        }
        if coverage.checked_files > 0 {
            self.activity.add(&request, "files_checked");
        }
        if text.trim().is_empty() && media.images.is_empty() {
            self.activity
                .add(&request, coverage.missing.unwrap_or("no_text"));
            Metrics::bump(&self.metrics.skipped);
            return Verdict::Allow;
        }
        let norm = normalize::normalize(&text);
        drop(text);
        if let Some(subject) = subject
            && !norm.is_empty()
        {
            subject.content = self
                .ring
                .lookup_tags(CONTENT_TAG_DOMAIN, &norm)
                .into_iter()
                .next();
        }
        let hits: Vec<RuleHit> = snap
            .rules
            .evaluate(&norm)
            .into_iter()
            .filter(RuleHit::matched)
            .collect();
        let trial_hits = snap
            .trials
            .evaluate(&norm)
            .into_iter()
            .filter(RuleHit::matched)
            .collect::<Vec<_>>();
        if coverage.truncated {
            self.activity.add(&request, "truncated");
        }
        self.activity.latency(&request, started.elapsed());
        Metrics::bump(&self.metrics.checked);
        self.metrics
            .eval_micros
            .fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);

        let created_ms = now_ms();
        let day = store::day_of(created_ms);
        let def = |hit: &RuleHit| &snap.rules.rules[hit.rule].def;
        if !snap.trials.is_empty() && (!hits.is_empty() || !trial_hits.is_empty()) {
            let live: std::collections::HashSet<_> = hits.iter().map(|h| def(h).id).collect();
            let draft: std::collections::HashSet<_> = trial_hits.iter().map(|h| h.rule).collect();
            for (index, trial) in snap.trials.rules.iter().enumerate() {
                self.activity.compare(
                    &day,
                    &trial.def,
                    live.contains(&trial.def.id),
                    draft.contains(&index),
                );
            }
        }
        for hit in &hits {
            self.count(def(hit).id, &day, |c| c.hits += 1);
        }
        let of = |tier: Option<Tier>, status: RuleStatus| -> Vec<&RuleHit> {
            hits.iter()
                .filter(|h| def(h).status == status && tier.is_none_or(|t| def(h).tier == t))
                .collect()
        };
        let strict = of(Some(Tier::Strict), RuleStatus::Active);
        let signal = of(Some(Tier::Signal), RuleStatus::Active);
        let trial = of(None, RuleStatus::Trial);

        let mut outcome: Option<Outcome> = None;
        let mut guard_report = None;
        if let Some(first) = strict.first() {
            // A strict rule in an enforcing category decides alone; the guard
            // model is not asked.
            let enforcing = strict
                .iter()
                .find(|h| snap.effective_mode(&def(h).category) == Mode::Enforce);
            let (hit, blocked) = match enforcing {
                Some(hit) => (*hit, true),
                None => (*first, false),
            };
            outcome = Some(Outcome {
                blocked,
                mode: snap.effective_mode(&def(hit).category),
                source: "rule",
                category: def(hit).category.clone(),
                primary_rule: def(hit).id,
                submitted: None,
            });
        }
        // A strict hit that only observes must not switch the guard off: an
        // observe-only rule would otherwise shield everything the guard
        // would block in an enforcing category.
        let strict_blocks = outcome.as_ref().is_some_and(|o| o.blocked);
        if !strict_blocks
            && let Some(config) = snap.guard.as_ref().filter(|_| {
                !media.images.is_empty()
                    || !signal.is_empty()
                    || snap.settings.guard_scope == GuardScope::All
            })
        {
            let spans: Vec<Span> = signal
                .iter()
                .flat_map(|h| h.spans.iter().copied())
                .collect();
            let submitted = guard::submission(&norm, &spans);
            self.activity.add(&request, "guard_attempt");
            let call = snap
                .client
                .judge_media(config, &submitted, &media.images)
                .await;
            if call.result.is_ok() && !media.images.is_empty() {
                coverage.checked_images = media.images.len() as u32;
                self.activity.add(&request, "images_checked");
            }
            if call.cached {
                Metrics::bump(&self.metrics.guard_cache_hits);
                self.activity.add(&request, "guard_cached");
            } else if call.joined {
                self.activity.add(&request, "guard_joined");
            } else if call.called {
                self.activity.add(&request, "guard_calls");
                Metrics::bump(&self.metrics.guard_calls);
            }
            guard_report = Some(call.to_json());
            match &call.result {
                Ok(verdict) if verdict.safety == Safety::Unsafe => {
                    Metrics::bump(&self.metrics.guard_unsafe);
                    self.count(GUARD_RULE_ID, &day, |c| c.hits += 1);
                    let mapped: Vec<&CategoryRow> = snap
                        .categories
                        .iter()
                        .filter(|c| {
                            c.guard_category
                                .as_deref()
                                .is_some_and(|g| verdict.categories.iter().any(|v| v == g))
                        })
                        .collect();
                    let blocking = mapped.iter().find(|c| {
                        c.model_blockable && snap.effective_mode(&c.key) == Mode::Enforce
                    });
                    let (category, blocked) = match (blocking, mapped.first()) {
                        (Some(c), _) => (c.key.clone(), true),
                        (None, Some(c)) => (c.key.clone(), false),
                        (None, None) => (
                            signal
                                .first()
                                .map(|h| def(h).category.clone())
                                .unwrap_or_else(|| "other".to_string()),
                            false,
                        ),
                    };
                    // An observing strict hit keeps its (rule) evidence
                    // unless the guard blocks.
                    if blocked || outcome.is_none() {
                        outcome = Some(Outcome {
                            blocked,
                            mode: snap.effective_mode(&category),
                            source: "model",
                            category,
                            primary_rule: GUARD_RULE_ID,
                            submitted: Some(submitted),
                        });
                    }
                }
                Ok(_) => {}
                Err(failure) => {
                    self.activity.add(&request, failure.as_str());
                    self.activity.add(&request, "guard_degraded");
                    self.metrics.failure(*failure);
                }
            }
        } else if !strict_blocks && !signal.is_empty() && outcome.is_none() {
            Metrics::bump(&self.metrics.signal_only);
        }
        self.activity.add(
            &request,
            if coverage.truncated
                || coverage.images > coverage.checked_images
                || coverage.files > coverage.checked_files
            {
                "partial"
            } else {
                "full"
            },
        );
        if outcome.is_none()
            && let Some(first) = trial
                .first()
                .map(|h| def(h))
                .or_else(|| trial_hits.first().map(|h| &snap.trials.rules[h.rule].def))
        {
            outcome = Some(Outcome {
                blocked: false,
                mode: snap.effective_mode(&first.category),
                source: "trial",
                category: first.category.clone(),
                primary_rule: first.id,
                submitted: None,
            });
        }
        let Some(outcome) = outcome else {
            return Verdict::Allow;
        };
        if outcome.blocked {
            Metrics::bump(&self.metrics.blocked);
        } else {
            Metrics::bump(&self.metrics.observed);
        }

        let mut event_hits = Vec::new();
        let mut hit_spans = Vec::new();
        let mut decision_revision = None;
        let mut co_block = false;
        for (hit, rule) in hits.iter().map(|h| (h, def(h))).chain(
            trial_hits
                .iter()
                .map(|h| (h, &snap.trials.rules[h.rule].def)),
        ) {
            let mode = snap.effective_mode(&rule.category);
            let role = if rule.status == RuleStatus::Trial {
                if outcome.source == "trial" && outcome.primary_rule == rule.id {
                    decision_revision = Some(rule.revision);
                }
                "trial"
            } else if rule.tier == Tier::Signal {
                "signal"
            } else if outcome.source == "rule" && outcome.primary_rule == rule.id {
                decision_revision = Some(rule.revision);
                "primary"
            } else if mode == Mode::Enforce {
                co_block = true;
                "co_block"
            } else {
                "observe"
            };
            event_hits.push(NewHit {
                rule_id: rule.id,
                rule_revision: rule.revision,
                tier: rule.tier.as_str(),
                rule_status: rule.status.as_str(),
                role,
                effective_mode: mode,
                name: rule.name.clone(),
            });
            hit_spans.push((rule.id, rule.revision, hit.spans.clone()));
        }
        hit_spans.sort_by_key(|(id, rev, _)| {
            !(*id == outcome.primary_rule && Some(*rev) == decision_revision)
        });
        let count_policy = snap
            .category(&outcome.category)
            .map(|c| {
                if outcome.source == "model" && coverage.checked_images > 0 {
                    // Image evidence is not retained. Never turn a vision decision into a strike.
                    CountPolicy::None
                } else if outcome.source == "model" {
                    c.model_count_policy
                } else {
                    c.rule_count_policy
                }
            })
            .unwrap_or(CountPolicy::None);
        let evidence = if hit_spans.is_empty() {
            outcome
                .submitted
                .as_deref()
                .map(redact::build_from_submission)
        } else {
            Some(redact::build_versioned(&norm, &hit_spans))
        };
        let evidence = evidence.and_then(|evidence| {
            let json = serde_json::to_string(&evidence).ok()?;
            match self.ring.seal(&json, &evidence_aad(request.request_id)) {
                Ok((ciphertext, nonce)) => Some((ciphertext, nonce, self.ring.version)),
                Err(error) => {
                    tracing::warn!(%error, "seal request moderation evidence failed");
                    None
                }
            }
        });
        let event = NewEvent {
            request_id: request.request_id.to_string(),
            created_ms,
            mode: outcome.mode,
            blocked: outcome.blocked,
            source: outcome.source,
            category: outcome.category.clone(),
            ingress: request.ingress.as_str(),
            method: request.method.to_ascii_uppercase(),
            path: request.path.split('?').next().unwrap_or_default().chars().take(512).collect(),
            model: request.model.map(|m| m.chars().take(200).collect()),
            user_id: request.user_id.map(str::to_string),
            gateway_id: request.gateway_id.map(str::to_string),
            share_id: request.share_id.map(str::to_string),
            share_name: request.share_name.map(str::to_string),
            ruleset_version: snap.rules.version,
            coverage_json: serde_json::to_string(&coverage).unwrap_or_else(|_| "{}".into()),
            guard_json: guard_report.as_ref().map(Value::to_string),
            content_tags: self.ring.lookup_tags(CONTENT_TAG_DOMAIN, &norm),
            count_policy,
            decision_rule_id: (outcome.source != "model").then_some(outcome.primary_rule),
            decision_rule_revision: decision_revision,
            decision_reason: if co_block {
                "multiple"
            } else if outcome.source == "rule" {
                "strict"
            } else {
                outcome.source
            },
            app_type: request.app.into(),
            category_name: snap.category_name(&outcome.category),
            policy_json: json!({
                "defaultMode": snap.settings.mode,
                "forceObserve": snap.settings.force_observe,
                "countPolicy": count_policy,
                "guardScope": snap.settings.guard_scope,
                "modelBlockable": snap.category(&outcome.category).is_some_and(|c| c.model_blockable),
            }).to_string(),
            hits: event_hits,
            evidence,
        };
        let verdict = if outcome.blocked {
            Verdict::Block(Block {
                request_id: request.request_id.to_string(),
                category_name: snap.category_name(&outcome.category),
                category: outcome.category,
                source: outcome.source,
            })
        } else {
            Verdict::Allow
        };
        self.writer.enqueue(event, &self.metrics).await;
        verdict
    }

    /// Writes the in-memory rule counters.
    pub async fn flush(&self, store: &AppStore) {
        self.activity.flush(store).await;
        let conn = store.conn.lock().await;
        let pending: Vec<((i64, String), DailyCount)> = {
            let mut daily = self.daily.lock().unwrap_or_else(|e| e.into_inner());
            daily.drain().collect()
        };
        if pending.is_empty() {
            return;
        }
        let result = store::flush_daily(&conn, &pending);
        if let Err(error) = result {
            tracing::warn!(%error, "flush request moderation counters failed");
            let mut daily = self.daily.lock().unwrap_or_else(|e| e.into_inner());
            for (key, count) in pending {
                let entry = daily.entry(key).or_default();
                entry.hits += count.hits;
            }
        }
    }

    /// Reloads when another instance changed settings or rules (both bump
    /// the settings row).
    pub async fn reload_if_changed(&self, store: &AppStore) {
        let stored = {
            let conn = store.conn.lock().await;
            store::load_settings(&conn)
        };
        let current = self.snapshot();
        let changed = match stored {
            Ok(settings) => {
                settings.revision != current.settings.revision
                    || settings.ruleset_version != current.settings.ruleset_version
            }
            Err(error) => {
                tracing::warn!(%error, "read request moderation settings failed");
                return;
            }
        };
        if changed && let Err(error) = self.reload(store).await {
            tracing::warn!(%error, "reload request moderation failed");
        }
    }

    /// Counters not yet flushed, merged into `stored` (for rule statistics).
    pub fn pending_counts(&self) -> Vec<((i64, String), DailyCount)> {
        let daily = self.daily.lock().unwrap_or_else(|e| e.into_inner());
        daily.iter().map(|(k, v)| (k.clone(), *v)).collect()
    }
}

/// Flushes the rule counters and picks up changes made on other instances,
/// every 30 seconds.
pub async fn run_flusher(runtime: Arc<ModerationRuntime>, store: AppStore) -> anyhow::Result<()> {
    let mut interval = tokio::time::interval(FLUSH_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        runtime.flush(&store).await;
        runtime.reload_if_changed(&store).await;
        if let Err(error) = store::drain_expired(&store).await {
            tracing::warn!(%error,"clean expired moderation data failed");
        }
    }
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
