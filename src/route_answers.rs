//! A preference for later requests only. Never rejects a target or opens a breaker.
use crate::route_breaker::{Cooldown, RouteBreakerRegistry};
use crate::store::{AppStore, UserModelRouteResolution};
use hashlink::LinkedHashMap;
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const CAPACITY: usize = 16_384;
const WINDOW: Duration = Duration::from_secs(10 * 60);
const FIRST_WAIT: Duration = Duration::from_secs(5 * 60);
const MAX_WAIT: Duration = Duration::from_secs(30 * 60);
const IDLE: Duration = Duration::from_secs(3600);
pub(crate) const NO_RESPONSE: &str = "no_response";
const UNFINISHED: &str = "unfinished";

type Key = (String, String); // rule, Share

#[derive(Debug)]
struct Streak {
    reason: &'static str,
    since: Instant,
    opened_at_ms: i64,
    // Zero while waiting for a second occurrence within WINDOW.
    wait: Duration,
    // Only for missing headers. The send time identifies the current trial.
    trial: Option<(Instant, Instant)>,
}

impl Streak {
    fn until(&self) -> Instant {
        self.trial
            .map_or(self.since + self.wait, |(_, until)| until)
    }

    fn expired(&self, now: Instant) -> bool {
        if self.wait.is_zero() {
            now.duration_since(self.since) >= WINDOW
        } else {
            now >= self.until() + IDLE
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct RouteAnswers(Mutex<LinkedHashMap<Key, Streak>>);

impl RouteAnswers {
    fn lock(&self) -> std::sync::MutexGuard<'_, LinkedHashMap<Key, Streak>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unfinished(entries: &mut LinkedHashMap<Key, Streak>, key: &Key, now: Instant) {
        Self::missed(entries, key, now, UNFINISHED, false);
    }

    fn missed(
        entries: &mut LinkedHashMap<Key, Streak>,
        key: &Key,
        now: Instant,
        reason: &'static str,
        immediate: bool,
    ) {
        let previous = entries.get(key).filter(|s| !s.expired(now));
        if previous.is_some_and(|s| now < s.since + s.wait) {
            return;
        }
        let wait = match previous.filter(|s| s.reason == reason) {
            None if immediate => FIRST_WAIT,
            None => Duration::ZERO,
            Some(s) if s.wait.is_zero() => FIRST_WAIT,
            Some(s) => (s.wait * 2).min(MAX_WAIT),
        };
        entries.insert(
            key.clone(),
            Streak {
                reason,
                since: now,
                opened_at_ms: chrono::Utc::now().timestamp_millis(),
                wait,
                trial: None,
            },
        );
        if entries.len() > CAPACITY {
            entries.pop_front();
        }
    }

    fn snapshot<'a>(
        &self,
        route: &str,
        targets: impl Iterator<Item = &'a str>,
    ) -> (Instant, HashMap<&'a str, Cooldown>) {
        let mut result = HashMap::new();
        let entries = self.lock();
        let now = Instant::now();
        if entries.is_empty() {
            return (now, result);
        }
        for target in targets {
            let Some(s) = entries.get(&(route.into(), target.into())) else {
                continue;
            };
            let remaining = s.until().saturating_duration_since(now);
            if !remaining.is_zero() {
                result.insert(
                    target,
                    Cooldown {
                        remaining_secs: remaining.as_secs_f64().ceil() as u64,
                        opened_at_ms: s.opened_at_ms,
                        reason: s.reason,
                        scope: "route",
                        window: None,
                        rejecting: false,
                    },
                );
            }
        }
        (now, result)
    }

    pub(crate) fn deferred<'a>(
        &self,
        route: &str,
        targets: impl Iterator<Item = &'a str> + Clone,
    ) -> HashMap<&'a str, Cooldown> {
        let (_, mut result) = self.snapshot(route, targets.clone());
        if result.len() == targets.count() {
            result.clear();
        }
        result
    }

    pub(crate) fn defer<'a>(
        &self,
        route: &str,
        order: &mut VecDeque<usize>,
        sticky: &mut Option<usize>,
        exhausted: &HashSet<&str>,
        share: impl Fn(usize) -> &'a str,
    ) -> Instant {
        if order.len() < 2 {
            return Instant::now();
        }
        let (now, deferred) = self.snapshot(route, order.iter().map(|&i| share(i)));
        if (deferred.is_empty() && exhausted.is_empty())
            || order
                .iter()
                .all(|&i| exhausted.contains(share(i)) || deferred.contains_key(share(i)))
        {
            return now;
        }
        let first = order[0];
        order.make_contiguous().sort_by_key(|&i| {
            let id = share(i);
            if exhausted.contains(id) {
                3
            } else {
                match deferred.get(id) {
                    None => 0,
                    Some(info) if info.reason == NO_RESPONSE => 2,
                    Some(_) => 1,
                }
            }
        });
        if order[0] != first {
            *sticky = None;
        }
        now
    }

    pub(crate) fn retain_configuration(&self, old: &HashSet<String>, current: &HashSet<Key>) {
        self.lock()
            .retain_with_order(|key, _| !old.contains(&key.0) || current.contains(key));
    }

    pub(crate) fn sweep(&self) {
        let now = Instant::now();
        self.lock().retain_with_order(|_, s| !s.expired(now));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerEnd {
    UpstreamError,
    Timeout,
    ConnectionLost,
    EndedEarly,
    Rejected,
    TooLong,
    ClientLeft,
}

/// One dispatch, shared with the pump and traffic body after a 2xx.
#[derive(Debug)]
pub(crate) struct RouteAnswer {
    /// Whether the answer finished, and otherwise why it did not if that is known.
    end: OnceLock<(bool, Option<AnswerEnd>)>,
    answers: Arc<RouteAnswers>,
    configuration: Arc<RouteBreakerRegistry>,
    user: String,
    revision: u64,
    key: Key,
}

impl RouteAnswer {
    pub(crate) fn new(store: &AppStore, route: &UserModelRouteResolution) -> Arc<Self> {
        Arc::new(Self {
            end: OnceLock::new(),
            answers: store.model_route_runtime.answers.clone(),
            configuration: store.route_breakers.clone(),
            user: route.user_id.clone(),
            revision: route.revision,
            key: (route.route_id.clone(), route.target_share_id.clone()),
        })
    }

    // Called under the answers lock. Saving a rule publishes its revision
    // before pruning, so late headers and bodies cannot restore removed keys.
    fn current(&self) -> bool {
        self.configuration
            .route_is_current(&self.key.0, &self.user, self.revision, &self.key.1)
    }

    /// Claim only at the send point. If another send won since this queue
    /// was ordered, sort the remaining choices again before sending anything.
    pub(crate) fn start(&self, ordered: Option<Instant>, timeout: Duration) -> Option<Instant> {
        let mut entries = self.answers.lock();
        let now = Instant::now();
        if let Some(s) = entries.get_mut(&self.key)
            && s.reason == NO_RESPONSE
            && self.current()
        {
            if s.expired(now) {
                // The periodic sweep may not have reached an abandoned trial yet.
                entries.remove(&self.key);
            } else if s.wait.is_zero() {
                return Some(now);
            } else if now >= s.until() {
                s.trial = Some((now, now + timeout));
            } else if ordered.is_some_and(|at| at < s.trial.map_or(s.since, |(sent, _)| sent)) {
                return None;
            }
        }
        Some(now)
    }

    pub(crate) fn headers(&self, sent: Instant) {
        let mut entries = self.answers.lock();
        if entries.get(&self.key).is_some_and(|s| {
            s.reason == NO_RESPONSE
                && sent > s.since
                && s.trial.is_none_or(|(owner, _)| owner == sent)
        }) && self.current()
        {
            entries.remove(&self.key);
        }
    }

    pub(crate) fn no_response(&self, sent: Instant, body_bytes: usize) {
        let mut entries = self.answers.lock();
        if self.current()
            && !entries
                .get(&self.key)
                .is_some_and(|s| s.trial.is_some_and(|(owner, _)| owner != sent))
        {
            RouteAnswers::missed(
                &mut entries,
                &self.key,
                Instant::now(),
                NO_RESPONSE,
                body_bytes < 1024 * 1024,
            );
        }
    }

    /// Publish before sending the terminal chunk. A reader can drop the body
    /// as soon as that chunk arrives, without polling for EOF.
    pub(crate) fn record(&self, terminal: &str) {
        use AnswerEnd::*;
        self.end.get_or_init(|| {
            let end = match terminal {
                "upstream_error" => Some(UpstreamError),
                "timeout" => Some(Timeout),
                "transport_error" => Some(ConnectionLost),
                "protocol_error" | "missing_terminal" => Some(EndedEarly),
                "client_error" => return (false, Some(Rejected)),
                "hard_lifetime" => return (false, Some(TooLong)),
                "client_cancelled" => return (false, Some(ClientLeft)),
                "completed" | "output_limit" => None,
                _ => return (false, None),
            };
            let mut entries = self.answers.lock();
            // A body whose headers predate a timeout cannot undo it.
            if self.current()
                && !entries
                    .get(&self.key)
                    .is_some_and(|s| s.reason == NO_RESPONSE)
            {
                if end.is_some() {
                    RouteAnswers::unfinished(&mut entries, &self.key, Instant::now());
                } else {
                    entries.remove(&self.key);
                }
            }
            (end.is_none(), end)
        });
    }

    /// The result once the body is over. Only the first recorded one counts, so
    /// a tool that closes right after the last event did get its answer.
    pub(crate) fn end(&self, interrupted: bool) -> (bool, Option<AnswerEnd>) {
        if interrupted {
            self.record("client_cancelled");
        }
        self.end.get().copied().unwrap_or_default()
    }
}

#[cfg(test)]
impl RouteAnswers {
    pub(crate) fn no_response_for_test(&self, route: &str, target: &str) {
        Self::missed(
            &mut self.lock(),
            &(route.into(), target.into()),
            Instant::now(),
            NO_RESPONSE,
            true,
        );
    }

    pub(crate) fn defer_for_test(&self, route: &str, target: &str) {
        let key = (route.into(), target.into());
        for _ in 0..2 {
            Self::unfinished(&mut self.lock(), &key, Instant::now());
        }
    }

    pub(crate) fn end_wait(&self, route: &str, target: &str) {
        let mut entries = self.lock();
        let s = entries.get_mut(&(route.into(), target.into())).unwrap();
        s.since = Instant::now() - s.wait;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer() -> RouteAnswer {
        let configuration = Arc::new(RouteBreakerRegistry::new());
        configuration.observe_route("r", "u", 1, ["a", "b"]);
        RouteAnswer {
            end: OnceLock::new(),
            answers: Arc::default(),
            configuration,
            user: "u".into(),
            revision: 1,
            key: ("r".into(), "a".into()),
        }
    }

    #[test]
    fn no_response_preserves_all_four_groups_and_a_pin_that_still_leads() {
        let answers = RouteAnswers::default();
        let ids = ["a", "b", "c", "d", "e", "f"];
        for id in ["b", "d", "f"] {
            answers.no_response_for_test("r", id);
        }
        answers.defer_for_test("r", "c");
        let mut order = VecDeque::from([5, 3, 4, 1, 2, 0]);
        let mut sticky = Some(5);
        let exhausted = HashSet::from(["f"]);
        answers.defer("r", &mut order, &mut sticky, &exhausted, |i| ids[i]);
        assert_eq!(order, [4, 0, 2, 3, 1, 5]);
        assert_eq!(sticky, None);
        sticky = Some(4);
        order.swap(2, 5);
        answers.defer("r", &mut order, &mut sticky, &exhausted, |i| ids[i]);
        assert_eq!(order, [4, 0, 2, 3, 1, 5]);
        assert_eq!(sticky, Some(4));
        let mut all = VecDeque::from([5, 1, 2]);
        answers.defer("r", &mut all, &mut Some(5), &exhausted, |i| ids[i]);
        assert_eq!(all, [5, 1, 2]);
    }

    #[test]
    fn late_headers_and_body_cannot_erase_a_timeout_and_a_trial_expires_on_its_own() {
        let a = answer();
        let wait = Duration::from_secs(12);
        let old = a.start(None, wait).unwrap();
        a.no_response(old, 1);
        a.headers(old);
        a.record("completed");
        let since = a.answers.lock()[&a.key].since;
        a.no_response(old, 1);
        assert_eq!(a.answers.lock()[&a.key].since, since);
        a.answers.end_wait("r", "a");
        let queued = Instant::now();
        let first = a.start(Some(queued), wait).unwrap();
        assert!(a.start(Some(queued), wait).is_none());
        assert_eq!(a.answers.lock()[&a.key].until(), first + wait);
        a.answers.lock().get_mut(&a.key).unwrap().trial = Some((first, Instant::now()));
        let next = a.start(Some(queued), wait).unwrap();
        a.headers(first);
        assert_eq!(a.answers.lock()[&a.key].until(), next + wait);
        a.headers(next);
        assert!(a.answers.lock().is_empty());
    }

    #[test]
    fn stale_trial_does_not_hide_a_fresh_timeout_and_recovery_restarts_body_tracking() {
        let a = answer();
        let wait = Duration::from_secs(12);
        a.answers.no_response_for_test("r", "a");
        a.answers.end_wait("r", "a");
        let old = Instant::now() - IDLE;
        a.answers.lock().get_mut(&a.key).unwrap().trial = Some((old - wait, old));
        let sent = a.start(None, wait).unwrap();
        a.no_response(sent, 1);
        assert_eq!(a.answers.lock()[&a.key].wait, FIRST_WAIT);
        a.answers.end_wait("r", "a");
        let retry = a.start(None, wait).unwrap();
        a.headers(retry);
        a.record("upstream_error");
        let entries = a.answers.lock();
        assert_eq!(entries[&a.key].reason, UNFINISHED);
        assert_eq!(entries[&a.key].wait, Duration::ZERO);
    }

    #[test]
    fn large_timeouts_need_two_in_the_same_window_and_repeated_trials_back_off() {
        let mut entries = LinkedHashMap::new();
        let key = ("r".into(), "a".into());
        let mut now = Instant::now();
        for _ in 0..2 {
            RouteAnswers::missed(&mut entries, &key, now, NO_RESPONSE, false);
            assert_eq!(entries[&key].wait, Duration::ZERO);
            now += WINDOW;
        }
        now -= Duration::from_secs(1);
        for secs in [300, 600, 1200, 1800, 1800] {
            RouteAnswers::missed(&mut entries, &key, now, NO_RESPONSE, false);
            assert_eq!(entries[&key].wait, Duration::from_secs(secs));
            now += Duration::from_secs(secs);
        }
    }

    #[test]
    fn stable_groups_follow_the_first_pick_and_only_clear_a_displaced_pin() {
        let answers = RouteAnswers::default();
        let ids = ["a", "b", "c", "d", "e", "f"];
        for id in ["a", "c", "d"] {
            answers.defer_for_test("rule", id);
        }
        let mut order = VecDeque::from([3, 0, 1, 2, 4, 5]);
        let mut sticky = Some(3);
        let exhausted = HashSet::from(["d", "e"]);
        answers.defer("rule", &mut order, &mut sticky, &exhausted, |i| ids[i]);
        assert_eq!(order, [1, 5, 0, 2, 3, 4]);
        assert_eq!(sticky, None);
        sticky = Some(1);
        answers.defer("rule", &mut order, &mut sticky, &HashSet::from(ids), |i| {
            ids[i]
        });
        assert_eq!(order, [1, 5, 0, 2, 3, 4]);
        assert_eq!(sticky, Some(1));
    }

    #[test]
    fn two_in_window_then_one_after_each_wait_and_idle_expiry() {
        let mut entries = LinkedHashMap::new();
        let key = ("r".into(), "a".into());
        let mut now = Instant::now();
        RouteAnswers::unfinished(&mut entries, &key, now);
        now += WINDOW + Duration::from_secs(1);
        RouteAnswers::unfinished(&mut entries, &key, now);
        assert_eq!(entries[&key].wait, Duration::ZERO);
        now += WINDOW - Duration::from_secs(1);
        for secs in [300, 600, 1200, 1800, 1800] {
            RouteAnswers::unfinished(&mut entries, &key, now);
            assert_eq!(entries[&key].wait, Duration::from_secs(secs));
            RouteAnswers::unfinished(&mut entries, &key, now + Duration::from_secs(1));
            assert_eq!(entries[&key].since, now);
            now += Duration::from_secs(secs);
        }
        RouteAnswers::unfinished(&mut entries, &key, now + IDLE);
        assert_eq!(entries[&key].wait, Duration::ZERO);
    }

    #[test]
    fn configuration_prunes_only_removed_targets_and_rules() {
        let answers = RouteAnswers::default();
        for (rule, share) in [("r", "a"), ("r", "b"), ("gone", "a"), ("other", "a")] {
            answers.defer_for_test(rule, share);
        }
        answers.retain_configuration(
            &HashSet::from(["r".into(), "gone".into()]),
            &HashSet::from([("r".into(), "b".into())]),
        );
        let entries = answers.lock();
        assert_eq!(entries.len(), 2);
        assert!(entries.contains_key(&("r".into(), "b".into())));
        assert!(entries.contains_key(&("other".into(), "a".into())));
    }
}
