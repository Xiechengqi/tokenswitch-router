//! When a Share could not be used, for every provider alike.
//!
//! Two sources count, and either is enough: what the Client and the route
//! check report, and what the Router itself saw happen to the requests of
//! paying buyers. The second one needs no admission from the seller.
use super::*;
use crate::share_market::daily;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex, Once, RwLock},
};

/// The worker runs every 20 seconds. A longer silence means buyers could not
/// get through this Router either.
const GAP_MS: i64 = 2 * MINUTE_MS;
const REQUESTS: &str = "requests_failing";
pub(super) const OFFLINE: &str = "share_offline";
pub(crate) const ROUTER_GAP: &str = "router_gap";
pub(crate) const ROUTER_RESTART: &str = "router_restart";
pub(crate) const ROUTER_ENTRY: &str = "router_entry";
pub(crate) const PLATFORM_REASONS: [&str; 3] = [ROUTER_GAP, ROUTER_RESTART, ROUTER_ENTRY];

pub(crate) static PLATFORM_JSON: LazyLock<String> =
    LazyLock::new(|| json!(PLATFORM_REASONS).to_string());

pub(crate) fn is_platform(reason: &str) -> bool {
    PLATFORM_REASONS.contains(&reason)
}

#[derive(Default)]
struct Watched {
    buyers: HashSet<String>,
    /// Rented as a whole: the provider's limits belong to the renter.
    whole: bool,
}
/// Buyers whose requests count, by Share. Refreshed by the worker.
static WATCHED: LazyLock<RwLock<HashMap<String, Watched>>> = LazyLock::new(Default::default);
static SEEN: LazyLock<Mutex<HashMap<String, Evidence>>> = LazyLock::new(Default::default);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Evidence {
    /// Failures since the last success, oldest first. Once there are enough
    /// of them inside the window the list stays as it is until something works.
    failures: Vec<i64>,
    success: i64,
    /// The latest failure found no tunnel to the seller's device.
    offline: bool,
    /// Unlike the streak start, this must follow every subsequent failure.
    last_status: Option<u16>,
}
impl Evidence {
    fn failed(&mut self, at: i64, needed: usize, window: i64, offline: bool) {
        self.offline = offline;
        if self.failures.len() < needed {
            self.failures.retain(|earlier| at - earlier <= window);
            self.failures.push(at);
        }
    }
    fn worked(&mut self, at: i64) {
        self.failures.clear();
        self.last_status = None;
        self.success = self.success.max(at);
    }
    /// When the failing streak began, if there is one.
    fn since(&self, needed: usize) -> Option<i64> {
        (needed > 0 && self.failures.len() >= needed).then(|| self.failures[0])
    }
}

fn cancelled(terminal: Option<&str>) -> bool {
    matches!(
        terminal,
        Some("client_cancelled" | "client_error" | "interrupted")
    )
}

/// Some(true) served, Some(false) the seller's side failed, None says nothing
/// about the Share: the buyer's own limits, a bad request, a hang-up.
fn verdict(status: u16, terminal: Option<&str>, code: Option<&str>) -> Option<bool> {
    let code = code.unwrap_or_default().to_ascii_lowercase();
    let buyers = service_counts::buyer_limit(&code)
        || code.starts_with("tokenswitch_user_")
        || code.starts_with("capability")
        || code.starts_with("share_capability")
        || code.contains("content_policy")
        || code.ends_with("_rejected")
        || matches!(
            code.as_str(),
            "tokenswitch_share_concurrency_limit_exceeded"
                | "daily_model_not_priced"
                | "market_price_unavailable"
                | "price_unavailable"
                | "unsupported_feature"
                | "provider_requested_model_filtered"
                | "tokenswitch_invalid_request"
                | "tokenswitch_protocol_incompatible"
                | "tokenswitch_forbidden"
                | "tokenswitch_devin_model_access_denied"
        );
    if buyers || cancelled(terminal) {
        return None;
    }
    if matches!(
        terminal,
        Some("timeout" | "upstream_error" | "transport_error" | "protocol_error")
    ) {
        return Some(false);
    }
    match status {
        200..=299 => Some(true),
        401 | 402 | 429 | 500..=599 => Some(false),
        // Without a reason of its own this is the upstream refusing the account.
        403 if code.is_empty() || code.contains("upstream") => Some(false),
        _ => None,
    }
}

