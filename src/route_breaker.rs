//! Process-local, bounded circuit breakers for explicit model-route candidates.
//! Routed attempts open and close it. A verified limit reset can only advance
//! a probe. Share health probes never do. Saves publish the new
//! configuration under the Store connection (Store connection -> registry,
//! never the reverse); results are checked against it and written under one
//! registry lock (`record_fenced`), without the Store connection.
//!
//! Two scopes share one registry. A route scope (the route ID) holds failures
//! that may depend on the model the route asks for. A target scope
//! (`target_scope(user, app)`) holds account-level failures — offline tunnel,
//! revoked credentials, rate limits — that every route of the same user and
//! app should learn from at once. A failed half-open probe doubles the next
//! cooldown, so a rate-limited target is not re-probed every minute.
//! After the queue runs out, live Shares held back only by route failures or
//! account sign-in failures can still answer without a probe. Only a 2xx can
//! clear the observed cooldowns. An explicit account wait still takes effect.
pub(crate) mod claude;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const FAILURE_THRESHOLD: u32 = 3;
const COOLDOWN: Duration = Duration::from_secs(60);
/// Upper bound for an upstream `Retry-After`.
const MAX_COOLDOWN: Duration = Duration::from_secs(1800);
/// Upper bound for the doubled cooldown after repeated failed probes.
const MAX_BACKOFF: Duration = Duration::from_secs(1800);
const IDLE_TTL: Duration = Duration::from_secs(3600);
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(600);
const MAX_BREAKER_STATES: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BreakerPhase {
    Closed,
    Open,
    HalfOpen,
}

#[derive(Debug)]
struct BreakerState {
    phase: BreakerPhase,
    consecutive_failures: u32,
    open_until: Option<Instant>,
    probe: Option<u64>,
    last_touched_at: Instant,
    /// Failed half-open probes since the target last answered successfully.
    open_streak: u32,
    reason: &'static str,
    opened_at_ms: i64,
    /// The caller's own Retry-After, independent of the next probe.
    resets_at_ms: Option<i64>,
    opening: u64,
    shared_limit: Option<claude::Rejection>,
    last_reset_ms: i64,
}
impl BreakerState {
    fn new(now: Instant) -> Self {
        Self {
            phase: BreakerPhase::Closed,
            consecutive_failures: 0,
            open_until: None,
            probe: None,
            last_touched_at: now,
            open_streak: 0,
            reason: "failure",
            opened_at_ms: 0,
            resets_at_ms: None,
            opening: 0,
            shared_limit: None,
            last_reset_ms: 0,
        }
    }
}

/// The breaker scope for account-level failures of one user's target for one
/// app. Route IDs are UUIDs, so this can never collide with a route scope.
pub fn target_scope(user_id: &str, app_type: &str) -> String {
    format!("target\u{0}{user_id}\u{0}{app_type}")
}

/// Which scope a permit's probe guard belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerScope {
    Target,
    Route,
}

/// A permit across both scopes. At most one probe guard is held.
#[derive(Debug)]
pub enum ScopedPermit {
    Allowed {
        guard: Option<(BreakerScope, ProbePermitGuard)>,
    },
    Rejected,
    ProbeDeferred,
}

