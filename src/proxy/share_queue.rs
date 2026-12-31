//! Decisions, tickets and leases share one lock. A wake only invites a fresh
//! decision: no slot is held while a task is asleep or after it disconnects.
use super::*;
use crate::share_daily::concurrency;
use tokio::time::Instant as Clock;

const RECENT: Duration = Duration::from_secs(600);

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
    waiting: VecDeque<(u64, String)>,
    sequence: u64,
    changed: watch::Sender<()>,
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
    grant: &'a DailyGrant,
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
            line.waiting.retain(|(id, _)| *id != ticket.number);
            line.wake();
        }
        if self.ticket.is_some() || self.missed {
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
                &self.grant.entitlement,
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

    // None means this buyer cannot take this slot. Lower ranks go first,
    // then the oldest ticket, including ties between different buyers.
    fn rank(&self, email: &str, current: usize, total: usize, sum: i64) -> Option<u8> {
        let a = self.active.get(email)?;
        if a.running >= a.limit
            || current >= total
            || (total >= 2 && current + 1 == total && self.active.len() > 1 && a.running > 0)
        {
            return None;
        }
        let portion = concurrency::portion(total as i64, a.daily, sum, a.limit as i64);
        Some(u8::from(a.running >= portion as usize))
    }

    fn admit(
        &mut self,
        a: &mut Attempt<'_>,
        current: usize,
        total: usize,
    ) -> Result<(), ConcurrencyLimitExceeded> {
        let now = Clock::now();
        let mut reconsider = None;
        self.active.retain(|key, buyer| {
            if key == a.email || self.waiting.iter().any(|(_, e)| e == key) {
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
                .any(|(id, e)| rank(e).is_some_and(|v| (v, *id) < (own, number)))
        {
            self.active.get_mut(a.email).unwrap().seen = now;
            return Ok(());
        }
        if let Some(ticket) = &mut a.ticket {
            ticket.reconsider = reconsider;
        } else if !a.dispatch.is_some_and(|d| d.overload_deadline.is_some())
            && self.waiting.len() < 64
            && self.waiting.iter().filter(|(_, e)| e == a.email).count() < 8
            && let deadline = a.started + budget(a.dispatch.is_some_and(|d| d.has_next))
            && deadline > now
        {
            self.sequence += 1;
            self.waiting.push_back((self.sequence, a.email.to_owned()));
            a.ticket = Some(Ticket {
                number: self.sequence,
                changed: self.changed.subscribe(),
                reconsider,
                deadline,
            });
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
        daily: Option<&mut Attempt<'_>>,
    ) -> Result<(), ConcurrencyLimitExceeded> {
        if limit < 0 {
            return Ok(());
        }
        let total = limit as usize;
        let mut line = if let Some(a) = daily.as_deref() {
            let line = self.lines.entry(share.to_owned()).or_default();
            line.active.insert(
                a.email.to_owned(),
                Active {
                    seen: Clock::now(),
                    daily: a.grant.daily,
                    limit: a.grant.limit,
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
        if let Some(line) = line.as_deref_mut()
            && let Some(a) = daily
        {
            return line.admit(a, current, total);
        }
        // A waiter already at its own cap cannot use a free Share slot.
        // Other callers may still use spare capacity in that case.
        if current >= total
            || line.is_some_and(|l| {
                l.waiting.iter().any(|(_, email)| {
                    let buyer = &l.active[email];
                    buyer.running < buyer.limit
                })
            })
        {
            return Err(ConcurrencyLimitExceeded {
                current,
                limit: total,
            });
        }
        Ok(())
    }
}

fn budget(next: bool) -> Duration {
    let ms = std::env::var("TOKENSWITCH_SHARE_QUEUE_MS")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(30_000);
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
        let mut revocations = concurrency::REVOKED.subscribe();
        let mut end = valid_until(state, self.grant).await?;
        loop {
            let ticket = self.ticket.as_mut().unwrap();
            tokio::select! {
                biased;
                _ = changes.changed() => {
                    changes = route_changes(&state.proxy, route).await?;
                }
                _ = revocations.changed() => end = valid_until(state, self.grant).await?,
                _ = tokio::time::sleep_until(end) => end = valid_until(state, self.grant).await?,
                _ = tokio::time::sleep_until(ticket.reconsider.unwrap_or(end)), if ticket.reconsider.is_some() => {}
                _ = ticket.changed.changed() => {}
            }
            match self.take(app, route.parallel_limit) {
                Ok(permit) => return Ok(permit),
                Err(e) => *exceeded = e,
            }
        }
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
    grant: &DailyGrant,
    parts: &axum::http::request::Parts,
    capture: &StdMutex<ShareErrorCapture>,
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
        let result = tokio::select! {
            biased;
            _ = state.metrics.run_health.drain.stop.cancelled() => return Err(reconnecting_response(None)),
            result = tokio::time::timeout_at(deadline, a.wait(state, route, app, &mut exceeded)) => result,
        };
        if let Some(stream) = long_answer::stream(parts) {
            stream.exclude(a.started.elapsed());
        }
        if let Ok(result) = result {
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
        StatusCode::TOO_MANY_REQUESTS,
    );
    // The gateway tries the next Share instead of refusing the buyer.
    if a.personal && a.dispatch.is_none() {
        count_own_limit(parts, share, email);
    }
    Err(busy_response(
        app,
        request_id,
        exceeded,
        a.personal,
        chinese(parts.headers.get(header::ACCEPT_LANGUAGE)),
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
    grant: &DailyGrant,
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
    *allow_overflow &= !actor.has_daily_limit;
    let continuation = if eligible {
        overflow::quota(state, parts, (share, buyer, email), *allow_overflow).await?
    } else {
        None
    };
    valid_until(state, grant).await.map_err(|r| {
        if r.status() == StatusCode::FORBIDDEN {
            refusals::tag(r, parts, (share, buyer, email), refusals::Cause::Access)
        } else {
            r
        }
    })?;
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

#[cfg(test)]
mod tests;