pub(crate) fn account_refusal(status: u16, code: Option<&str>) -> bool {
    matches!(status, 401 | 402 | 403 | 429)
        && verdict(status, None, code) == Some(false)
        && !code.is_some_and(|code| {
            let code = code.to_ascii_lowercase();
            code == "tokenswitch_share_client_abuse"
                || code.ends_with("concurrency_limit_exceeded")
                || code.ends_with("share_tokens_exhausted")
        })
}

pub(super) fn last_failure(share: &str) -> Option<u16> {
    SEEN.lock().ok()?.get(share)?.last_status
}

/// The account ran into one of its provider's limits, or the renter into the
/// Share's own ceiling on concurrent requests.
pub(super) fn limited(status: u16, code: Option<&str>) -> bool {
    let code = code.unwrap_or_default().to_ascii_lowercase();
    matches!(status, 402 | 429)
        || ["rate_limit", "usage_limit", "quota"]
            .iter()
            .any(|part| code.contains(part))
}

static RULE: RwLock<(usize, i64)> = RwLock::new((3, 5 * MINUTE_MS));

/// Count each Share's result before applying the paid-buyer outage rules.
pub(crate) fn observe(
    share: &str,
    email: Option<&str>,
    status: u16,
    terminal: Option<&str>,
    code: Option<&str>,
    count_service: bool,
) {
    let Some(email) = email else { return };
    let worked = verdict(status, terminal, code);
    if count_service && !cancelled(terminal) {
        service_counts::record(share, email, worked, status, code);
    }
    let whole = WATCHED.read().ok().and_then(|watched| {
        watched
            .get(share)
            .filter(|watched| watched.buyers.contains(email))
            .map(|watched| watched.whole)
    });
    let Some(whole) = whole else { return };
    if whole && limited(status, code) {
        return;
    }
    let Some(worked) = worked else {
        return;
    };
    let (needed, window) = RULE.read().map_or((3, 5 * MINUTE_MS), |rule| *rule);
    if let Ok(mut seen) = SEEN.lock() {
        let evidence = seen.entry(share.to_owned()).or_default();
        if worked {
            evidence.worked(now());
        } else {
            evidence.failed(now(), needed, window, code == Some(OFFLINE));
            evidence.last_status = Some(
                if matches!(
                    terminal,
                    Some("timeout" | "transport_error" | "protocol_error")
                ) || code == Some("tokenswitch_share_client_abuse")
                {
                    0
                } else {
                    status
                },
            );
        }
    }
}

/// Other tests refresh the process-wide list from their own databases.
#[cfg(test)]
static KEPT: LazyLock<Mutex<HashMap<String, HashSet<String>>>> = LazyLock::new(Default::default);

#[cfg(test)]
pub(crate) fn watch_test_buyer(share: &str, email: &str) {
    KEPT.lock()
        .unwrap()
        .entry(share.into())
        .or_default()
        .insert(email.into());
    WATCHED
        .write()
        .unwrap()
        .entry(share.into())
        .or_default()
        .buyers
        .insert(email.into());
}

#[cfg(test)]
pub(crate) fn failure_count(share: &str) -> usize {
    SEEN.lock()
        .unwrap()
        .get(share)
        .map_or(0, |e| e.failures.len())
}