#[derive(Debug)]
struct RouteConfiguration {
    user_id: String,
    revision: u64,
    targets: HashSet<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BreakerKey {
    route_id: String,
    target_share_id: String,
}
impl BreakerKey {
    fn new(route: &str, target: &str) -> Self {
        Self {
            route_id: route.into(),
            target_share_id: target.into(),
        }
    }
}
#[derive(Debug, Default)]
struct RegistryInner {
    states: HashMap<BreakerKey, BreakerState>,
    /// The saved revision and targets of each route seen since start, so a
    /// result can be checked against the current configuration in memory.
    routes: HashMap<String, RouteConfiguration>,
    next_probe: u64,
    next_opening: u64,
    capacity_dropped: u64,
    last_capacity_warning: Option<Instant>,
}
/// Not Clone/Copy: dropping an unfinished probe releases precisely its permit.
#[derive(Debug)]
pub struct ProbePermitGuard {
    inner: Arc<RwLock<RegistryInner>>,
    key: BreakerKey,
    generation: u64,
    armed: bool,
    pub(crate) reset_probe: bool,
    pub(crate) resets_at_ms: Option<i64>,
}
impl Drop for ProbePermitGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = inner.states.get_mut(&self.key) {
            if state.probe == Some(self.generation) {
                state.probe = None;
                // Cancellation is neutral, not a success or a fresh cooldown.
                state.phase = BreakerPhase::HalfOpen;
            }
        }
    }
}
#[derive(Debug)]
pub enum BreakerPermit {
    Allowed {
        guard: Option<ProbePermitGuard>,
    },
    Rejected,
    /// The cooldown is over and the probe is free, but the caller declined to
    /// probe now. The probe stays free for a later acquire to take.
    ProbeDeferred,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerOutcome {
    Success,
    Failure {
        retry_after: Option<Duration>,
    },
    /// A failure that proves the target is unusable right now (revoked
    /// credentials, a rate limit with an explicit wait): open on the first one.
    DefinitiveFailure {
        retry_after: Option<Duration>,
    },
    RateLimited {
        retry_after: Option<Duration>,
        shared: Option<claude::Rejection>,
    },
    Offline,
    Neutral,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Cooldown {
    pub remaining_secs: u64,
    pub scope: &'static str,
    pub reason: &'static str,
    pub opened_at_ms: i64,
    pub resets_at_ms: Option<i64>,
    pub window: Option<&'static str>,
    pub rejecting: bool,
}

impl Cooldown {
    pub(crate) fn rate_limited(&self) -> bool {
        self.scope == "account" && self.reason == "rate_limited"
    }

    pub(crate) fn allows_last_resort(&self) -> bool {
        matches!(
            (self.scope, self.reason),
            ("route", "failure") | ("account", "unauthorized")
        )
    }
}

/// A read-only snapshot. The opening number survives a transition to half
/// open, but changes even if a new wait starts in the same millisecond.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct LastResort {
    route: Option<u64>,
    account: Option<u64>,
}

pub(crate) struct ScopedCooldowns {
    pub wait: Option<Cooldown>,
    pub rules_view: Option<Cooldown>,
    pub last_resort: Option<LastResort>,
}

/// What a result must still match when it is written.
#[derive(Debug, Clone, Copy)]
pub enum RecordFence<'a> {
    /// Tests and callers that already hold the configuration.
    None,
    /// Route scope: the rule still has this revision and the target.
    Route { user_id: &'a str, revision: u64 },
    /// Account scope: some current rule of the user still lists the target,
    /// so a late result for a removed Share does not come back.
    Account { user_id: &'a str },
}
impl RecordFence<'_> {
    fn holds(self, inner: &RegistryInner, route: &str, target: &str) -> bool {
        match self {
            RecordFence::None => true,
            RecordFence::Route { user_id, revision } => {
                inner.routes.get(route).is_some_and(|current| {
                    current.user_id == user_id
                        && current.revision == revision
                        && current.targets.contains(target)
                })
            }
            RecordFence::Account { user_id } => inner
                .routes
                .values()
                .any(|current| current.user_id == user_id && current.targets.contains(target)),
        }
    }
}
#[derive(Debug)]
pub struct RouteBreakerRegistry {
    inner: Arc<RwLock<RegistryInner>>,
    capacity: usize,
}
impl Default for RouteBreakerRegistry {
    fn default() -> Self {
        Self {
            inner: Arc::new(RwLock::new(RegistryInner::default())),
            capacity: MAX_BREAKER_STATES,
        }
    }
}
impl RouteBreakerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read-only: would `acquire` reject this target right now? Never takes or
    /// touches a probe, so a dry run can report `circuit_open` without changing
    /// what the next real request sees.
    pub fn rejects(&self, route: &str, target: &str) -> bool {
        let now = Instant::now();
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        inner
            .states
            .get(&BreakerKey::new(route, target))
            .is_some_and(|state| match state.phase {
                BreakerPhase::Closed => false,
                BreakerPhase::Open if state.open_until.is_some_and(|until| now < until) => true,
                _ => state.probe.is_some(),
            })
    }

    /// `allow_probe: false` returns `ProbeDeferred` instead of taking a probe.
    pub fn acquire(&self, route: &str, target: &str, allow_probe: bool) -> BreakerPermit {
        self.acquire_at(route, target, allow_probe, Instant::now())
    }
    fn acquire_at(
        &self,
        route: &str,
        target: &str,
        allow_probe: bool,
        now: Instant,
    ) -> BreakerPermit {
        let key = BreakerKey::new(route, target);
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let Some(state) = inner.states.get_mut(&key) else {
            return BreakerPermit::Allowed { guard: None };
        };
        state.last_touched_at = now;
        match state.phase {
            BreakerPhase::Closed => return BreakerPermit::Allowed { guard: None },
            BreakerPhase::Open if state.open_until.is_some_and(|until| now < until) => {
                return BreakerPermit::Rejected;
            }
            _ if state.probe.is_some() => return BreakerPermit::Rejected,
            _ if !allow_probe => return BreakerPermit::ProbeDeferred,
            _ => {}
        }
        // Exhaustion is fail-closed; never recycle an old permit number (ABA).
        let Some(generation) = inner.next_probe.checked_add(1) else {
            return BreakerPermit::Rejected;
        };
        inner.next_probe = generation;
        let state = inner
            .states
            .get_mut(&key)
            .expect("state under the same lock");
        state.phase = BreakerPhase::HalfOpen;
        state.probe = Some(generation);
        BreakerPermit::Allowed {
            guard: Some(ProbePermitGuard {
                inner: self.inner.clone(),
                key,
                generation,
                armed: true,
                reset_probe: state.last_reset_ms > 0 && state.shared_limit.is_some(),
                resets_at_ms: state.resets_at_ms,
            }),
        }
    }

    pub fn needs_record(&self, route: &str, target: &str, outcome: BreakerOutcome) -> bool {
        match outcome {
            BreakerOutcome::Neutral => false,
            BreakerOutcome::Failure { .. }
            | BreakerOutcome::DefinitiveFailure { .. }
            | BreakerOutcome::RateLimited { .. }
            | BreakerOutcome::Offline => true,
            BreakerOutcome::Success => self
                .inner
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .states
                .contains_key(&BreakerKey::new(route, target)),
        }
    }

