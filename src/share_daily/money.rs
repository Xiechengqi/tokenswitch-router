//! Pure arithmetic. Every amount is an integer number of ledger units and
//! every comparison is exact, so nothing here can drift or round twice.

pub(super) const DAY_MS: i64 = 86_400_000;
/// Default purchase and the basis for monthly comparisons.
pub(super) const PERIOD_DAYS: i64 = 30;
pub(super) const WEEK_DAYS: i64 = 7;
/// The seller may fill the block in steps of this many dollars.
pub(super) const STEP_USD: i64 = 5;
/// $1 is 8,640,000 units; a rate is thousandths, so one dollar of daily quota
/// at a rate of 0.001 costs exactly this much a day.
const UNITS_PER_USD_MILLI: i64 = 8_640;
const PICOS_PER_USD: i128 = 1_000_000_000_000;
/// Being up this long ends one outage and starts the 48-hour clock again.
const RECOVERY_MS: i64 = 30 * 60_000;
pub(crate) const EXIT_MS: i64 = 48 * 3_600_000;
pub(crate) const WEEK_MS: i64 = 7 * DAY_MS;

pub(super) fn day_of(ms: i64) -> i64 {
    ms.div_euclid(DAY_MS)
}

pub(super) fn day_fee(daily_usd: i64, rate_milli: i64) -> i64 {
    daily_usd * rate_milli * UNITS_PER_USD_MILLI
}

/// Convert a quota total to whole cents for display, rounded to the nearest cent.
pub(crate) fn monthly_units_to_cents(units: i64) -> i64 {
    (units * 100 + 4_320_000) / 8_640_000
}

pub(super) fn quota_picos(daily_usd: i64) -> i128 {
    i128::from(daily_usd) * PICOS_PER_USD
}

pub(super) fn commission(net: i64, bps: i64) -> i64 {
    (i128::from(net) * i128::from(bps) / 10_000) as i64
}

/// `fee × min(down ÷ service, unused ÷ quota)`, rounded up to one unit.
/// `service = 0` means the buyer left at the very start of the day.
pub(super) fn refund(fee: i64, service: i64, down: i64, used: i128, quota: i128) -> i64 {
    if fee <= 0 || quota <= 0 {
        return 0;
    }
    if service <= 0 {
        return fee;
    }
    let down = i128::from(down.clamp(0, service));
    let service = i128::from(service);
    let unused = quota - used.clamp(0, quota);
    let (part, whole) = if down * quota <= unused * service {
        (down, service)
    } else {
        (unused, quota)
    };
    let units = (i128::from(fee) * part + whole - 1) / whole;
    (units as i64).min(fee)
}

