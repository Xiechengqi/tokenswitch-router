//! Intersect wall-clock weeks with the constant-offset segments of the UTC
//! timeline. A spring gap contributes no minutes; both copies of a fold count.
use super::*;
use jiff::{
    Timestamp,
    tz::{TimeZone, TimeZoneDatabase},
};
use std::sync::LazyLock;

const MIN: i64 = 60_000;
const DAY: i64 = 1440 * MIN;
const WEEK: i64 = 7 * DAY;
const MONDAY: i64 = 4 * DAY; // 1970-01-05
pub(super) const FOREVER: i64 = i64::MAX;
static ZONES: LazyLock<TimeZoneDatabase> = LazyLock::new(TimeZoneDatabase::bundled);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum Plan {
    Always {},
    Once {
        time_zone: String,
        start_ms: i64,
        end_ms: i64,
    },
    Weekly {
        time_zone: String,
        rules: Vec<Rule>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Rule {
    days: Vec<u8>,
    start_minute: u16,
    end_minute: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Span {
    pub start_ms: i64,
    pub end_ms: i64,
    pub clipped: bool,
}

fn zone(name: &str) -> Result<TimeZone> {
    let bad = || invalid("schedule_invalid_timezone");
    if name.len() > 80 || name.is_empty() {
        return Err(bad());
    }
    let tz = ZONES.get(name).map_err(|_| bad())?;
    if tz.iana_name().is_none() {
        return Err(bad());
    }
    Ok(tz)
}

fn week(rules: &[Rule]) -> Result<Vec<(i64, i64)>> {
    if rules.is_empty() || rules.len() > 14 {
        return Err(invalid("schedule_rule_count"));
    }
    let mut ranges = Vec::new();
    for rule in rules {
        let start = i64::from(rule.start_minute) * MIN;
        let end = i64::from(rule.end_minute) * MIN;
        if rule.days.is_empty() || rule.days.len() > 7 || start >= DAY || end > DAY || start == end
        {
            return Err(invalid("schedule_invalid_interval"));
        }
        for &day in &rule.days {
            if !(1..=7).contains(&day) {
                return Err(invalid("schedule_invalid_day"));
            }
            let base = (day as i64 - 1) * DAY;
            let until = base + end + if end < start { DAY } else { 0 };
            ranges.push((base + start, until.min(WEEK)));
            if until > WEEK {
                ranges.push((0, until - WEEK))
            }
        }
    }
    ranges.sort_unstable();
    let mut result: Vec<(i64, i64)> = Vec::new();
    for (a, b) in ranges {
        if let Some((_, prev)) = result.last_mut() {
            if *prev > a {
                return Err(invalid("schedule_overlap"));
            }
            if *prev == a {
                *prev = b;
                continue;
            }
        }
        result.push((a, b))
    }
    Ok(result)
}

impl Plan {
    pub(super) fn spans(&self, ts: i64, expiry: i64) -> Result<Vec<Span>> {
        let mut spans: Vec<Span> = Vec::new();
        let mut add = |start: i64, end: i64| {
            if end <= start {
                return;
            }
            if let Some(last) = spans.last_mut()
                && last.end_ms == start
            {
                last.end_ms = end;
                return;
            }
            spans.push(Span {
                start_ms: start,
                end_ms: end,
                clipped: false,
            });
        };
        match self {
            Self::Always {} => add(0, FOREVER),
            Self::Once {
                time_zone,
                start_ms,
                end_ms,
            } => {
                zone(time_zone)?;
                if *start_ms < 0 || start_ms >= end_ms || *end_ms > 253402300799999 {
                    return Err(invalid("schedule_invalid_dates"));
                }
                add(*start_ms, *end_ms)
            }
            Self::Weekly { time_zone, rules } => {
                let tz = zone(time_zone)?;
                let ranges = week(rules)?;
                if ranges == [(0, WEEK)] {
                    add(0, FOREVER);
                } else {
                    // One missing occurrence at a transition can join two
                    // adjacent weeks. Leave margins on both sides of the preview.
                    let mut from = ts - 3 * WEEK;
                    let to = ts + 6 * WEEK;
                    let first = Timestamp::from_millisecond(from)
                        .map_err(|_| invalid("schedule_invalid_dates"))?;
                    for until in tz
                        .following(first)
                        .map(|t| t.timestamp().as_millisecond())
                        .take_while(|&t| t < to)
                        .chain([to])
                    {
                        let instant = Timestamp::from_millisecond(from)
                            .map_err(|_| invalid("schedule_invalid_dates"))?;
                        let offset = i64::from(tz.to_offset(instant).seconds()) * 1000;
                        let mut base = from - (from + offset - MONDAY).rem_euclid(WEEK);
                        while base < until {
                            for &(a, b) in &ranges {
                                add((base + a).max(from), (base + b).min(until))
                            }
                            base += WEEK;
                        }
                        from = until;
                    }
                }
            }
        }
        spans.retain(|w| w.end_ms > ts && expiry > ts && w.start_ms < expiry);
        spans.truncate(3);
        for w in &mut spans {
            if w.end_ms > expiry {
                w.end_ms = expiry;
                w.clipped = true
            }
        }
        Ok(spans)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(s: &str) -> i64 {
        DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis()
    }
    fn plan(tz: &str, days: &[u8], a: u16, b: u16) -> Plan {
        Plan::Weekly {
            time_zone: tz.into(),
            rules: vec![Rule {
                days: days.to_vec(),
                start_minute: a,
                end_minute: b,
            }],
        }
    }
    #[test]
    fn nights_are_half_open_even_across_the_week_boundary() {
        let p = plan("Asia/Shanghai", &[1, 2, 3, 4, 5, 6, 7], 1320, 480);
        let a = at("2026-12-27T14:00:00Z");
        let b = a + 10 * 60 * MIN;
        for t in [a - 1, a, b - 1, b] {
            let w = p.spans(t, FOREVER).unwrap();
            assert_eq!(w.len(), 3);
            assert_eq!(w[0].start_ms <= t, (a..b).contains(&t));
            assert_eq!(w[0].end_ms, if t < b { b } else { b + DAY });
        }
        assert!(p.spans(a - 1, a).unwrap().is_empty());
        assert_eq!(
            p.spans(a, a + 1).unwrap(),
            [Span {
                start_ms: a,
                end_ms: a + 1,
                clipped: true
            }]
        );
    }
    #[test]
    fn invalid_rules_and_adjacent_days() {
        let ts = at("2026-12-28T00:00:00Z");
        for p in [
            plan("Invalid/Zone", &[1], 0, 1),
            plan("UTC", &[], 0, 1),
            plan("UTC", &[0], 1, 2),
            plan("UTC", &[1], 5, 5),
            plan("UTC", &[1], 1440, 1),
            plan("UTC", &[1, 1], 1, 2),
        ] {
            assert!(p.spans(ts, FOREVER).is_err())
        }
        let mut p = plan("UTC", &[7], 1320, 120);
        if let Plan::Weekly { rules, .. } = &mut p {
            rules.push(Rule {
                days: vec![1],
                start_minute: 120,
                end_minute: 300,
            });
        }
        let w = p.spans(ts, FOREVER).unwrap()[0];
        assert_eq!((w.start_ms, w.end_ms), (ts - 120 * MIN, ts + 300 * MIN));
        if let Plan::Weekly { rules, .. } = &mut p {
            rules[1].start_minute = 119
        }
        assert!(p.spans(ts, FOREVER).is_err());
        assert_eq!(
            plan("UTC", &[1, 2, 3, 4, 5, 6, 7], 0, 1440)
                .spans(ts, FOREVER)
                .unwrap()[0]
                .end_ms,
            FOREVER
        );
    }
    #[test]
    fn dst_gap_fold_and_offset_change_inside_a_window() {
        let tz = "America/New_York";
        let ts = at("2026-11-01T05:00:00Z");
        let w = plan(tz, &[7], 90, 105).spans(ts, FOREVER).unwrap();
        assert_eq!((w[0].start_ms, w[0].end_ms), (ts + 30 * MIN, ts + 45 * MIN));
        assert_eq!(
            (w[1].start_ms, w[1].end_ms),
            (ts + 90 * MIN, ts + 105 * MIN)
        );
        let ts = at("2026-03-08T07:00:00Z");
        assert_eq!(
            plan(tz, &[7], 130, 185).spans(ts - 1, FOREVER).unwrap()[0].start_ms,
            ts
        );
        assert_eq!(
            plan(tz, &[7], 90, 210).spans(ts - 1, FOREVER).unwrap()[0].end_ms,
            ts + 30 * MIN
        );
        assert!(
            plan(tz, &[7], 130, 160)
                .spans(ts - 1, ts + DAY)
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn one_off_never_repeats() {
        let p = Plan::Once {
            time_zone: "UTC".into(),
            start_ms: 100,
            end_ms: 200,
        };
        assert_eq!(p.spans(199, FOREVER).unwrap().len(), 1);
        assert!(p.spans(200, FOREVER).unwrap().is_empty());
        assert!(serde_json::from_value::<Plan>(json!({"mode":"always","rules":[]})).is_err());
    }
}