    pub fn record(
        &self,
        route: &str,
        target: &str,
        guard: Option<ProbePermitGuard>,
        outcome: BreakerOutcome,
    ) {
        self.record_fenced_at(
            route,
            target,
            guard,
            outcome,
            RecordFence::None,
            Instant::now(),
        );
    }
    /// `record`, applied only when `fence` still holds. The check and the
    /// write share one lock, so a save that lands in between cannot be undone
    /// by a result from the configuration it replaced.
    pub fn record_fenced(
        &self,
        route: &str,
        target: &str,
        guard: Option<ProbePermitGuard>,
        outcome: BreakerOutcome,
        fence: RecordFence<'_>,
    ) {
        self.record_fenced_at(route, target, guard, outcome, fence, Instant::now());
    }
    #[cfg(test)]
    fn record_at(
        &self,
        route: &str,
        target: &str,
        guard: Option<ProbePermitGuard>,
        outcome: BreakerOutcome,
        now: Instant,
    ) {
        self.record_fenced_at(route, target, guard, outcome, RecordFence::None, now);
    }
    fn record_fenced_at(
        &self,
        route: &str,
        target: &str,
        mut guard: Option<ProbePermitGuard>,
        outcome: BreakerOutcome,
        fence: RecordFence<'_>,
        now: Instant,
    ) {
        if matches!(outcome, BreakerOutcome::Neutral) {
            return;
        } // guard Drop
        let key = BreakerKey::new(route, target);
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        // Returning here drops `inner` before the guard, whose Drop locks again.
        if !fence.holds(&inner, route, target) {
            return;
        }
        if let Some(permit) = &guard {
            // Removal/recreation, or a stale result, must not consume a new probe.
            if permit.key != key
                || inner.states.get(&key).and_then(|s| s.probe) != Some(permit.generation)
            {
                return;
            }
        } else if inner
            .states
            .get(&key)
            .is_some_and(|s| s.phase != BreakerPhase::Closed)
        {
            // A Closed request that completed after the breaker opened cannot
            // release/overwrite its later probe or erase the new cooldown.
            return;
        }
        if let Some(permit) = &mut guard {
            permit.armed = false;
        }
        self.record_locked(&mut inner, key, outcome, guard.is_some(), now);
    }

    /// Last-resort attempts never own a probe. Check the saved rule even for
    /// account results, then settle only the openings seen at dispatch.
    pub(crate) fn record_last_resort(
        &self,
        route: &str,
        account: &str,
        target: &str,
        seen: LastResort,
        fence: RecordFence<'_>,
        outcome: BreakerOutcome,
    ) {
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if !fence.holds(&inner, route, target) {
            return;
        }
        for (id, opening) in [(route, seen.route), (account, seen.account)] {
            let key = BreakerKey::new(id, target);
            let current = inner
                .states
                .get(&key)
                .filter(|s| s.phase != BreakerPhase::Closed)
                .map(|s| s.opening);
            if current != opening {
                continue;
            }
            match outcome {
                BreakerOutcome::Success if opening.is_some() => {
                    inner.states.remove(&key);
                }
                BreakerOutcome::RateLimited {
                    retry_after: Some(_),
                    ..
                } if id == account => {
                    self.record_locked(&mut inner, key, outcome, false, Instant::now());
                }
                _ => {}
            }
        }
    }

    fn record_locked(
        &self,
        inner: &mut RegistryInner,
        key: BreakerKey,
        outcome: BreakerOutcome,
        probe_failed: bool,
        now: Instant,
    ) {
        if matches!(outcome, BreakerOutcome::Success) {
            inner.states.remove(&key);
            return;
        }
        if !inner.states.contains_key(&key) && inner.states.len() >= self.capacity {
            Self::sweep_inner(inner, now);
            if inner.states.len() >= self.capacity {
                inner.capacity_dropped = inner.capacity_dropped.saturating_add(1);
                if inner
                    .last_capacity_warning
                    .is_none_or(|last| now.saturating_duration_since(last) >= SWEEP_INTERVAL)
                {
                    tracing::warn!(
                        dropped = inner.capacity_dropped,
                        "model route breaker capacity reached; new keys are temporarily untracked"
                    );
                    inner.last_capacity_warning = Some(now);
                }
                return;
            }
        }
        let state = inner
            .states
            .entry(key)
            .or_insert_with(|| BreakerState::new(now));
        state.last_touched_at = now;
        state.probe = None;
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        let (retry_after, definitive, reason, shared) = match outcome {
            BreakerOutcome::Failure { retry_after } => (retry_after, false, "failure", None),
            BreakerOutcome::DefinitiveFailure { retry_after } => {
                (retry_after, true, "unauthorized", None)
            }
            BreakerOutcome::RateLimited {
                retry_after,
                shared,
            } => (retry_after, retry_after.is_some(), "rate_limited", shared),
            BreakerOutcome::Offline => (None, false, "offline", None),
            BreakerOutcome::Success | BreakerOutcome::Neutral => unreachable!(),
        };
        if probe_failed || definitive || state.consecutive_failures >= FAILURE_THRESHOLD {
            if probe_failed {
                state.open_streak = state.open_streak.saturating_add(1);
            }
            state.phase = BreakerPhase::Open;
            state.reason = reason;
            state.shared_limit = shared;
            inner.next_opening += 1;
            state.opening = inner.next_opening;
            state.opened_at_ms = chrono::Utc::now().timestamp_millis();
            state.resets_at_ms = match outcome {
                BreakerOutcome::RateLimited { .. } => retry_after
                    .and_then(|wait| upstream_reset_ms(state.opened_at_ms, wait))
                    .or_else(|| state.resets_at_ms.filter(|&at| at > state.opened_at_ms)),
                _ => None,
            };
            let backoff = if probe_failed { state.open_streak } else { 0 };
            state.open_until = Some(now + cooldown(retry_after, backoff));
        }
    }

