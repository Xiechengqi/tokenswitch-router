//! Account windows and the Client's explicit account-wide block.
use super::*;
use crate::{models::ShareUpstreamQuota, share_market::daily};

#[derive(Default)]
pub(super) struct Limits {
    pub official: Value,
    pub credits_used_up: bool,
    // A hard block can have an explicit end even without a usable percentage.
    pub reset: Option<i64>,
    // An elapsed reset must not turn into an unknown wait while the Client syncs.
    expired: bool,
    forecast: Option<Forecast>,
    most_used: Option<AccountWindow>,
    five_hour_full: bool,
}

/// The most used current long window, even when there is no forecast.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct AccountWindow {
    pub name: &'static str,
    pub used_percent: f64,
    pub observed_ms: i64,
    pub resets_at_ms: i64,
}

pub(crate) fn account_window(q: &ShareUpstreamQuota, ts: i64) -> Option<AccountWindow> {
    limits(q, false, ts).most_used
}

pub(crate) fn five_hour_full(q: &ShareUpstreamQuota, ts: i64) -> bool {
    limits(q, false, ts).five_hour_full
}

/// Owner display and notices only. A missing end means the window is already full.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Forecast {
    pub window: &'static str,
    pub observed_ms: i64,
    pub used_percent: f64,
    pub runs_out_ms: Option<i64>,
    pub resets_at_ms: i64,
}

