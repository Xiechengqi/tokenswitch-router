//! Decisions, tickets and leases share one lock. A wake only invites a fresh
//! decision: no slot is held while a task is asleep or after it disconnects.
use super::*;
use crate::share_daily::concurrency;
use tokio::time::Instant as Clock;

const RECENT: Duration = Duration::from_secs(600);
pub(super) const FULL: &str = "tokenswitch_share_concurrency_limit_exceeded";

#[derive(Debug, Default)]
pub(super) struct State {
    pub running: HashMap<String, ShareRequestEntry>,
    lines: HashMap<String, Line>,
}

#[derive(Debug)]
struct Active {
    seen: Clock,
    daily: i64,
    limit: usize,
    running: usize,
}

#[derive(Debug, Default)]
struct Line {
    active: HashMap<String, Active>,
    waiting: VecDeque<Waiting>,
    sequence: u64,
    changed: watch::Sender<()>,
}

#[derive(Debug)]
struct Waiting {
    number: u64,
    email: String,
    daily: bool,
}

struct Ticket {
    number: u64,
    changed: watch::Receiver<()>,
    reconsider: Option<Clock>,
    deadline: Clock,
}

pub(super) struct Attempt<'a> {
    registry: &'a Arc<ShareRequestRegistry>,
    share: &'a str,
    email: &'a str,
    grant: Option<&'a DailyGrant>,
    ticket: Option<Ticket>,
    personal: bool,
    missed: bool,
    started: Clock,
    request_id: &'a str,
    dispatch: Option<&'a ModelRouteDispatch>,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if let Some(ticket) = &self.ticket {
            if let Some(dispatch) = self.dispatch {
                let _ = dispatch.progress.wait.set(self.started.elapsed());
            }
            let mut state = self.registry.lock();
            let line = state.lines.get_mut(self.share).unwrap();
            line.waiting.retain(|w| w.number != ticket.number);
            if line.waiting.is_empty() && line.active.is_empty() {
                state.lines.remove(self.share);
            } else {
                line.wake();
            }
        }
        if let Some(grant) = self.grant
            && (self.ticket.is_some() || self.missed)
        {
            let waited = self.ticket.is_some();
            let ms = if waited {
                self.started.elapsed().as_millis() as u64
            } else {
                0
            };
            info!(
                request_id = self.request_id,
                share_id = self.share,
                queue_ms = ms,
                queued = waited,
                missed = self.missed,
                "daily Share admission"
            );
            concurrency::record(
                self.share,
                &grant.entitlement,
                waited,
                ms,
                self.missed,
                self.personal,
            );
        }
    }
}

impl Line {
    fn wake(&self) {
        if !self.waiting.is_empty() {
            self.changed.send_replace(());
        }
    }

    fn eligible(&self, email: &str, current: usize, total: usize) -> Option<&Active> {
        let a = self.active.get(email)?;
        if a.running >= a.limit
            || current >= total
            || (total >= 2 && current + 1 == total && self.active.len() > 1 && a.running > 0)
        {
            return None;
        }
        Some(a)
    }

    // Lower ranks go first, then the oldest ticket, including ties between buyers.
    fn rank(&self, email: &str, current: usize, total: usize, sum: i64) -> Option<u8> {
        let a = self.eligible(email, current, total)?;
        let portion = concurrency::portion(total as i64, a.daily, sum, a.limit as i64);
        Some(u8::from(a.running >= portion as usize))
    }

    fn enqueue(&mut self, a: &mut Attempt<'_>, deadline: Clock, reconsider: Option<Clock>) {
        if self.waiting.len() >= 64
            || self.waiting.iter().filter(|w| w.email == a.email).count() >= 8
        {
            return;
        }
        self.sequence += 1;
        self.waiting.push_back(Waiting {
            number: self.sequence,
            email: a.email.to_owned(),
            daily: a.grant.is_some(),
        });
        a.ticket = Some(Ticket {
            number: self.sequence,
            changed: self.changed.subscribe(),
            reconsider,
            deadline,
        });
    }

