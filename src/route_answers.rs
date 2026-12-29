//! A preference for later requests only. Never rejects a target or claims a probe.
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

type Key = (String, String); // rule, Share

#[derive(Debug)]
struct Streak {
    since: Instant,
    opened_at_ms: i64,
    // Zero after the first unfinished answer, positive from the second on.
    wait: Duration,
}

impl Streak {
    fn expired(&self, now: Instant) -> bool {
        let ttl = if self.wait.is_zero() {
            WINDOW
        } else {
            self.wait + IDLE
        };
        now.duration_since(self.since) >= ttl
    }
}

#[derive(Debug, Default)]
pub(crate) struct RouteAnswers(Mutex<LinkedHashMap<Key, Streak>>);

impl RouteAnswers {
    fn lock(&self) -> std::sync::MutexGuard<'_, LinkedHashMap<Key, Streak>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unfinished(entries: &mut LinkedHashMap<Key, Streak>, key: &Key, now: Instant) {
        let wait = match entries.get(key).filter(|s| !s.expired(now)) {
            None => Duration::ZERO,
            Some(s) if s.wait.is_zero() => FIRST_WAIT,
            Some(s) if now < s.since + s.wait => return,
            Some(s) => (s.wait * 2).min(MAX_WAIT),
        };
        entries.insert(
            key.clone(),
            Streak {
                since: now,
                opened_at_ms: chrono::Utc::now().timestamp_millis(),
                wait,
            },
        );
        if entries.len() > CAPACITY {
            entries.pop_front();
        }
    }

    /// Read one queue at a single instant. If all are deferred, nothing moves.
    pub(crate) fn deferred<'a>(
        &self,
        route: &str,
        targets: impl Iterator<Item = &'a str>,
    ) -> HashMap<&'a str, Cooldown> {
        let mut result = HashMap::new();
        let mut count = 0;
        let entries = self.lock();
        if entries.is_empty() {
            return result;
        }
        let now = Instant::now();
        for target in targets {
            count += 1;
            let Some(s) = entries.get(&(route.into(), target.into())) else {
                continue;
            };
            let remaining = (s.since + s.wait).saturating_duration_since(now);
            if !remaining.is_zero() {
                result.insert(
                    target,
                    Cooldown {
                        remaining_secs: remaining.as_secs_f64().ceil() as u64,
                        opened_at_ms: s.opened_at_ms,
                        reason: "unfinished",
                        scope: "route",
                        window: None,
                        rejecting: false,
                    },
                );
            }
        }
        if result.len() == count {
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
    ) {
        if order.len() < 2 {
            return;
        }
        let deferred = self.deferred(route, order.iter().map(|&i| share(i)));
        if deferred.is_empty() && exhausted.is_empty() {
            return;
        }
        let first = order[0];
        order.make_contiguous().sort_by_key(|&i| {
            let id = share(i);
            if exhausted.contains(id) {
                2
            } else {
                u8::from(deferred.contains_key(id))
            }
        });
        if order[0] != first {
            *sticky = None;
        }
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
    ClientLeft,
}

/// Shared by the pump and the traffic body for one forwarded 2xx response.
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
                "client_cancelled" => return (false, Some(ClientLeft)),
                "completed" | "output_limit" => None,
                _ => return (false, None),
            };
            let mut entries = self.answers.lock();
            // Saving a rule publishes the revision before pruning this map.
            // A late body must not recreate a removed target.
            if self.configuration.route_is_current(
                &self.key.0,
                &self.user,
                self.revision,
                &self.key.1,
            ) {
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
