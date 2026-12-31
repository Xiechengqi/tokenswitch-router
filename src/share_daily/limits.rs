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
        if used < 100.0 && length > 0 {
            if used >= 90.0 {
                tightest = tightest.max(Some((milli, index)));
            }
            // Measure the pace at the observation, not when the buyer opens the shop.
            let start = reset - length;
            let elapsed = observed - start;
            if elapsed >= length / 10 && used >= 20.0 {
                let end = start + (elapsed as f64 * 100.0 / used) as i64;
                if end < reset && earliest.is_none_or(|(at, _)| end < at) {
                    earliest = Some((end, index));
                }
            }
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