    fn admit_daily(
        &mut self,
        a: &mut Attempt<'_>,
        current: usize,
        total: usize,
    ) -> Result<(), ConcurrencyLimitExceeded> {
        let now = Clock::now();
        let mut reconsider = None;
        self.active.retain(|key, buyer| {
            if key == a.email || self.waiting.iter().any(|w| w.daily && &w.email == key) {
                return true;
            }
            let until = buyer.seen + RECENT;
            if until <= now {
                return false;
            }
            reconsider = Some(until.min(reconsider.unwrap_or(until)));
            true
        });
        let sum = self.active.values().map(|b| b.daily).sum();
        let rank = |email: &str| self.rank(email, current, total, sum);
        let number = a.ticket.as_ref().map_or(u64::MAX, |t| t.number);
        if let Some(own) = rank(a.email)
            && !self
                .waiting
                .iter()
                .any(|w| w.daily && rank(&w.email).is_some_and(|v| (v, w.number) < (own, number)))
        {
            self.active.get_mut(a.email).unwrap().seen = now;
            return Ok(());
        }
        if let Some(ticket) = &mut a.ticket {
            ticket.reconsider = reconsider;
        } else if let Some(deadline) = a.deadline(now) {
            self.enqueue(a, deadline, reconsider);
        }
        let own = &self.active[a.email];
        a.personal = own.running >= own.limit;
        Err(if a.personal {
            ConcurrencyLimitExceeded {
                current: own.running,
                limit: own.limit,
            }
        } else {
            ConcurrencyLimitExceeded {
                current,
                limit: total,
            }
        })
    }
}

impl State {
    #[cfg(test)]
    pub(super) fn waiting(&self, share: &str) -> usize {
        self.lines.get(share).map_or(0, |line| line.waiting.len())
    }

    pub(super) fn remove(&mut self, id: &str) -> Option<ShareRequestEntry> {
        let entry = self.running.remove(id)?;
        if let Some(line) = self.lines.get(&entry.share_id) {
            line.wake();
        }
        Some(entry)
    }

    pub(super) fn prune(&mut self) {
        let now = Clock::now();
        self.lines.retain(|_, l| {
            !l.waiting.is_empty() || l.active.values().any(|b| b.seen + RECENT > now)
        });
    }

    pub(super) fn admit(
        &mut self,
        share: &str,
        limit: i64,
        mut attempt: Option<&mut Attempt<'_>>,
    ) -> Result<(), ConcurrencyLimitExceeded> {
        if limit < 0 {
            return Ok(());
        }
        let total = limit as usize;
        let mut line = if let Some(a) = attempt.as_deref()
            && let Some(grant) = a.grant
        {
            let line = self.lines.entry(share.to_owned()).or_default();
            line.active.insert(
                a.email.to_owned(),
                Active {
                    seen: Clock::now(),
                    daily: grant.daily,
                    limit: grant.limit,
                    running: 0,
                },
            );
            Some(line)
        } else {
            self.lines.get_mut(share).filter(|l| !l.waiting.is_empty())
        };
        if let Some(line) = line.as_deref_mut() {
            for buyer in line.active.values_mut() {
                buyer.running = 0;
            }
        }
        let mut current = 0;
        for entry in self.running.values().filter(|e| e.share_id == share) {
            current += 1;
            if let Some(l) = line.as_deref_mut()
                && let Some(email) = &entry.user_email
                && let Some(b) = l.active.get_mut(email)
            {
                b.running += 1;
            }
        }
        if let Some(a) = attempt.as_deref_mut()
            && a.grant.is_some()
        {
            return line.unwrap().admit_daily(a, current, total);
        }
        // Even callers that cannot queue must yield to an eligible waiter.
        if current < total
            && !line.is_some_and(|l| {
                let number = attempt
                    .as_ref()
                    .and_then(|a| a.ticket.as_ref())
                    .map_or(u64::MAX, |t| t.number);
                l.waiting.iter().any(|w| {
                    if w.daily {
                        l.eligible(&w.email, current, total).is_some()
                    } else {
                        w.number < number
                    }
                })
            })
        {
            return Ok(());
        }
        if total > 0
            && let Some(a) = attempt
            && a.ticket.is_none()
            && let Some(deadline) = a.deadline(Clock::now())
        {
            self.lines
                .entry(share.to_owned())
                .or_default()
                .enqueue(a, deadline, None);
        }
        Err(ConcurrencyLimitExceeded {
            current,
            limit: total,
        })
    }
}

#[cfg(test)]
tokio::task_local! { pub(super) static QUEUE_MS: i64; }

fn budget(next: bool) -> Duration {
    let ms = std::env::var("TOKENSWITCH_SHARE_QUEUE_MS")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(30_000);
    #[cfg(test)]
    let ms = QUEUE_MS.try_with(|v| *v).unwrap_or(ms);
    Duration::from_millis(ms.clamp(0, if next { 2_000 } else { 120_000 }) as u64)
}

#[derive(Clone)]
pub(super) struct Busy;