pub(super) fn refresh(c: &Connection) -> Result<Vec<String>> {
    let policy = policy(c)?;
    if let Ok(mut rule) = RULE.write() {
        *rule = (
            usize::try_from(policy.outage_failures).unwrap_or(3),
            policy.outage_minutes * MINUTE_MS,
        );
    }
    let mut buyers: HashMap<String, Watched> = HashMap::new();
    for (share, email, whole) in rows(
        c,
        "SELECT share_id,buyer_email,whole FROM share_daily_subscriptions WHERE kind='paid' AND status='active'",
        [],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        },
    )? {
        let watched = buyers.entry(share).or_default();
        watched.buyers.insert(email);
        watched.whole |= whole;
    }
    #[cfg(test)]
    for (share, emails) in KEPT.lock().unwrap().iter() {
        let watched = buyers.entry(share.clone()).or_default();
        watched.buyers.extend(emails.iter().cloned());
    }
    if let Ok(mut seen) = SEEN.lock() {
        seen.retain(|share, _| buyers.contains_key(share));
    }
    if let Ok(mut watched) = WATCHED.write() {
        *watched = buyers;
    }
    // Sold days are judged to their end even after the last buyer has left.
    rows(
        c,
        "SELECT share_id FROM share_daily_offers WHERE status!='closed'
         UNION SELECT share_id FROM share_daily_subscriptions WHERE status!='ended'
         UNION SELECT s.share_id FROM share_daily_lots l JOIN share_daily_subscriptions s ON s.id=l.subscription_id
             WHERE l.status='active'",
        [],
        |r| r.get(0),
    )
}

