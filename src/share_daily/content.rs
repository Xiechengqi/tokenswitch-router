//! Compare the public service bought for this period, independently of its price.
use super::*;
use serde::Deserialize;
use std::collections::BTreeMap;

const GRACE: i64 = 30 * MINUTE_MS;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Sold {
    pub category: Option<String>,
    pub relay: Option<bool>,
    pub plan: Option<String>,
    pub level: Option<String>,
    /// Empty means the buyer chooses. None means the Client did not say.
    pub model: Option<String>,
    /// Whether calls run on an address the seller typed in. None when the
    /// Client did not say, or for a period sold before this was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<bool>,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Provider,
    Plan,
    Model,
    Removed,
    Answered,
}

impl Kind {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Plan => "plan",
            Self::Model => "model",
            Self::Removed => "removed",
            Self::Answered => "answered",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Change {
    pub kind: Kind,
    pub before: String,
    pub after: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
}

impl Change {
    // A rolling count is display information. A new model pair, unlike
    // another request for the same pair, changes the terms being confirmed.
    fn same_terms(&self, other: &Self) -> bool {
        self.kind == other.kind && self.before == other.before && self.after == other.after
    }

    pub fn merge(&self, changes: &mut Vec<Self>) {
        if let Some(old) = changes.iter_mut().find(|d| d.same_terms(self)) {
            if let (Some(n), Some(add)) = (&mut old.count, self.count) {
                *n += add;
            }
        } else {
            changes.push(self.clone());
        }
    }
}

pub(super) fn same_terms(a: &[Change], b: &[Change]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same_terms(b))
}

enum Evidence {
    Unknown,
    Restored,
    Changed(String, String),
}