pub(crate) fn forecast(q: &ShareUpstreamQuota, ts: i64) -> Option<Forecast> {
    if q.provider_usage.is_some()
        || q.blocked_reason.as_deref() == Some(crate::account_credits::REASON)
    {
        return None;
    }
    limits(q, false, ts).forecast
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AccountReason {
    Limit,
    Login,
}

#[derive(Clone, Copy)]
pub(crate) enum AccountCheck {
    Current,
    Refusal(u16),
    UnauthorizedCooldown,
}

#[derive(Clone, Copy)]
pub(crate) struct Account {
    pub reason: AccountReason,
    pub reset: Option<i64>,
    pub interrupted: bool,
    pub offer: bool,
}

pub(super) fn account_limit_tx(c: &Connection, share: &str, ts: i64) -> Result<Option<Account>> {
    account_tx(c, share, ts, AccountCheck::Current)
}

/// A fresh refusal can explain a block immediately. Without one, neither a
/// generic failing streak nor an old breaker can identify an account failure.
/// Paying also requires the worker's open interval, regardless of what first
/// opened it: a seller may come back online with a signed-out account.
pub(super) fn account_tx(
    c: &Connection,
    share: &str,
    ts: i64,
    check: AccountCheck,
) -> Result<Option<Account>> {
    use AccountCheck::*;
    let Some(s) = daily::share_tx(c, share)? else {
        return Ok(None);
    };
    let outage = outage::current(c, share)?;
    let cause = outage.as_ref().map(|(_, reason)| reason.as_str());
    let last = outage::last_failure(share);
    let login = match check {
        Refusal(401) => true,
        Refusal(403) if s.authentication_failed => true,
        Refusal(402 | 429) => false,
        Refusal(_) => return Ok(None),
        UnauthorizedCooldown => last == Some(401),
        Current => {
            !s.quota_blocked
                && (last == Some(401)
                    || cause == Some("authentication_failed")
                        && s.authentication_failed
                        && matches!(last, None | Some(403)))
        }
    };
    if login {
        return Ok(Some(Account {
            reason: AccountReason::Login,
            reset: None,
            interrupted: outage.is_some(),
            offer: false,
        }));
    }
    if !s.quota_blocked || s.tokens_exhausted {
        return Ok(None);
    }
    let limits = view(&s, ts);
    if limits.expired {
        return Ok(None);
    }
    Ok(Some(Account {
        reason: AccountReason::Limit,
        reset: limits.reset,
        interrupted: outage.is_some(),
        offer: false,
    }))
}

/// When the account's official limit ends, for people who use a Share without
/// buying it: the owner and callers the owner invited. The inner value is
/// `None` while the end is unknown. Only call this for an online Share that a
/// rate limit is holding back.
pub(crate) fn unbought_limit_tx(
    c: &Connection,
    share: &str,
    email: &str,
    app: &str,
    ts: i64,
) -> Result<Option<Option<i64>>> {
    use crate::{models::ShareGrantManager, share_account_identity as identity};
    let Some(s) = daily::share_tx(c, share)?.filter(|s| s.app == app) else {
        return Ok(None);
    };
    if !identity::is_share_owner(Some(&s.owner_email), Some(email))
        && identity::active_share_grant(&s.grants, email, ts)
            .is_none_or(|g| g.manager != ShareGrantManager::Manual)
    {
        return Ok(None);
    }
    Ok(account_tx(c, share, ts, AccountCheck::Refusal(429))?.map(|a| a.reset))
}

pub(super) fn view(share: &daily::DailyShare, ts: i64) -> Limits {
    share
        .quota
        .as_ref()
        .map_or_else(Limits::default, |q| limits(q, share.quota_blocked, ts))
}

pub(super) fn quota_reset_tx(c: &Connection, share: &str, ts: i64) -> Result<Option<i64>> {
    Ok(daily::share_tx(c, share)?.and_then(|s| view(&s, ts).reset))
}

fn limits(q: &ShareUpstreamQuota, blocked: bool, ts: i64) -> Limits {
    let timestamp = |raw: Option<&str>| {
        DateTime::parse_from_rfc3339(raw?)
            .ok()
            .map(|t| t.timestamp_millis())
    };
    let until = timestamp(q.blocked_until.as_deref());
    let mut result = Limits {
        reset: until.filter(|&at| at > ts),
        expired: until.is_some_and(|at| at <= ts),
        ..Default::default()
    };
    // A credit pack's resets_at can be an expiry or an estimate.
    if blocked && q.blocked_reason.as_deref() == Some(crate::account_credits::REASON) {
        result.credits_used_up = true;
        return result;
    }
    let observed = q
        .queried_at
        .filter(|at| q.status == "ok" && (ts - 2 * HOUR_MS..=ts).contains(at));
    let mut windows = Vec::new();
    let mut full_reset = None;
    let mut tightest = None;
    let mut earliest = None;
    for tier in &q.tiers {
        if !tier.model_family.as_deref().unwrap_or_default().is_empty()
            || !matches!(tier.scope.as_deref(), None | Some("" | "account"))
            || tier.utilization <= 0.0
        {
            continue;
        }
        let (name, length) = match tier.label.as_str() {
            "5h" => ("five_hour", 0),
            "1w" | "weekly" => ("seven_day", WEEK_MS),
            "30d" => ("30_day", 30 * DAY_MS),
            _ => continue,
        };
        let Some(reset) = timestamp(tier.resets_at.as_deref()) else {
            continue;
        };
        let used = tier.utilization;
        if used >= 100.0 {
            full_reset = full_reset.max(Some(reset));
            result.five_hour_full |= length == 0 && reset > ts;
        }
        let Some(observed) = observed.filter(|_| reset > ts) else {
            continue;
        };
        let milli = (used * 10.0).round().clamp(1.0, 1000.0) as i64;
        let index = windows.len();
        windows.push(whole::Window {
            name: name.into(),
            used_milli: milli,
            resets_at_ms: Some(reset),
        });
        if length == 0 {
            continue;
        }
        if result.most_used.is_none_or(|w| used > w.used_percent) {
            result.most_used = Some(AccountWindow {
                name,
                used_percent: used,
                observed_ms: observed,
                resets_at_ms: reset,
            });
        }
        let elapsed = observed - (reset - length);
        let mut runs_out_ms = None;
        if used < 100.0 {
            if used >= 90.0 {
                tightest = tightest.max(Some((milli, index)));
            }
            // Measure the pace at the observation, not when the buyer opens the shop.
            let start = reset - length;
            if elapsed >= length / 10 && used >= 20.0 {
                let end = start + (elapsed as f64 * 100.0 / used) as i64;
                if end < reset {
                    runs_out_ms = Some(end);
                    if earliest.is_none_or(|(at, _)| end < at) {
                        earliest = Some((end, index));
                    }
                }
            }
        }
        // A full long window takes priority over a projection. The shop's
        // choice above still includes observations from the first day.
        if elapsed >= DAY_MS
            && (used >= 100.0 || runs_out_ms.is_some())
            && result.forecast.is_none_or(|f| runs_out_ms < f.runs_out_ms)
        {
            result.forecast = Some(Forecast {
                window: name,
                observed_ms: observed,
                used_percent: used.min(100.0),
                runs_out_ms,
                resets_at_ms: reset,
            });
        }
    }
    if until.is_none() {
        result.expired = full_reset.is_some_and(|at| at <= ts);
    }
    if windows.is_empty() {
        return result;
    }
    let full_reset = full_reset.filter(|&at| at > ts);
    result.reset = result.reset.or(full_reset);
    // Put the window the warning describes first so clients need no second forecast.
    let (state, runs_out) = if blocked || full_reset.is_some() {
        ("full", None)
    } else if let Some((at, index)) = earliest {
        windows.swap(0, index);
        ("tight", Some(at))
    } else if let Some((_, index)) = tightest {
        windows.swap(0, index);
        ("tight", None)
    } else {
        ("ok", None)
    };
    result.official =
        json!({"windows": windows, "state": state, "runsOutMs": runs_out, "observedMs": observed});
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    fn quota(label: &str, used: i64, reset: i64) -> ShareUpstreamQuota {
        serde_json::from_value(json!({"status":"ok", "queriedAt":NOW, "tiers":[{
            "label":label, "scope":"account", "unit":"requests", "utilization":used,
            "resetsAt":time(reset).unwrap()
        }]}))
        .unwrap()
    }

    #[test]
    fn owner_projection_uses_the_shop_pace_at_the_time_of_the_reading() {
        let ms = |s| DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis();
        let reset = ms("2027-01-06T01:39:00Z");
        let observed = ms("2026-12-31T19:53:00Z");
        let mut q = quota("1w", 65, reset);
        q.queried_at = Some(observed);
        let at = forecast(&q, observed + HOUR_MS)
            .unwrap()
            .runs_out_ms
            .unwrap();
        assert_eq!(limits(&q, false, observed).official["runsOutMs"], at);
        assert!(at.abs_diff(ms("2027-01-01T18:40:00Z")) < 5 * 60_000);
        assert!(reset - at > 4 * DAY_MS);
    }

    #[test]
    fn only_the_owner_view_waits_a_full_day_and_ignores_short_or_model_windows() {
        let young = quota("weekly", 65, NOW + 6 * DAY_MS + MINUTE_MS);
        assert!(limits(&young, false, NOW).official["runsOutMs"].is_number());
        assert!(forecast(&young, NOW + HOUR_MS).is_none());
        let mut q = quota("weekly", 65, NOW + 6 * DAY_MS);
        assert!(forecast(&q, NOW + 2 * HOUR_MS).is_some());
        assert!(forecast(&q, NOW + 2 * HOUR_MS + 1).is_none());
        q.tiers[0].resets_at = None;
        assert!(forecast(&q, NOW).is_none());
        for (label, reset) in [
            ("1w", NOW - 1),
            ("1w", NOW + 6 * DAY_MS + 1),
            ("5h", NOW + HOUR_MS),
        ] {
            assert!(forecast(&quota(label, 100, reset), NOW).is_none());
        }
        let mut q = quota("30d", 100, NOW + 27 * DAY_MS);
        let full = forecast(&q, NOW).unwrap();
        assert_eq!((full.window, full.runs_out_ms), ("30_day", None));
        q.tiers[0].model_family = Some("test".into());
        assert!(forecast(&q, NOW).is_none());
        q.tiers[0].model_family = None;
        q.tiers[0].scope = Some("model_family".into());
        assert!(forecast(&q, NOW).is_none());
        q.tiers.extend(quota("1w", 65, NOW + 5 * DAY_MS).tiers);
        q.tiers.extend(quota("5h", 100, NOW + HOUR_MS).tiers);
        assert_eq!(forecast(&q, NOW).unwrap().window, "seven_day");
        assert_eq!(limits(&q, false, NOW).official["state"], "full");
        q.status = "error".into();
        assert!(forecast(&q, NOW).is_none());
    }

    #[test]
    fn only_recent_successful_account_observations_with_known_windows() {
        let mut q = quota("weekly", 42, NOW + DAY_MS);
        let read = |q: &ShareUpstreamQuota| limits(q, false, NOW).official;
        for at in [None, Some(NOW + 1), Some(NOW - 2 * HOUR_MS - 1)] {
            q.queried_at = at;
            assert!(read(&q).is_null());
        }
        q.queried_at = Some(NOW - 2 * HOUR_MS);
        assert_eq!(read(&q)["observedMs"], NOW - 2 * HOUR_MS);
        q.status = "error".into();
        assert!(read(&q).is_null());
        q.status = "ok".into();
        let mut family = q.tiers[0].clone();
        family.model_family = Some("opus".into());
        let mut scoped = q.tiers[0].clone();
        scoped.scope = Some("model_family".into());
        q.tiers = vec![family, scoped];
        for (name, used, reset) in [
            ("5h", 0, NOW + 1),
            ("1w", 100, NOW),
            ("daily", 99, NOW + DAY_MS),
            ("unknown", 100, NOW + 1),
        ] {
            q.tiers.extend(quota(name, used, reset).tiers);
        }
        assert!(read(&q).is_null());
        assert!(limits(&q, true, NOW).official.is_null());
    }

    #[test]
    fn project_only_long_windows_with_enough_elapsed_time_and_usage() {
        let weekly = |used, elapsed| {
            limits(&quota("1w", used, NOW + WEEK_MS - elapsed), false, NOW).official
        };
        for (used, elapsed) in [
            (50, WEEK_MS / 10 - 1),
            (19, WEEK_MS / 10),
            (50, WEEK_MS / 2),
        ] {
            let v = weekly(used, elapsed);
            assert_eq!(v["state"], "ok");
            assert!(v["runsOutMs"].is_null());
        }
        let v = weekly(50, WEEK_MS / 4);
        assert_eq!(v["state"], "tight");
        assert_eq!(v["runsOutMs"], NOW + WEEK_MS / 4);
        let v = weekly(90, WEEK_MS * 9 / 10);
        assert_eq!(v["state"], "tight");
        assert!(v["runsOutMs"].is_null());
        let mut q = quota("5h", 99, NOW + 2 * HOUR_MS);
        assert_eq!(limits(&q, false, NOW).official["state"], "ok");
        q.tiers.extend(quota("30d", 50, NOW + 27 * DAY_MS).tiers);
        let v = limits(&q, false, NOW + HOUR_MS).official;
        assert_eq!(v["runsOutMs"], NOW + 3 * DAY_MS);
        assert_eq!(v["windows"][0]["name"], "30_day");
        assert_eq!(v["windows"][1]["name"], "five_hour");
        assert_eq!(limits(&q, true, NOW).official["state"], "full");
        q.tiers.extend(quota("weekly", 100, NOW + DAY_MS).tiers);
        let full = limits(&q, false, NOW);
        assert_eq!(full.official["state"], "full");
        assert!(full.official["runsOutMs"].is_null());
        assert_eq!(full.reset, Some(NOW + DAY_MS));
    }
}