pub(super) fn evaluated_ms(c: &Connection, share: &str) -> Result<i64> {
    Ok(c.query_row(
        "SELECT evaluated_ms FROM share_daily_watch WHERE share_id=?1",
        params![share],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or(0))
}

pub(crate) fn open(c: &Connection, share: &str) -> Result<bool> {
    Ok(current(c, share)?.is_some())
}

pub(super) fn current(c: &Connection, share: &str) -> Result<Option<(i64, String)>> {
    Ok(c.batch_row(crate::db::By::Share,
        "SELECT started_ms,reason,share_id FROM share_daily_outages WHERE share_id IN (SELECT value FROM json_each(?1)) AND ended_ms IS NULL",
        params![share],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?)
}

/// Keep provider and binding diagnostics on the seller's side.
pub(super) fn buyer_reason(reason: &str) -> &'static str {
    match reason {
        _ if is_platform(reason) => "platform",
        OFFLINE => "offline",
        "quota_blocked" | "share_tokens_exhausted" => "quota",
        _ => "account",
    }
}

pub(super) fn spans(c: &Connection, share: &str, since: i64) -> Result<Vec<Span>> {
    Ok(c.batch_rows(crate::db::By::Share,
        "SELECT started_ms,ended_ms,share_id FROM share_daily_outages WHERE share_id IN (SELECT value FROM json_each(?1))
         AND (ended_ms IS NULL OR ended_ms>?2) ORDER BY started_ms",
        params![share, since],
        |r| {
            Ok(Span {
                from: r.get(0)?,
                to: r.get(1)?,
            })
        },
    )?)
}

// The earlier of the last two confirmed public failures. No evidence remains
// once the last one is ten minutes old, even if runtime refresh is still late.
fn entry_since(c: &Connection, share: &str, ts: i64) -> Result<Option<i64>> {
    let failures = c.batch_rows(crate::db::By::Share,
        "SELECT checked_at,coalesce(reason,''),share_id FROM share_health_checks
         WHERE share_id IN (SELECT value FROM json_each(?1)) AND checked_at>?2 AND checked_at<=?3 AND status='unhealthy'
         ORDER BY checked_at DESC,id DESC",
        params![share, (ts - 10 * MINUTE_MS) / 1000, ts / 1000],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )?;
    Ok(failures
        .into_iter()
        .filter(|(_, reason)| crate::share_route_probe::public_path_failure(reason))
        .take(2)
        .last()
        .map(|(at, _)| at * 1000))
}

pub(crate) fn awaiting_refresh(c: &Connection, share: &str, ts: i64) -> Result<bool> {
    Ok(
        current(c, share)?.is_some_and(|(_, reason)| reason == ROUTER_ENTRY)
            && entry_since(c, share, ts)?.is_some(),
    )
}

pub(super) fn evaluate(c: &Connection, share: &str, ts: i64) -> Result<()> {
    let app: Option<String> = c
        .query_row(
            "SELECT app_type FROM share_daily_offers WHERE share_id=?1 ORDER BY created_ms DESC LIMIT 1",
            params![share],
            |r| r.get(0),
        )
        .optional()?;
    let Some(app) = app else { return Ok(()) };
    let at = DateTime::from_timestamp_millis(ts).unwrap_or_else(Utc::now);
    let mut reported = daily::blocking_reason_tx(c, share, &app, at)?;
    if let Some(reason) = &reported
        && whole::limit_reached(c, share, reason, ts)?
    {
        // A whole rental hitting its own limit does not restore the public URL.
        reported = (daily::route_tx(c, share, at.timestamp())? == daily::Route::Entry)
            .then(|| ROUTER_ENTRY.into());
    }
    let model_since = if reported.as_deref() == Some("model_unavailable") {
        daily::model_unavailable_since_tx(c, share, &app, at)?
    } else {
        None
    };
    let probe: Option<i64> = c.query_row(
        "SELECT MAX(last_success_at)*1000 FROM share_model_health_state WHERE share_id=?1",
        params![share],
        |r| r.get(0),
    )?;
    let served = daily::last_success_tx(c, share, &app)?;
    let probe = probe.max(served.map(|at| at * 1000));
    let needed = usize::try_from(policy(c)?.outage_failures).unwrap_or(3);
    let evidence = SEEN
        .lock()
        .ok()
        .and_then(|mut seen| {
            let evidence = seen.get_mut(share)?;
            if let (Some(last), Some(probe)) = (evidence.failures.last(), probe)
                && probe > *last
            {
                evidence.worked(probe);
            }
            Some(evidence.clone())
        })
        .unwrap_or_default();
    let failing_since = evidence.since(needed);
    judge(
        c,
        share,
        reported
            .as_deref()
            .or_else(|| (failing_since.is_some() && evidence.offline).then_some(OFFLINE)),
        failing_since,
        model_since,
        evidence.success.max(probe.unwrap_or(0)),
        ts,
    )
}

/// Moves the cursor to `ts` and opens or closes the one running outage.
/// `failing_since` is the start of a streak of failed requests, `worked` the
/// last time anything is known to have succeeded.
fn judge(
    c: &Connection,
    share: &str,
    reported: Option<&str>,
    failing_since: Option<i64>,
    probe_since: Option<i64>,
    worked: i64,
    ts: i64,
) -> Result<()> {
    let seen = evaluated_ms(c, share)?;
    if seen >= ts {
        return Ok(());
    }
    let running = current(c, share)?;
    let last_end: i64 = c.query_row(
        "SELECT COALESCE(MAX(ended_ms),0) FROM share_daily_outages WHERE share_id=?1",
        params![share],
        |r| r.get(0),
    )?;
    let mut free_from = last_end;
    if seen > 0 && ts - seen > GAP_MS && running.is_none() && last_end < ts {
        start(c, share, seen.max(last_end), Some(ts), ROUTER_GAP)?;
        free_from = ts;
    }
    // A restarted Router has forgotten the requests but not the outage they
    // proved. It lasts until something works again.
    let still_failing = running
        .as_ref()
        .is_some_and(|(from, reason)| reason == REQUESTS && worked <= *from);
    let reported = match reported {
        Some(ROUTER_ENTRY) if still_failing || failing_since.is_some() => None,
        Some(ROUTER_ENTRY)
            if running
                .as_ref()
                .is_some_and(|(_, was)| was == "runtime_stale") =>
        {
            Some("runtime_stale")
        }
        Some(ROUTER_ENTRY)
            if worked > 0 && entry_since(c, share, ts)?.is_some_and(|at| worked > at) =>
        {
            None
        }
        _ => reported,
    };
    let reported_since = reported.map(|reason| {
        if reason == "model_unavailable" {
            probe_since.unwrap_or(ts)
        } else {
            ts
        }
    });
    let since = match (reported_since, failing_since) {
        (Some(reported), Some(first)) => Some(reported.min(first)),
        (None, Some(first)) => Some(first),
        (Some(reported), None) => Some(reported),
        (None, None) => still_failing.then_some(ts),
    }
    .map(|since| since.max(worked));
    let reason = reported.unwrap_or(REQUESTS);
    match (since, &running) {
        (Some(from), None) => {
            start(c, share, from.max(free_from), None, reason)?;
        }
        (_, Some((from, was)))
            if *from < ts && (since.is_none() || is_platform(was) != is_platform(reason)) =>
        {
            c.execute(
                "UPDATE share_daily_outages SET ended_ms=?3 WHERE share_id=?1 AND started_ms=?2 AND ended_ms IS NULL",
                params![share, from, ts],
            )?;
            if since.is_some() {
                start(c, share, ts, None, reason)?;
            }
        }
        // Failing requests can open an outage before the seller's cause is known.
        (Some(_), Some((from, was))) if was == REQUESTS && reported.is_some() => {
            c.execute(
                "UPDATE share_daily_outages SET reason=?3 WHERE share_id=?1 AND started_ms=?2",
                params![share, from, reported],
            )?;
        }
        _ => {}
    }
    c.execute(
        "INSERT INTO share_daily_watch(share_id,evaluated_ms) VALUES(?1,?2)
         ON CONFLICT(share_id) DO UPDATE SET evaluated_ms=excluded.evaluated_ms",
        params![share, ts],
    )?;
    Ok(())
}

fn start(c: &Connection, share: &str, from: i64, to: Option<i64>, reason: &str) -> Result<()> {
    c.execute(
        "INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason) VALUES(?1,?2,?3,?4)
         ON CONFLICT(share_id,started_ms) DO UPDATE SET ended_ms=excluded.ended_ms,reason=excluded.reason",
        params![share, from, to, reason],
    )?;
    Ok(())
}

/// Seller quality and net income. Buyer refunds and exit use all spans.
pub(super) fn seller_spans(c: &Connection, share: &str, since: i64) -> Result<Vec<Span>> {
    Ok(c.batch_rows(crate::db::By::Share,
        "SELECT started_ms,ended_ms,share_id FROM share_daily_outages WHERE share_id IN (SELECT value FROM json_each(?1))
         AND (ended_ms IS NULL OR ended_ms>?2) AND reason NOT IN (SELECT value FROM json_each(?3))",
        params![share, since, PLATFORM_JSON.as_str()],
        |r| {
            Ok(Span {
                from: r.get(0)?,
                to: r.get(1)?,
            })
        },
    )?)
}

// Closing is terminal. Pausing still leaves the Share under observation.
pub(super) const WATCHED_OFFERS: &str =
    "SELECT share_id,created_ms,CASE WHEN status='closed' THEN updated_ms END,provider_user_id
     FROM share_daily_offers INDEXED BY idx_share_daily_offer_seller
     WHERE provider_user_id IN (SELECT value FROM json_each(?1))
       AND created_ms<?3 AND (status!='closed' OR updated_ms>?2)";
pub(super) const WATCHED_SUBS: &str = "SELECT provider_user_id,created_ms,ended_ms,share_id
     FROM share_daily_subscriptions INDEXED BY idx_share_daily_sub_share
     WHERE share_id IN (SELECT value FROM json_each(?1))
       AND created_ms<?3 AND (ended_ms IS NULL OR ended_ms>?2)";

/// Trials and paid subscriptions can outlive the listing. Count each instant
/// only once, including when a new listing overlaps the previous buyers.
fn watched(c: &Connection, o: &Offer, ts: i64) -> crate::db::Result<Vec<(i64, i64)>> {
    let since = ts - WEEK_MS;
    let mut periods = Vec::new();
    for (by, sql, key, other) in [
        (By::Seller, WATCHED_OFFERS, &o.seller, &o.share),
        (By::Share, WATCHED_SUBS, &o.share, &o.seller),
    ] {
        for (id, from, to) in c.batch_rows(by, sql, params![key, since, ts], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })? {
            let from = from.max(since);
            let to = to.unwrap_or(ts).min(ts);
            if id == *other && from < to {
                periods.push((from, to));
            }
        }
    }
    periods.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (from, to) in periods {
        if let Some((_, end)) = merged.last_mut()
            && from <= *end
        {
            *end = (*end).max(to);
        } else {
            merged.push((from, to));
        }
    }
    Ok(merged)
}