    /// A live tunnel ends only an offline wait. The usual half-open permit
    /// still admits just one probe, and a real response must close the breaker.
    pub(crate) fn tunnel_restored(&self, account: &str, target: &str) -> bool {
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = inner.states.get_mut(&BreakerKey::new(account, target))
            && state.phase == BreakerPhase::Open
            && state.reason == "offline"
        {
            state.open_until = None;
            return true;
        }
        false
    }

    /// Acquire across the target scope, then the route scope. A target-scope
    /// rejection wins. A target-scope probe is only taken when the route scope
    /// would let the request through, so a probe never bypasses a route that is
    /// still cooling down.
    pub fn acquire_scoped(
        &self,
        route: &str,
        target_scope: &str,
        target: &str,
        allow_probe: bool,
    ) -> ScopedPermit {
        match self.acquire(target_scope, target, allow_probe) {
            BreakerPermit::Rejected => ScopedPermit::Rejected,
            BreakerPermit::ProbeDeferred => ScopedPermit::ProbeDeferred,
            BreakerPermit::Allowed { guard: Some(guard) } => {
                if self.rejects(route, target) {
                    // Dropping the unused permit leaves the probe free.
                    drop(guard);
                    ScopedPermit::Rejected
                } else {
                    ScopedPermit::Allowed {
                        guard: Some((BreakerScope::Target, guard)),
                    }
                }
            }
            BreakerPermit::Allowed { guard: None } => {
                match self.acquire(route, target, allow_probe) {
                    BreakerPermit::Rejected => ScopedPermit::Rejected,
                    BreakerPermit::ProbeDeferred => ScopedPermit::ProbeDeferred,
                    BreakerPermit::Allowed { guard } => ScopedPermit::Allowed {
                        guard: guard.map(|guard| (BreakerScope::Route, guard)),
                    },
                }
            }
        }
    }