fn compare(kind: Kind, sold: &Sold, live: &Sold, removed: &[String]) -> Evidence {
    use Evidence::*;
    match kind {
        Kind::Provider => {
            if let (Some(a), Some(b)) = (&sold.category, &live.category)
                && a != b
            {
                Changed(a.clone(), b.clone())
            } else if (sold.relay == Some(false) && live.relay == Some(true))
                || (sold.custom == Some(false) && live.custom == Some(true))
            {
                Changed("official".into(), "relay".into())
            } else if live.category.is_none()
                || (sold.relay == Some(false) && live.relay.is_none())
                || (sold.custom == Some(false) && live.custom.is_none())
            {
                Unknown
            } else {
                Restored
            }
        }
        Kind::Plan => match (&sold.plan, &live.plan) {
            (Some(a), Some(b)) if pools::smaller(b, a) => {
                let name = |id: &str| {
                    pools::PLANS
                        .iter()
                        .find(|p| p.id == id)
                        .unwrap()
                        .name
                        .to_owned()
                };
                Changed(name(a), name(b))
            }
            (_, None) => Unknown,
            _ => Restored,
        },
        Kind::Model => match (&sold.model, &live.model) {
            (Some(a), Some(b)) if !b.is_empty() && a != b => Changed(a.clone(), b.clone()),
            (_, None) => Unknown,
            _ => Restored,
        },
        Kind::Removed if live.model.is_none() => Unknown,
        Kind::Removed if !removed.is_empty() => Changed(removed.join(", "), String::new()),
        Kind::Removed => Restored,
        Kind::Answered => Unknown, // Observed independently from paid receipts.
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Clock {
    spans: Vec<Span>,
    change: Option<Change>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    more: Vec<Change>,
    eligible: Option<i64>,
    started: i64,
    checked: i64,
}

impl Clock {
    fn running(&self) -> bool {
        self.spans.last().is_some_and(|s| s.to.is_none())
    }

    // As the window slides, an old minute may drop out before the deadline.
    fn deadline(&self, ts: i64) -> i64 {
        if let Some(at) = self.eligible {
            return at;
        }
        let mut left = GRACE - down_ms(&self.spans, ts - WEEK_MS, ts);
        let mut at = ts;
        for span in &self.spans {
            let gap = (span.from + WEEK_MS - at).max(0);
            if left <= gap {
                break;
            }
            left -= gap;
            at = span.to.unwrap_or(ts) + WEEK_MS;
        }
        at + left.max(0)
    }

    fn observe(&mut self, kind: Kind, evidence: Evidence, whole: bool, ts: i64) {
        self.spans
            .retain(|s| s.to.is_none_or(|end| end > ts - WEEK_MS));
        if let Evidence::Changed(before, after) = evidence {
            if self.change.is_none() {
                self.started = ts;
            }
            if self.eligible.is_none() {
                self.checked = ts;
            }
            self.change = Some(Change {
                kind,
                before,
                after,
                count: None,
            });
            if !self.running() {
                self.spans.push(Span { from: ts, to: None });
            }
            if self.eligible.is_none()
                && ((whole && kind == Kind::Plan)
                    || down_ms(&self.spans, ts - WEEK_MS, ts) >= GRACE)
            {
                self.eligible = Some(ts);
            }
        } else {
            // Missing evidence pauses the clock without revoking an earned exit.
            if let Some(last) = self.spans.last_mut()
                && last.to.is_none()
            {
                let end = if matches!(evidence, Evidence::Unknown) && self.eligible.is_none() {
                    self.checked
                } else {
                    ts
                };
                last.to = Some(end.max(last.from));
            }
            if matches!(evidence, Evidence::Restored) {
                self.change = None;
                self.eligible = None;
            }
        }
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct State {
    clocks: BTreeMap<Kind, Clock>,
    /// A legacy period starts collecting evidence only after its first observation.
    pub since: i64,
    pub used: std::collections::BTreeSet<String>,
}

impl State {
    pub fn legacy(ts: i64) -> Self {
        Self {
            since: ts,
            ..Self::default()
        }
    }

    pub fn observe(
        &mut self,
        sold: &Sold,
        live: Option<&Sold>,
        removed: &[String],
        whole: bool,
        ts: i64,
    ) {
        for kind in [Kind::Provider, Kind::Plan, Kind::Model, Kind::Removed] {
            let evidence = live.map_or(Evidence::Unknown, |current| {
                compare(kind, sold, current, removed)
            });
            if !self.clocks.contains_key(&kind) && !matches!(evidence, Evidence::Changed(..)) {
                continue;
            }
            self.clocks
                .entry(kind)
                .or_default()
                .observe(kind, evidence, whole, ts);
        }
        self.clocks
            .retain(|_, clock| clock.change.is_some() || !clock.spans.is_empty());
    }

    // All pairs share one threshold and one grace period, even for whole rentals.
    pub fn observe_answers(&mut self, answers: &[Change], ts: i64) {
        let kind = Kind::Answered;
        if answers.is_empty() && !self.clocks.contains_key(&kind) {
            return;
        }
        let clock = self.clocks.entry(kind).or_default();
        if let Some((first, more)) = answers.split_first() {
            clock.observe(
                kind,
                Evidence::Changed(first.before.clone(), first.after.clone()),
                false,
                ts,
            );
            clock.change = Some(first.clone());
            clock.more = more.to_owned();
        } else {
            clock.observe(kind, Evidence::Restored, false, ts);
            clock.more.clear();
            if clock.spans.is_empty() {
                self.clocks.remove(&kind);
            }
        }
    }

    pub fn changes(&self, eligible: bool) -> Vec<Change> {
        self.clocks
            .values()
            .filter(|clock| !eligible || clock.eligible.is_some())
            .flat_map(|clock| clock.change.iter().chain(&clock.more).cloned())
            .collect()
    }

    /// Only what the buyer has been told about. A change still in the seller's
    /// grace period follows the subscription into its next period instead.
    pub fn needs_consent(&self, s: &Sub) -> bool {
        let changes = self.changes(true);
        !changes.is_empty()
            && !(s.confirmed
                && s.confirmed_changes
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Vec<Change>>(raw).ok())
                    .is_some_and(|confirmed| same_terms(&changes, &confirmed)))
    }

    pub fn pending(&self) -> bool {
        self.clocks
            .values()
            .any(|clock| clock.change.is_some() && clock.eligible.is_none())
    }

    pub fn eligible(&self, kind: Kind) -> bool {
        self.clocks
            .get(&kind)
            .is_some_and(|clock| clock.eligible.is_some())
    }

    pub fn visible(&self, change: &Change, at: i64) -> bool {
        self.clocks.get(&change.kind).is_some_and(|clock| {
            clock.started <= at
                && clock.running()
                && clock
                    .change
                    .iter()
                    .chain(&clock.more)
                    .any(|d| d.same_terms(change))
        })
    }

    pub fn deadline(&self, ts: i64) -> Option<i64> {
        self.clocks
            .values()
            .filter(|clock| clock.change.is_some())
            .filter(|clock| clock.eligible.is_some() || clock.running())
            .map(|clock| clock.deadline(ts))
            .min()
    }

    pub fn breach(&self, whole: bool) -> Option<&'static str> {
        let kind = *self
            .clocks
            .iter()
            .find(|(_, clock)| clock.eligible.is_some())?
            .0;
        Some(if whole && kind == Kind::Plan {
            "downgraded"
        } else {
            kind.reason()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn original() -> Sold {
        Sold {
            category: Some("anthropic".into()),
            relay: Some(false),
            plan: Some("claude_max_5x".into()),
            model: Some(String::new()),
            ..Sold::default()
        }
    }

    #[test]
    fn compare_only_what_both_sides_identify() {
        let sold = original();
        let check = |live: Sold, removed: &[String]| {
            let mut state = State::default();
            state.observe(&sold, Some(&live), removed, false, 0);
            state
                .changes(false)
                .into_iter()
                .map(|d| d.kind)
                .collect::<Vec<_>>()
        };
        assert!(check(sold.clone(), &[]).is_empty());
        assert!(check(Sold::default(), &[]).is_empty());
        assert_eq!(
            check(
                Sold {
                    category: Some("openai".into()),
                    ..sold.clone()
                },
                &[]
            ),
            [Kind::Provider]
        );
        assert_eq!(
            check(
                Sold {
                    relay: Some(true),
                    ..sold.clone()
                },
                &[]
            ),
            [Kind::Provider]
        );
        assert!(
            check(
                Sold {
                    relay: None,
                    ..sold.clone()
                },
                &[]
            )
            .is_empty()
        );
        assert!(
            check(
                Sold {
                    plan: Some("claude_max_20x".into()),
                    ..sold.clone()
                },
                &[]
            )
            .is_empty()
        );
        let lower = Sold {
            plan: Some("claude_pro".into()),
            model: Some("haiku".into()),
            ..sold.clone()
        };
        assert_eq!(
            check(lower.clone(), &["opus".into()]),
            [Kind::Plan, Kind::Model, Kind::Removed]
        );
        assert!(matches!(
            compare(Kind::Model, &lower, &sold, &[]),
            Evidence::Restored
        ));
        assert!(matches!(
            compare(Kind::Model, &Sold::default(), &lower, &[]),
            Evidence::Restored
        ));
        let mut state = State::default();
        state.observe(&sold, Some(&lower), &[], true, 0);
        assert_eq!(state.breach(true), Some("downgraded"));
        assert_eq!(state.changes(true).len(), 1);
    }

    #[test]
    fn rolling_week_counts_only_this_kind_and_only_while_observable() {
        let sold = original();
        let fixed = Sold {
            model: Some("opus".into()),
            ..sold.clone()
        };
        let mut state = State::default();
        let observe =
            |s: &mut State, live: Option<&Sold>, at| s.observe(&sold, live, &[], false, at);
        observe(&mut state, Some(&fixed), 0);
        observe(&mut state, Some(&sold), 10 * MINUTE_MS);
        observe(&mut state, Some(&fixed), 20 * MINUTE_MS);
        let due = 40 * MINUTE_MS;
        assert_eq!(state.deadline(20 * MINUTE_MS), Some(due));
        observe(&mut state, Some(&fixed), due - 1);
        assert_eq!(state.breach(false), None);
        observe(&mut state, Some(&fixed), due);
        assert_eq!(state.breach(false), Some("model"));
        observe(&mut state, None, due + 1);
        observe(&mut state, Some(&Sold::default()), due + 2);
        assert_eq!(state.breach(false), Some("model"));
        observe(&mut state, Some(&sold), due + 3);
        assert_eq!(state.breach(false), None);
        observe(&mut state, Some(&fixed), due + WEEK_MS + 4);
        assert_eq!(state.breach(false), None);
        assert_eq!(
            state.deadline(due + WEEK_MS + 4),
            Some(due + WEEK_MS + 4 + GRACE)
        );
    }

    #[test]
    fn missing_reports_neither_complete_nor_restart_the_clock() {
        let sold = original();
        let fixed = Sold {
            model: Some("opus".into()),
            ..sold.clone()
        };
        let mut state = State::default();
        for (at, live) in [
            (0, Some(&fixed)),
            (MINUTE_MS, Some(&fixed)),
            (GRACE, None),
            (HOUR_MS, Some(&fixed)),
        ] {
            state.observe(&sold, live, &[], false, at);
        }
        assert!(state.pending());
        assert_eq!(state.deadline(HOUR_MS), Some(HOUR_MS + GRACE - MINUTE_MS));
    }

    #[test]
    fn old_minutes_can_expire_before_the_deadline() {
        let clock = Clock {
            spans: vec![
                Span {
                    from: 0,
                    to: Some(10 * MINUTE_MS),
                },
                Span {
                    from: WEEK_MS,
                    to: None,
                },
            ],
            ..Clock::default()
        };
        assert_eq!(clock.deadline(WEEK_MS), WEEK_MS + GRACE);
    }
}