pub(super) fn parallel(daily_usd: i64, max: i64, share_limit: Option<i64>) -> i64 {
    let wanted = (4 + (daily_usd - 15).max(0) / 15).min(max);
    share_limit
        .filter(|limit| *limit > 0)
        .map_or(wanted, |limit| wanted.min(limit))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Span {
    pub from: i64,
    /// `None` while the outage goes on.
    pub to: Option<i64>,
}

/// Downtime inside `[from, to)`. `spans` never overlap.
pub(super) fn down_ms(spans: &[Span], from: i64, to: i64) -> i64 {
    spans
        .iter()
        .map(|span| (span.to.unwrap_or(to).min(to) - span.from.max(from)).max(0))
        .sum()
}

/// When the current run of trouble began, if one is still running. Short
/// recoveries do not end it. `spans` is oldest first.
pub(super) fn down_since(spans: &[Span], now: i64) -> Option<i64> {
    let mut start = now;
    let mut found = None;
    for span in spans.iter().rev() {
        if start - span.to.unwrap_or(start).min(start) >= RECOVERY_MS {
            break;
        }
        start = span.from.min(start);
        found = Some(start);
    }
    found
}

/// Both ways out of a broken subscription: 48 hours in a row, or 48 hours in
/// total over the last seven days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Exit {
    pub continuous_ms: i64,
    pub week_ms: i64,
    /// Qualifying window, elapsed downtime and start for attribution.
    pub window: Option<(&'static str, i64, i64)>,
    /// A reason that does not depend on downtime.
    pub breach: Option<&'static str>,
}
impl Exit {
    pub fn new(spans: &[Span], since: i64, now: i64) -> Self {
        let week_from = since.max(now - WEEK_MS);
        let continuous_ms = down_since(spans, now).map_or(0, |start| now - start.max(since));
        let week_ms = down_ms(spans, week_from, now);
        let window = if continuous_ms >= EXIT_MS {
            Some(("continuous", continuous_ms, now - continuous_ms))
        } else if week_ms >= EXIT_MS {
            Some(("week", week_ms, week_from))
        } else {
            None
        };
        Self {
            continuous_ms,
            week_ms,
            window,
            breach: None,
        }
    }
    pub fn allowed(&self) -> bool {
        self.breach.is_some() || self.window.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_costs_a_whole_number_of_units() {
        assert_eq!(day_fee(30, 50), 12_960_000);
        // $30 a day at 0.05 is $45 for 30 days.
        assert_eq!(day_fee(30, 50) * PERIOD_DAYS, 45 * 8_640_000);
        assert_eq!(day_fee(15, 50) * 20, 15 * 8_640_000);
    }

    #[test]
    fn the_smaller_of_downtime_and_unused_quota_is_refunded() {
        let fee = day_fee(45, 50);
        let quota = quota_picos(45);
        let share = |percent: i128| quota * percent / 100;
        assert_eq!(refund(fee, 86_400, 0, 0, quota), 0);
        // Half a day down, 80% used: the unused 20% of $2.25.
        assert_eq!(
            refund(fee, 86_400, 43_200, share(80), quota),
            45 * 8_640_000 / 100
        );
        assert_eq!(refund(fee, 86_400, 43_200, share(10), quota), fee / 2);
        assert_eq!(refund(fee, 86_400, 86_400, 0, quota), fee);
        // The upstream ran dry only after this buyer had used everything.
        assert_eq!(refund(fee, 86_400, 21_600, quota, quota), 0);
        assert_eq!(refund(fee, 86_400, 21_600, quota * 2, quota), 0);
        // Rounds up to one unit and never past the fee.
        assert_eq!(refund(100, 3, 1, 0, quota), 34);
        assert_eq!(refund(fee, 0, 0, 0, quota), fee);
        // The largest legal quota and fee stay inside i128.
        let huge = day_fee(100_000, 1000);
        assert_eq!(
            refund(huge, 86_400, 86_399, 1, quota_picos(100_000)),
            huge - huge / 86_400
        );
    }

    #[test]
    fn refund_commission_and_income_always_add_up_to_the_fee() {
        for daily in (15..400).step_by(35) {
            for rate in [1, 7, 28, 50, 333, 1000] {
                let (fee, quota) = (day_fee(daily, rate), quota_picos(daily));
                for down in [0, 1, 299, 43_199, 86_400] {
                    for used in [0, 1, quota / 3, quota - 1, quota] {
                        let back = refund(fee, 86_400, down, used, quota);
                        let cut = commission(fee - back, 1000);
                        assert!((0..=fee).contains(&back));
                        assert!((0..=fee - back).contains(&cut));
                    }
                }
            }
        }
    }

    #[test]
    fn concurrency_grows_with_quota_up_to_the_cap() {
        for (daily, wanted) in [
            (5, 4),
            (15, 4),
            (25, 4),
            (30, 5),
            (60, 7),
            (90, 9),
            (105, 10),
            (900, 10),
        ] {
            assert_eq!(parallel(daily, 10, None), wanted, "{daily}");
        }
        assert_eq!(parallel(105, 10, Some(3)), 3);
        assert_eq!(parallel(105, 10, Some(-1)), 10);
        assert_eq!(parallel(105, 8, None), 8);
    }

    #[test]
    fn short_recoveries_do_not_restart_the_exit_clock() {
        const HOUR: i64 = 3_600_000;
        let span = |from: i64, to: Option<i64>| Span { from, to };
        let now = 200 * HOUR;
        let down = |hours: i64| [span(now - hours * HOUR, None)];
        assert!(!Exit::new(&down(47), 0, now).allowed());
        assert!(Exit::new(&down(48), 0, now).allowed());
        // Up for ten minutes in the middle, then down again.
        let blip = now - 20 * HOUR;
        let spans = [
            span(now - 48 * HOUR, Some(blip)),
            span(blip + 10 * 60_000, None),
        ];
        let exit = Exit::new(&spans, 0, now);
        assert_eq!(exit.continuous_ms, 48 * HOUR);
        assert_eq!(exit.week_ms, 48 * HOUR - 10 * 60_000);
        assert!(exit.allowed());
        // Up for thirty minutes: the run starts over.
        let spans = [
            span(now - 48 * HOUR, Some(blip)),
            span(blip + RECOVERY_MS, None),
        ];
        assert_eq!(
            Exit::new(&spans, 0, now).continuous_ms,
            20 * HOUR - RECOVERY_MS
        );
        // Three separate 16-hour outages in one week add up.
        let spans: Vec<_> = [150, 100, 50]
            .iter()
            .map(|ago| span(now - ago * HOUR, Some(now - (ago - 16) * HOUR)))
            .collect();
        assert!(Exit::new(&spans, 0, now).allowed());
        assert_eq!(Exit::new(&spans, 0, now).continuous_ms, 0);
        // Trouble from before the purchase is not this buyer's.
        assert!(!Exit::new(&down(100), now - 5 * HOUR, now).allowed());
        assert_eq!(down_ms(&down(100), now - 5 * HOUR, now), 5 * HOUR);
        // Nothing older than a week counts.
        let old = [span(0, Some(60 * HOUR))];
        assert_eq!(Exit::new(&old, 0, 300 * HOUR).week_ms, 0);
    }
}