pub(super) struct Uptime {
    pub milli: Option<i64>,
    pub watched_ms: i64,
    pub days: [Option<i64>; 7],
}

pub(super) fn offer_uptime(c: &Connection, o: &Offer, ts: i64) -> Result<Uptime> {
    // batch_rows caches successful reads only. Don't retry or log a failed
    // batch for every listing on the same page.
    let failed = c.page_value("daily_uptime", || -> Result<_> {
        Ok(Arc::new(Once::new()))
    })?;
    if !failed.is_completed() {
        match watched(c, o, ts) {
            Ok(periods) => return measure(c, &o.share, &periods, ts),
            Err(error) => failed.call_once(|| {
                tracing::warn!(%error, "daily observation history unavailable, using this listing");
            }),
        }
    }
    measure(c, &o.share, &[(o.created, ts)], ts)
}

/// Sum unrounded milliseconds even for days too short to show on their own.
fn measure(c: &Connection, share: &str, periods: &[(i64, i64)], ts: i64) -> Result<Uptime> {
    let spans = seller_spans(c, share, ts - WEEK_MS)?;
    let rate = |all: i64, down: i64| (all >= HOUR_MS).then(|| 1000 - (down * 1000 + all / 2) / all);
    let mut watched_ms = 0;
    let mut down = 0;
    let days = std::array::from_fn(|day| {
        let start = ts - WEEK_MS + day as i64 * DAY_MS;
        let mut all = 0;
        let mut lost = 0;
        for &(from, to) in periods {
            let from = from.max(start);
            let to = to.min(start + DAY_MS);
            if from < to {
                all += to - from;
                lost += down_ms(&spans, from, to);
            }
        }
        watched_ms += all;
        down += lost;
        rate(all, lost)
    });
    Ok(Uptime {
        milli: rate(watched_ms, down),
        watched_ms,
        days,
    })
}

