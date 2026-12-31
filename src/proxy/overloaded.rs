//! Only the first, already pinned Share can get another turn on a 529.
use super::*;
use axum::http::request::Parts;
use futures_util::future::BoxFuture;

#[derive(Clone, Copy)]
pub(super) struct Retry {
    pub index: usize,
    pub first_sent: Instant,
    pub retries: u8,
    pub retry_after: Option<Duration>,
}

pub(super) fn early(parts: &Parts, wait: Duration) -> bool {
    parts
        .extensions
        .get::<Arc<BodyContext>>()
        .is_some_and(|ctx| ctx.started.elapsed() + wait < Duration::from_secs(15))
        && !long_answer::committed(parts)
}

// retry_soon already checked x-should-retry, transport and upstream refusal.
pub(super) fn delay(
    parts: &Parts,
    response: &Response,
    retry_after: Option<Duration>,
    retries: u8,
    remaining: Duration,
    pinned_first: bool,
    ordinary: bool,
) -> Option<Duration> {
    if response.status().as_u16() != 529
        || !pinned_first
        || !ordinary
        || retries >= 2
        || (response.headers().contains_key(header::RETRY_AFTER)
            && !retry_after.is_some_and(|d| d <= Duration::from_secs(5)))
    {
        return None;
    }
    let base = if retries == 0 { 1.0 } else { 3.0 };
    let wait = if cfg!(test) {
        Duration::from_millis(1)
    } else {
        Duration::from_secs_f64(base * (1.0 + rand::random::<f64>() * 0.25))
            .max(retry_after.unwrap_or_default())
    };
    (early(parts, wait) && remaining >= wait + MODEL_ROUTE_MIN_FAILOVER_HEADER_WAIT).then_some(wait)
}

pub(super) fn maintained(route: &RouteEntry) -> bool {
    route.installation_id.as_deref().is_some_and(|id| {
        crate::share_daily::maintenance::snapshot().active(id, Utc::now().timestamp_millis())
    })
}

#[derive(Clone, Copy)]
pub(super) enum Capacity {
    MayQueue,
    RequireFreeSlot,
}

// A queue entry may only be there to report why it was skipped. Don't reserve
// a slot or a probe just to find out whether there is a fallback.
pub(super) fn has_backup<'a>(
    state: &'a ServerState,
    candidates: impl Iterator<Item = (&'a str, &'a str)> + Send + 'a,
    gemini: Option<&'a str>,
    capacity: Capacity,
) -> BoxFuture<'a, bool> {
    Box::pin(async move {
        for (id, subdomain) in candidates {
            let Some(route) = state.proxy.route_by_share_id(id).await else {
                continue;
            };
            if route.subdomain() != subdomain || maintained(&route) {
                continue;
            }
            if let Some(path) = gemini
                && !matches!(
                    state
                        .store
                        .gemini_share_allows(id, gemini_action(path))
                        .await,
                    Ok(true)
                )
            {
                continue;
            }
            if matches!(capacity, Capacity::MayQueue)
                || route.parallel_limit < 0
                || state
                    .proxy
                    .share_requests
                    .lock()
                    .running
                    .values()
                    .filter(|r| r.share_id == id)
                    .count()
                    < route.parallel_limit as usize
            {
                return true;
            }
        }
        false
    })
}

// The selected error may still win if all backups fail. Drain a small body
// inside the backoff so its connection and concurrency slot are free to reuse.
pub(super) fn wait(body: &mut Body, delay: Duration) -> BoxFuture<'_, ()> {
    Box::pin(async move {
        let until = tokio::time::Instant::now() + delay;
        if let Some(bytes) = refusals::peek_body(body, 64 * 1024, delay).await {
            *body = Body::from(bytes);
        }
        tokio::time::sleep_until(until).await;
    })
}