async fn valid_until(state: &ServerState, grant: &DailyGrant) -> Result<Clock, Response> {
    let c = state.store.conn.lock().await;
    let ms = concurrency::remaining(&c, &grant.entitlement, Utc::now().timestamp_millis())
        .map_err(IntoResponse::into_response)?
        .ok_or_else(|| simple_response(StatusCode::FORBIDDEN, "share-not-authorized-for-user"))?;
    Ok(Clock::now() + Duration::from_millis(ms))
}

async fn route_changes(
    proxy: &ProxyRegistry,
    route: &RouteEntry,
) -> Result<watch::Receiver<u64>, Response> {
    let routes = proxy.routes.read().await;
    let slot = routes.get(route.subdomain()).filter(|s| {
        s.active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(&active.transport, &route.transport))
    });
    slot.map(|s| s.transition.revision.subscribe())
        .ok_or_else(|| reconnecting_response(None))
}

impl Attempt<'_> {
    fn deadline(&self, now: Clock) -> Option<Clock> {
        let next = self.dispatch.is_some_and(|d| d.has_next);
        if self.dispatch.is_some_and(|d| d.overload_deadline.is_some())
            || (next && self.grant.is_none())
        {
            return None;
        }
        let deadline = self.started + budget(next);
        (deadline > now).then_some(deadline)
    }

    fn take(
        &mut self,
        app: &str,
        limit: i64,
    ) -> Result<ShareConcurrencyPermit, ConcurrencyLimitExceeded> {
        self.registry.try_acquire(
            self.request_id,
            self.share,
            Some(app),
            limit,
            Some(self.email),
            Some(self),
        )
    }

    async fn wait(
        &mut self,
        state: &ServerState,
        route: &RouteEntry,
        app: &str,
        exceeded: &mut ConcurrencyLimitExceeded,
    ) -> Result<ShareConcurrencyPermit, Response> {
        let mut changes = route_changes(&state.proxy, route).await?;
        let mut subscription = if let Some(grant) = self.grant {
            Some((
                grant,
                concurrency::REVOKED.subscribe(),
                valid_until(state, grant).await?,
            ))
        } else {
            None
        };
        loop {
            let ticket = self.ticket.as_mut().unwrap();
            tokio::select! {
                biased;
                _ = changes.changed() => {
                    changes = route_changes(&state.proxy, route).await?;
                }
                _ = async {
                    let (_, revocations, end) = subscription.as_mut().unwrap();
                    tokio::select! {
                        _ = revocations.changed() => {},
                        _ = tokio::time::sleep_until(*end) => {},
                    }
                }, if subscription.is_some() => {
                    let (grant, _, end) = subscription.as_mut().unwrap();
                    *end = valid_until(state, grant).await?;
                }
                _ = tokio::time::sleep_until(ticket.reconsider.unwrap_or(ticket.deadline)), if ticket.reconsider.is_some() => {}
                _ = ticket.changed.changed() => {}
            }
            match self.take(app, route.parallel_limit) {
                Ok(permit) => return Ok(permit),
                Err(e) => *exceeded = e,
            }
        }
    }
}

// Only ordinary tickets create this guard. It also covers cancellation,
// failed rechecks and a disconnect during the Client retry delay.
pub(super) struct QueueLog {
    pub request_id: String,
    share: String,
    started: Clock,
    admitted: Option<Duration>,
    pub retries: u8,
}