// Settlement and restart fixtures supply an explicit observation window.
#[cfg(test)]
pub(super) fn uptime(c: &Connection, share: &str, from: i64, ts: i64) -> Result<Option<i64>> {
    Ok(measure(c, share, &[(from, ts)], ts)?.milli)
}

#[cfg(test)]
pub(super) fn uptime_days(
    c: &Connection,
    share: &str,
    from: i64,
    ts: i64,
) -> Result<[Option<i64>; 7]> {
    Ok(measure(c, share, &[(from, ts)], ts)?.days)
}

/// Tells the buyer once that leaving is possible, and again after a recovery
/// if it happens another time.
pub(super) fn notice(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let s = sub(c, id)?;
    // Service changes have their own merged notice, including whole-plan downgrades.
    let Some(clock) = settle::exit_clock(c, &s, ts, &content::State::default())? else {
        return Ok(());
    };
    if clock.allowed() == s.exit_notice.is_some() {
        return Ok(());
    }
    c.execute(
        "UPDATE share_daily_subscriptions SET exit_notice_ms=?2 WHERE id=?1",
        params![s.id, clock.allowed().then_some(ts)],
    )?;
    if !clock.allowed() {
        return Ok(());
    }
    notify(
        c,
        "buyer",
        &s.buyer,
        "share_daily_exit_available",
        &s,
        &ts.to_string(),
        json!({"continuousMs": clock.continuous_ms, "weekMs": clock.week_ms, "reason": clock.breach.unwrap_or("outage")}),
        ts,
    )
}

