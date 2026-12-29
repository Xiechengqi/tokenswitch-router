//! The account's own limits are information, never an admission or billing rule.
use super::*;
use crate::{models::ShareUpstreamQuota, share_market::daily};

#[derive(Default)]
pub(super) struct Limits {
    pub official: Value,
    // A hard block can have an explicit end even without a usable percentage.
    pub reset: Option<i64>,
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
    let future = |raw: Option<&str>| {
        DateTime::parse_from_rfc3339(raw?)
            .ok()
            .map(|t| t.timestamp_millis())
            .filter(|&at| at > ts)
    };
    let mut result = Limits {
        reset: future(q.blocked_until.as_deref()),
        ..Default::default()
    };
    let Some(observed) = q
        .queried_at
        .filter(|at| q.status == "ok" && (ts - 2 * HOUR_MS..=ts).contains(at))
    else {
        return result;
    };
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
        let Some(reset) = future(tier.resets_at.as_deref()) else {
            continue;
        };
        let used = tier.utilization;
        let milli = (used * 10.0).round().clamp(1.0, 1000.0) as i64;
        let index = windows.len();
        windows.push(whole::Window {
            name: name.into(),
            used_milli: milli,
            resets_at_ms: Some(reset),
        });
        if used >= 100.0 {
            full_reset = full_reset.max(Some(reset));
        } else if length > 0 {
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
    if windows.is_empty() {
        return result;
    }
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