impl Drop for QueueLog {
    fn drop(&mut self) {
        info!(
            request_id = self.request_id,
            share_id = self.share,
            queue_ms = self
                .admitted
                .unwrap_or_else(|| self.started.elapsed())
                .as_millis() as u64,
            admitted = self.admitted.is_some(),
            retries = self.retries,
            "Share admission"
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn acquire(
    state: &ServerState,
    route: &RouteEntry,
    request_id: &str,
    app: &str,
    buyer: &str,
    email: &str,
    grant: Option<&DailyGrant>,
    parts: &axum::http::request::Parts,
    capture: &StdMutex<ShareErrorCapture>,
    queued: &mut Option<QueueLog>,
) -> Result<(ShareConcurrencyPermit, bool), Response> {
    let registry = &state.proxy.share_requests;
    let share = route.share_id().unwrap();
    let mut a = Attempt {
        registry,
        share,
        email,
        grant,
        request_id,
        started: Clock::now(),
        dispatch: parts.extensions.get(),
        ticket: None,
        personal: false,
        missed: false,
    };
    let mut exceeded = match a.take(app, route.parallel_limit) {
        Ok(permit) => return Ok((permit, false)),
        Err(e) => e,
    };
    if let Some(deadline) = a.ticket.as_ref().map(|t| t.deadline) {
        let wait = long_answer::wait(parts);
        if grant.is_none() {
            *queued = Some(QueueLog {
                request_id: request_id.to_owned(),
                share: share.to_owned(),
                started: a.started,
                admitted: None,
                retries: 0,
            });
            if let Some(wait) = wait {
                wait.queueing(true);
            }
        }
        let result = tokio::select! {
            biased;
            _ = state.metrics.run_health.drain.stop.cancelled() => {
                if grant.is_none() && let Some(wait) = wait {
                    wait.queueing(false);
                }
                return Err(reconnecting_response(None));
            }
            result = tokio::time::timeout_at(deadline, a.wait(state, route, app, &mut exceeded)) => result,
        };
        if let Some(wait) = wait {
            wait.exclude(a.started.elapsed());
            if grant.is_none() {
                wait.queueing(false);
            }
        }
        if let Ok(result) = result {
            if result.is_ok()
                && let Some(log) = queued
            {
                log.admitted = Some(a.started.elapsed());
            }
            return result.map(|permit| (permit, true)).map_err(|r| {
                if r.headers()
                    .get("x-share-router-error-reason")
                    .is_some_and(|v| v == "share-not-authorized-for-user")
                {
                    refusals::tag(r, parts, (share, buyer, email), refusals::Cause::Access)
                } else {
                    r
                }
            });
        }
    }
    a.missed = true;
    let capture = capture.lock().unwrap_or_else(|e| e.into_inner()).clone();
    record_llm_admission_rejection(
        state,
        route,
        request_id,
        app,
        "direct",
        None,
        if grant.is_some() {
            StatusCode::TOO_MANY_REQUESTS
        } else {
            StatusCode::CONFLICT
        },
    );
    let zh = chinese(parts.headers.get(header::ACCEPT_LANGUAGE));
    if grant.is_none() {
        return Err(conflict_response(
            app,
            request_id,
            exceeded,
            a.ticket.as_ref().map(|t| t.deadline - a.started),
            zh,
            Some(&capture),
        ));
    }
    // The gateway tries the next Share instead of refusing the buyer.
    if a.personal && a.dispatch.is_none() {
        count_own_limit(parts, share, email);
    }
    Err(busy_response(
        app,
        request_id,
        exceeded,
        a.personal,
        zh,
        Some(&capture),
    ))
}

/// A refusal made here never reaches the metrics guard that counts the rest.
fn count_own_limit(parts: &axum::http::request::Parts, share: &str, email: &str) {
    crate::share_daily::outage::observe(
        share,
        Some(email),
        429,
        None,
        Some("tokenswitch_user_concurrency_limit_exceeded"),
        service_request(parts),
    );
}

fn conflict_response(
    app: &str,
    request_id: &str,
    exceeded: ConcurrencyLimitExceeded,
    waited: Option<Duration>,
    zh: bool,
    capture: Option<&ShareErrorCapture>,
) -> Response {
    let limit = exceeded.limit;
    let seconds = waited.map(|d| d.as_millis().div_ceil(1000).max(1));
    let message = match (zh, seconds) {
        (true, Some(n)) => format!(
            "这份 Share 最多同时处理 {limit} 个请求，等了 {n} 秒还没有空位。稍后再试。车主可以调高总并发"
        ),
        (false, Some(n)) => format!(
            "This Share handles {limit} requests at once. No slot opened within {n} seconds. Try again shortly. The owner can raise the limit."
        ),
        (true, None) => format!(
            "这份 Share 最多同时处理 {limit} 个请求，现在满了。稍后再试。车主可以调高总并发"
        ),
        (false, None) => format!(
            "This Share handles {limit} requests at once and is full. Try again shortly. The owner can raise the limit."
        ),
    };
    llm_concurrency_response(
        app, FULL, "share", exceeded, false, request_id, message, capture,
    )
}

fn busy_response(
    app: &str,
    request_id: &str,
    exceeded: ConcurrencyLimitExceeded,
    personal: bool,
    zh: bool,
    capture: Option<&ShareErrorCapture>,
) -> Response {
    let ConcurrencyLimitExceeded { current, limit } = exceeded;
    let (code, scope, message) = if personal {
        (
            "tokenswitch_user_concurrency_limit_exceeded",
            "user",
            if zh {
                format!("你的同时请求数已达上限（{current}/{limit}），请过几秒再试。")
            } else {
                format!(
                    "You’ve reached your concurrent request limit ({current}/{limit}). Please retry in a few seconds."
                )
            },
        )
    } else {
        (
            "tokenswitch_share_concurrency_limit_exceeded",
            "share",
            if zh {
                "这个 Share 现在很忙，大家在轮流用，请过几秒再试。".into()
            } else {
                "This Share is busy and its buyers are taking turns. Please retry in a few seconds."
                    .into()
            },
        )
    };
    let mut response = llm_concurrency_response(
        app, code, scope, exceeded, true, request_id, message, capture,
    );
    response.extensions_mut().insert(Busy);
    response
}

// Only a waited request takes this path. BodyContext still owns the original
// wire budget and decoded bytes. Re-use them and re-check the original key.
#[allow(clippy::too_many_arguments)]
pub(super) async fn recheck(
    state: &ServerState,
    route: &RouteEntry,
    parts: &axum::http::request::Parts,
    raw: &Bytes,
    user_ip: &str,
    capture: &StdMutex<ShareErrorCapture>,
    grant: Option<&DailyGrant>,
    buyer: &str,
    email: &str,
    eligible: bool,
    allow_overflow: &mut bool,
) -> Result<Option<crate::share_daily::usage::Overflow>, Response> {
    let share = route.share_id().unwrap();
    let mut body = Body::from(raw.clone());
    let (actor, _, _) = authenticate_share(
        state,
        parts,
        &mut body,
        user_ip,
        (share, route.installation_id(), route.subdomain()),
        capture,
        false,
    )
    .await?;
    if actor.user_id != buyer || actor.email != email {
        return Err(refusals::tag(
            simple_response(StatusCode::FORBIDDEN, "share-not-authorized-for-user"),
            parts,
            (share, &actor.user_id, &actor.email),
            refusals::Cause::Access,
        ));
    }
    check_share_policy(state, parts, share, user_ip, capture).await?;
    check_model_block(state, parts, share, &mut body).await?;
    let mut continuation = None;
    if let Some(grant) = grant {
        *allow_overflow &= !actor.has_daily_limit;
        if eligible {
            continuation =
                overflow::quota(state, parts, (share, buyer, email), *allow_overflow).await?;
        }
        valid_until(state, grant).await.map_err(|r| {
            if r.status() == StatusCode::FORBIDDEN {
                refusals::tag(r, parts, (share, buyer, email), refusals::Cause::Access)
            } else {
                r
            }
        })?;
    }
    if !state
        .proxy
        .current_transport(route.subdomain(), route)
        .await
    {
        return Err(reconnecting_response(None));
    }
    if let Some(g) = continuation.as_ref().filter(|g| g.exhausted) {
        return Err(overflow::defer(g.clone(), parts, raw.clone(), share));
    }
    Ok(continuation)
}

// Clone the unsigned headers only for a request that actually waited. The
// ingress still describes the original bytes, including negotiated zstd.
pub(super) struct Retry {
    pub template: reqwest::RequestBuilder,
    pub ingress: crate::ingress_context::IngressContext,
    pub secret: String,
}

impl Retry {
    pub(super) async fn next(
        &mut self,
        state: &ServerState,
        route: &RouteEntry,
        parts: &axum::http::request::Parts,
        key: Option<&str>,
    ) -> Option<(reqwest::RequestBuilder, String)> {
        let installation = route.installation_id()?;
        let id = Uuid::new_v4().to_string();
        let mut ingress = self.ingress.clone();
        ingress.request_id = id.clone();
        ingress.issued_at_ms = state.store.client_clock.issued_at_ms(installation);
        if let Some(turn) = parts.extensions.get::<responses_ws::Turn>() {
            turn.bind(route, &mut ingress);
        }
        let request = signed_request(self.template.try_clone()?, ingress, &self.secret)
            .ok()?
            .header("X-TokenSwitch-Request-Id", &id);
        if let Some(key) = key {
            state
                .store
                .bind_share_key(&id, key, route.share_id()?, installation)
                .await
                .ok()?;
        }
        if !state
            .proxy
            .current_transport(route.subdomain(), route)
            .await
            || state.metrics.run_health.drain.stop.is_cancelled()
        {
            return None;
        }
        Some((request, id))
    }
}

pub(super) fn client_full(status: StatusCode, headers: &HeaderMap) -> bool {
    let mut codes = headers.get_all("x-tokenswitch-error-code").iter();
    status == StatusCode::CONFLICT
        && codes.next().is_some_and(|c| c == FULL)
        && codes.next().is_none()
        && unsent(headers)
}

// A contradictory or duplicate header cannot authorize either a resend
// or a move to another Share.
pub(super) fn unsent(headers: &HeaderMap) -> bool {
    let mut sent = headers.get_all("x-tokenswitch-upstream-sent").iter();
    sent.next().is_none_or(|v| v == "0") && sent.next().is_none()
}

#[cfg(test)]
mod tests;