#[cfg(test)]
pub(super) fn judge_for_test(
    c: &Connection,
    share: &str,
    reported: Option<&str>,
    failing_since: Option<i64>,
    worked: i64,
    ts: i64,
) {
    judge(c, share, reported, failing_since, None, worked, ts).unwrap()
}

#[cfg(test)]
pub(super) fn judge_with_probe_for_test(
    c: &Connection,
    share: &str,
    probe_since: Option<i64>,
    worked: i64,
    ts: i64,
) {
    judge(
        c,
        share,
        Some("model_unavailable"),
        None,
        probe_since,
        worked,
        ts,
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_streak_needs_enough_failures_inside_the_window_and_no_success() {
        let window = 5 * MINUTE_MS;
        let mut seen = Evidence::default();
        seen.failed(0, 3, window, false);
        seen.failed(window + 1, 3, window, false);
        seen.failed(window + 2, 3, window, false);
        assert_eq!(seen.since(3), None, "the first failure is too old");
        seen.failed(window + 3, 3, window, false);
        assert_eq!(seen.since(3), Some(window + 1));
        // Later failures do not move the start.
        seen.failed(window * 9, 3, window, true);
        assert_eq!(seen.since(3), Some(window + 1));
        assert!(seen.offline, "the latest failure names the cause");
        seen.worked(window * 10);
        assert_eq!(seen.since(3), None);
        assert_eq!(seen.success, window * 10);
    }

    #[test]
    fn the_providers_limits_are_no_outage_for_a_whole_share() {
        assert!(limited(429, None) && limited(402, None));
        assert!(limited(200, Some("upstream_usage_limit_reached")));
        assert!(!limited(502, None) && !limited(503, Some("upstream_overloaded")));
    }

    #[test]
    fn only_the_sellers_side_counts_as_a_failure() {
        for (status, terminal, code, wanted) in [
            (200, None, None, Some(true)),
            (200, Some("completed"), None, Some(true)),
            (200, Some("upstream_error"), None, Some(false)),
            (200, Some("client_cancelled"), None, None),
            (504, Some("timeout"), None, Some(false)),
            (503, None, Some("share_offline"), Some(false)),
            (429, None, None, Some(false)),
            (429, None, Some("value_quota_exhausted"), None),
            (429, None, Some("VALUE_QUOTA_BUSY"), None),
            (
                429,
                None,
                Some("tokenswitch_user_concurrency_limit_exceeded"),
                None,
            ),
            (
                429,
                None,
                Some("tokenswitch_share_concurrency_limit_exceeded"),
                None,
            ),
            (401, None, None, Some(false)),
            (402, None, None, Some(false)),
            (403, None, None, Some(false)),
            (403, None, Some("DAILY_MODEL_NOT_PRICED"), None),
            (
                403,
                None,
                Some("tokenswitch_devin_upstream_forbidden"),
                Some(false),
            ),
            (400, None, None, None),
            (400, None, Some("invalid_encrypted_content"), None),
            (413, None, None, None),
            (499, Some("client_cancelled"), None, None),
            (502, None, None, Some(false)),
        ] {
            assert_eq!(
                verdict(status, terminal, code),
                wanted,
                "{status} {terminal:?} {code:?}"
            );
        }
    }
}