    /// Remember a route's saved revision and targets, as read under the Store
    /// connection. An older revision never replaces a newer one.
    pub fn observe_route<'a>(
        &self,
        route: &str,
        user_id: &str,
        revision: u64,
        targets: impl IntoIterator<Item = &'a str>,
    ) {
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if inner
            .routes
            .get(route)
            .is_some_and(|current| current.revision > revision)
        {
            return;
        }
        inner.routes.insert(
            route.into(),
            RouteConfiguration {
                user_id: user_id.into(),
                revision,
                targets: targets.into_iter().map(str::to_string).collect(),
            },
        );
    }

    /// Whether a result for this route, revision and target still belongs to
    /// the saved configuration.
    pub fn route_is_current(
        &self,
        route: &str,
        user_id: &str,
        revision: u64,
        target: &str,
    ) -> bool {
        RecordFence::Route { user_id, revision }.holds(
            &self.inner.read().unwrap_or_else(|e| e.into_inner()),
            route,
            target,
        )
    }

    /// Avoid loading a user's saved routes on ordinary dashboard refreshes.
    /// The database remains authoritative for which rules still exist.
    pub(crate) fn has_cooldowns_for(&self, user: &str, target: Option<&str>) -> bool {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if inner.states.is_empty() {
            return false;
        }
        let prefix = target_scope(user, "");
        inner.states.iter().any(|(key, state)| {
            state.phase != BreakerPhase::Closed
                && target.is_none_or(|id| key.target_share_id == id)
                && (key.route_id.starts_with(&prefix)
                    || inner
                        .routes
                        .get(&key.route_id)
                        .is_some_and(|route| route.user_id == user))
        })
    }

    /// Read both scopes together without claiming the next half-open permit.
    /// A live rejection wins over a free probe, then the longest wait wins.
    pub(crate) fn scoped_cooldown(
        &self,
        route: &str,
        account: &str,
        target: &str,
    ) -> Option<Cooldown> {
        self.scoped_cooldowns(route, account, target).wait
    }

    pub(crate) fn scoped_cooldowns(
        &self,
        route: &str,
        account: &str,
        target: &str,
    ) -> ScopedCooldowns {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let read = |id: &str, scope, opening: &mut Option<u64>| {
            let state = inner.states.get(&BreakerKey::new(id, target))?;
            if state.phase == BreakerPhase::Closed {
                return None;
            }
            *opening = Some(state.opening);
            let remaining = state
                .open_until
                .map_or(Duration::ZERO, |until| until.saturating_duration_since(now));
            Some(Cooldown {
                scope,
                remaining_secs: remaining.as_secs_f64().ceil() as u64,
                reason: state.reason,
                opened_at_ms: state.opened_at_ms,
                resets_at_ms: state.resets_at_ms,
                window: state.shared_limit.map(|s| s.window),
                rejecting: !remaining.is_zero() || state.probe.is_some(),
            })
        };
        let mut seen = LastResort::default();
        let open = [
            read(route, "route", &mut seen.route),
            read(account, "account", &mut seen.account),
        ]
        .into_iter()
        .flatten();
        let wait = open.clone().max_by_key(|c| (c.rejecting, c.remaining_secs));
        // The rules page has only one row per target. Never hide a running
        // rate limit or offline wait behind a longer, retryable failure. Once
        // such a wait is over it no longer holds the Share back.
        let blocks = |c: &Cooldown| c.rejecting && !c.allows_last_resort();
        let rules_view = open.max_by_key(|c| (blocks(c), c.rejecting, c.remaining_secs));
        ScopedCooldowns {
            wait,
            rules_view,
            last_resort: rules_view.filter(|c| !blocks(c)).map(|_| seen),
        }
    }

    #[cfg(test)]
    /// Seconds left before this scope lets the target through again, or
    /// `None` when it is closed. Read-only.
    pub fn cooldown_remaining(&self, route: &str, target: &str) -> Option<Duration> {
        let now = Instant::now();
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let state = inner.states.get(&BreakerKey::new(route, target))?;
        match state.phase {
            BreakerPhase::Closed => None,
            _ => Some(
                state
                    .open_until
                    .map_or(Duration::ZERO, |until| until.saturating_duration_since(now)),
            ),
        }
    }

    pub fn sweep(&self) {
        Self::sweep_inner(
            &mut self.inner.write().unwrap_or_else(|e| e.into_inner()),
            Instant::now(),
        );
    }
    fn sweep_inner(inner: &mut RegistryInner, now: Instant) {
        inner.states.retain(|_, state| {
            state.probe.is_some()
                || now.saturating_duration_since(state.last_touched_at) < IDLE_TTL
                || (state.phase != BreakerPhase::Closed
                    && state
                        .open_until
                        .is_none_or(|until| now.saturating_duration_since(until) < IDLE_TTL))
        });
    }
    /// Called only after a successful commit while the Store connection is
    /// held: drop removed routes and targets, and record the new revision.
    pub fn publish_configuration(
        &self,
        user_id: &str,
        revision: u64,
        old_routes: &HashSet<String>,
        current: &HashSet<(String, String)>,
    ) {
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        Self::retain_locked(&mut inner, old_routes, current);
        inner.routes.retain(|route, _| !old_routes.contains(route));
        // The user's other layers are unchanged but now belong to this
        // revision; a result resolved before the save no longer matches.
        for configuration in inner.routes.values_mut() {
            if configuration.user_id == user_id {
                configuration.revision = configuration.revision.max(revision);
            }
        }
        for (route, target) in current {
            inner
                .routes
                .entry(route.clone())
                .or_insert_with(|| RouteConfiguration {
                    user_id: user_id.into(),
                    revision,
                    targets: HashSet::new(),
                })
                .targets
                .insert(target.clone());
        }
    }

    /// Called only after a successful commit while the Store connection is held.
    pub fn retain_configuration(
        &self,
        old_routes: &HashSet<String>,
        current: &HashSet<(String, String)>,
    ) {
        Self::retain_locked(
            &mut self.inner.write().unwrap_or_else(|e| e.into_inner()),
            old_routes,
            current,
        );
    }
    fn retain_locked(
        inner: &mut RegistryInner,
        old_routes: &HashSet<String>,
        current: &HashSet<(String, String)>,
    ) {
        inner.states.retain(|key, _| {
            !old_routes.contains(&key.route_id)
                || current.contains(&(key.route_id.clone(), key.target_share_id.clone()))
        });
    }
    #[cfg(test)]
    pub fn is_open(&self, route: &str, target: &str) -> bool {
        self.inner
            .read()
            .unwrap()
            .states
            .get(&BreakerKey::new(route, target))
            .is_some_and(|s| s.phase == BreakerPhase::Open)
    }
    /// Ends the cooldown now, as if it had run out.
    #[cfg(test)]
    pub fn end_cooldown(&self, route: &str, target: &str) {
        if let Some(state) = self
            .inner
            .write()
            .unwrap()
            .states
            .get_mut(&BreakerKey::new(route, target))
        {
            state.open_until = Some(Instant::now());
        }
    }
    #[cfg(test)]
    pub fn record_failure(&self, route: &str, target: &str, retry_after: Option<Duration>) {
        self.record(route, target, None, BreakerOutcome::Failure { retry_after });
    }
}

/// Ignore expired waits and implausible deltas (e.g. a Unix timestamp
/// mistakenly sent as seconds). This bound never affects probe pacing.
pub(crate) fn upstream_reset_ms(now: i64, wait: Duration) -> Option<i64> {
    if wait.is_zero() || wait > Duration::from_secs(365 * 86_400) {
        return None;
    }
    now.checked_add(i64::try_from(wait.as_millis()).ok()?)
}

/// The cooldown after opening: an upstream `Retry-After` (bounded) or the
/// default, doubled for each failed probe since the last success.
fn cooldown(retry_after: Option<Duration>, open_streak: u32) -> Duration {
    // A zero wait (`Retry-After: 0` or a past date) would never back off.
    let base = retry_after
        .filter(|wait| !wait.is_zero())
        .unwrap_or(COOLDOWN)
        .min(MAX_COOLDOWN);
    base.saturating_mul(1u32 << open_streak.min(10))
        .min(MAX_BACKOFF.max(base))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn failure(registry: &RouteBreakerRegistry, now: Instant) {
        registry.record_at(
            "r",
            "s",
            None,
            BreakerOutcome::Failure { retry_after: None },
            now,
        );
    }
    fn probe(registry: &RouteBreakerRegistry, now: Instant) -> ProbePermitGuard {
        match registry.acquire_at("r", "s", true, now) {
            BreakerPermit::Allowed { guard: Some(guard) } => guard,
            _ => panic!("expected probe"),
        }
    }

    fn limited(seconds: Option<u64>) -> BreakerOutcome {
        BreakerOutcome::RateLimited {
            retry_after: seconds.map(Duration::from_secs),
            shared: None,
        }
    }

    #[test]
    fn upstream_reset_survives_earlier_probes_without_changing_backoff() {
        let r = RouteBreakerRegistry::new();
        let wait = || r.scoped_cooldown("route", "r", "s").unwrap();
        let retry = |outcome| {
            r.end_cooldown("r", "s");
            r.record("r", "s", Some(probe(&r, Instant::now())), outcome);
        };
        r.record("r", "s", None, limited(Some(14_400)));
        let first = wait();
        assert_eq!(first.resets_at_ms, Some(first.opened_at_ms + 14_400_000));
        assert_eq!(first.remaining_secs, 1800);
        retry(limited(None));
        assert_eq!(wait().resets_at_ms, first.resets_at_ms);
        assert_eq!(wait().remaining_secs, 120);
        retry(limited(Some(90)));
        assert_eq!(wait().resets_at_ms, Some(wait().opened_at_ms + 90_000));
        assert_eq!(wait().remaining_secs, 360);
        // Expire just the wall clock hint, without sleeping.
        r.inner
            .write()
            .unwrap()
            .states
            .get_mut(&BreakerKey::new("r", "s"))
            .unwrap()
            .resets_at_ms = Some(1);
        retry(limited(None));
        assert_eq!(wait().resets_at_ms, None);
        retry(limited(Some(300)));
        retry(BreakerOutcome::Success);
        assert!(r.scoped_cooldown("route", "r", "s").is_none());
    }

    #[test]
    fn only_rate_limits_with_plausible_waits_have_an_upstream_reset() {
        for other in [
            BreakerOutcome::Offline,
            BreakerOutcome::Failure {
                retry_after: Some(COOLDOWN),
            },
            BreakerOutcome::DefinitiveFailure {
                retry_after: Some(COOLDOWN),
            },
        ] {
            let r = RouteBreakerRegistry::new();
            r.record("r", "s", None, limited(Some(7200)));
            r.end_cooldown("r", "s");
            r.record("r", "s", Some(probe(&r, Instant::now())), other);
            assert_eq!(
                r.scoped_cooldown("route", "r", "s").unwrap().resets_at_ms,
                None
            );
        }
        for seconds in [0, 1_800_000_000, u64::MAX] {
            let r = RouteBreakerRegistry::new();
            r.record("r", "s", None, limited(Some(seconds)));
            let wait = r.scoped_cooldown("route", "r", "s").unwrap();
            assert_eq!(wait.resets_at_ms, None);
            assert_eq!(wait.remaining_secs, if seconds == 0 { 60 } else { 1800 });
        }
        assert_eq!(upstream_reset_ms(i64::MAX, COOLDOWN), None);
    }

    #[test]
    fn route_breaker_success_only_leaves_no_state() {
        let r = RouteBreakerRegistry::new();
        assert!(matches!(
            r.acquire("r", "s", true),
            BreakerPermit::Allowed { guard: None }
        ));
        r.record("r", "s", None, BreakerOutcome::Success);
        assert!(r.inner.read().unwrap().states.is_empty());
        assert!(!r.needs_record("r", "s", BreakerOutcome::Success));
    }
    #[test]
    fn route_breaker_cancel_and_neutral_release_exact_probe() {
        let r = RouteBreakerRegistry::new();
        let now = Instant::now();
        for _ in 0..3 {
            failure(&r, now);
        }
        let guard = probe(&r, now + COOLDOWN);
        assert!(matches!(
            r.acquire_at("r", "s", true, now + COOLDOWN),
            BreakerPermit::Rejected
        ));
        drop(guard);
        let guard = probe(&r, now + COOLDOWN);
        r.record("r", "s", Some(guard), BreakerOutcome::Neutral);
        let guard = probe(&r, now + COOLDOWN);
        r.record("r", "s", Some(guard), BreakerOutcome::Success);
        assert!(r.inner.read().unwrap().states.is_empty());
    }
    #[test]
    fn route_breaker_declined_probe_changes_nothing() {
        let r = RouteBreakerRegistry::new();
        let now = Instant::now();
        assert!(matches!(
            r.acquire_at("r", "s", false, now),
            BreakerPermit::Allowed { guard: None }
        ));
        for _ in 0..3 {
            failure(&r, now);
        }
        assert!(matches!(
            r.acquire_at("r", "s", false, now),
            BreakerPermit::Rejected
        ));
        for _ in 0..2 {
            assert!(matches!(
                r.acquire_at("r", "s", false, now + COOLDOWN),
                BreakerPermit::ProbeDeferred
            ));
        }
        assert!(r.is_open("r", "s"));
        let guard = probe(&r, now + COOLDOWN);
        assert!(matches!(
            r.acquire_at("r", "s", false, now + COOLDOWN),
            BreakerPermit::Rejected
        ));
        drop(guard);
    }
    #[test]
    fn route_breaker_old_guard_and_ordinary_result_cannot_release_new_probe() {
        let r = RouteBreakerRegistry::new();
        let now = Instant::now();
        for _ in 0..3 {
            failure(&r, now);
        }
        let old = probe(&r, now + COOLDOWN);
        r.retain_configuration(&HashSet::from(["r".into()]), &HashSet::new());
        for _ in 0..3 {
            failure(&r, now);
        }
        let current = probe(&r, now + COOLDOWN);
        drop(old);
        r.record("r", "s", None, BreakerOutcome::Success);
        assert!(matches!(
            r.acquire_at("r", "s", true, now + COOLDOWN),
            BreakerPermit::Rejected
        ));
        drop(current);
        drop(probe(&r, now + COOLDOWN));
    }
    #[test]
    fn route_breaker_ttl_covers_partial_failures_and_protects_live_probes() {
        let r = RouteBreakerRegistry::new();
        let now = Instant::now();
        failure(&r, now);
        RouteBreakerRegistry::sweep_inner(&mut r.inner.write().unwrap(), now + IDLE_TTL);
        assert!(r.inner.read().unwrap().states.is_empty());
        for _ in 0..3 {
            failure(&r, now);
        }
        RouteBreakerRegistry::sweep_inner(&mut r.inner.write().unwrap(), now + IDLE_TTL);
        assert!(r.is_open("r", "s")); // cooldown ended less than an hour ago
        let guard = probe(&r, now + COOLDOWN);
        RouteBreakerRegistry::sweep_inner(&mut r.inner.write().unwrap(), now + IDLE_TTL * 3);
        assert_eq!(r.inner.read().unwrap().states.len(), 1);
        drop(guard);
        RouteBreakerRegistry::sweep_inner(&mut r.inner.write().unwrap(), now + IDLE_TTL * 3);
        assert!(r.inner.read().unwrap().states.is_empty());
    }
    #[test]
    fn route_breaker_capacity_does_not_evict_valid_state_and_reclaims_expiry() {
        let r = RouteBreakerRegistry {
            capacity: 1,
            ..Default::default()
        };
        let now = Instant::now();
        for _ in 0..3 {
            failure(&r, now);
        }
        r.record_at(
            "other",
            "target",
            None,
            BreakerOutcome::Failure { retry_after: None },
            now,
        );
        assert_eq!(r.inner.read().unwrap().states.len(), 1);
        assert_eq!(r.inner.read().unwrap().capacity_dropped, 1);
        assert!(r.is_open("r", "s"));
        r.record_at(
            "other",
            "target",
            None,
            BreakerOutcome::Failure { retry_after: None },
            now + IDLE_TTL * 2,
        );
        assert_eq!(r.inner.read().unwrap().states.len(), 1);
        assert!(!r.is_open("r", "s"));
    }
    #[test]
    fn route_breaker_retry_after_caps_and_targets_are_independent() {
        let r = RouteBreakerRegistry::new();
        let now = Instant::now();
        for _ in 0..3 {
            r.record_at(
                "r",
                "s",
                None,
                BreakerOutcome::Failure {
                    retry_after: Some(Duration::from_secs(3600)),
                },
                now,
            );
        }
        assert!(matches!(
            r.acquire_at("r", "s", true, now + MAX_COOLDOWN - Duration::from_secs(1)),
            BreakerPermit::Rejected
        ));
        assert!(matches!(
            r.acquire("other", "s", true),
            BreakerPermit::Allowed { guard: None }
        ));
        drop(probe(&r, now + MAX_COOLDOWN));
    }
    #[test]
    fn route_breaker_failed_probes_double_the_cooldown_until_success() {
        let r = RouteBreakerRegistry::new();
        let now = Instant::now();
        for _ in 0..3 {
            failure(&r, now);
        }
        let mut at = now + COOLDOWN;
        for streak in 1..=3u32 {
            let guard = probe(&r, at);
            r.record_at(
                "r",
                "s",
                Some(guard),
                BreakerOutcome::Failure { retry_after: None },
                at,
            );
            let wait = COOLDOWN * 2u32.pow(streak);
            assert!(matches!(
                r.acquire_at("r", "s", true, at + wait - Duration::from_secs(1)),
                BreakerPermit::Rejected
            ));
            at += wait;
        }
        let guard = probe(&r, at);
        r.record_at("r", "s", Some(guard), BreakerOutcome::Success, at);
        for _ in 0..3 {
            failure(&r, at);
        }
        // The streak reset with the success: back to one cooldown.
        drop(probe(&r, at + COOLDOWN));
        assert_eq!(cooldown(None, 20), MAX_BACKOFF);
        assert_eq!(
            cooldown(Some(Duration::from_secs(5)), 0),
            Duration::from_secs(5)
        );
    }
    #[test]
    fn route_breaker_definitive_failure_opens_at_once() {
        let r = RouteBreakerRegistry::new();
        let now = Instant::now();
        r.record_at(
            "r",
            "s",
            None,
            BreakerOutcome::DefinitiveFailure {
                retry_after: Some(Duration::from_secs(120)),
            },
            now,
        );
        assert!(matches!(
            r.acquire_at("r", "s", true, now + Duration::from_secs(119)),
            BreakerPermit::Rejected
        ));
        drop(probe(&r, now + Duration::from_secs(120)));
    }
    #[test]
    fn route_breaker_target_scope_is_shared_and_never_bypasses_the_route() {
        let r = RouteBreakerRegistry::new();
        let scope = target_scope("u", "codex");
        r.record(
            &scope,
            "s",
            None,
            BreakerOutcome::DefinitiveFailure { retry_after: None },
        );
        for route in ["r1", "r2"] {
            assert!(matches!(
                r.acquire_scoped(route, &scope, "s", true),
                ScopedPermit::Rejected
            ));
        }
        assert!(matches!(
            r.acquire_scoped("r1", &scope, "other", true),
            ScopedPermit::Allowed { guard: None }
        ));
        // A cooled target-scope probe is not spent while the route still cools.
        r.end_cooldown(&scope, "s");
        r.record_failure("r1", "s", None);
        r.record_failure("r1", "s", None);
        r.record_failure("r1", "s", None);
        assert!(matches!(
            r.acquire_scoped("r1", &scope, "s", true),
            ScopedPermit::Rejected
        ));
        match r.acquire_scoped("r2", &scope, "s", true) {
            ScopedPermit::Allowed {
                guard: Some((BreakerScope::Target, guard)),
            } => drop(guard),
            other => panic!("expected a target probe, got {other:?}"),
        }
        assert!(r.cooldown_remaining("r1", "s").is_some());
        assert!(r.cooldown_remaining("r2", "s").is_none());
    }
    #[test]
    fn route_breaker_tracks_the_current_revision_in_memory() {
        let r = RouteBreakerRegistry::new();
        r.observe_route("r", "u", 3, ["a", "b"]);
        assert!(r.route_is_current("r", "u", 3, "a"));
        assert!(!r.route_is_current("r", "u", 2, "a"));
        assert!(!r.route_is_current("r", "other", 3, "a"));
        r.observe_route("r", "u", 2, ["c"]);
        assert!(r.route_is_current("r", "u", 3, "b"));
        r.publish_configuration(
            "u",
            4,
            &HashSet::from(["r".to_string()]),
            &HashSet::from([("r".to_string(), "b".to_string())]),
        );
        assert!(!r.route_is_current("r", "u", 3, "b"));
        assert!(r.route_is_current("r", "u", 4, "b"));
        assert!(!r.route_is_current("r", "u", 4, "a"));
    }

    #[test]
    fn route_breaker_fenced_results_never_outlive_a_save() {
        let r = RouteBreakerRegistry::new();
        r.observe_route("route", "u", 1, ["a", "b"]);
        let route = RecordFence::Route {
            user_id: "u",
            revision: 1,
        };
        let failure = BreakerOutcome::DefinitiveFailure { retry_after: None };
        r.record_fenced("route", "a", None, failure, route);
        assert!(r.is_open("route", "a"));
        // The save drops target `a` and moves the route to revision 2.
        r.publish_configuration(
            "u",
            2,
            &HashSet::from(["route".to_string()]),
            &HashSet::from([("route".to_string(), "b".to_string())]),
        );
        assert!(!r.is_open("route", "a"));
        r.record_fenced("route", "a", None, failure, route);
        r.record_fenced("route", "b", None, failure, route);
        assert!(!r.is_open("route", "a"));
        assert!(!r.is_open("route", "b"));
        // Account scope: only targets some current rule of the user lists.
        let account = target_scope("u", "codex");
        let fence = RecordFence::Account { user_id: "u" };
        r.record_fenced(&account, "a", None, failure, fence);
        r.record_fenced(&account, "b", None, failure, fence);
        assert!(!r.is_open(&account, "a"));
        assert!(r.is_open(&account, "b"));
        r.record_fenced(
            &account,
            "b",
            None,
            failure,
            RecordFence::Account { user_id: "other" },
        );
    }

    #[test]
    fn route_breaker_zero_retry_after_uses_the_default_cooldown() {
        assert_eq!(cooldown(Some(Duration::ZERO), 0), COOLDOWN);
        assert_eq!(cooldown(Some(Duration::ZERO), 1), COOLDOWN * 2);
    }
}
