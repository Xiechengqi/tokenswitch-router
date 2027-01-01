//! Extra checks belong to an outage. They never claim a half-hour calendar cell.
use super::*;
use crate::share_daily::outage::{Recheck, pending_rechecks};

const OFFSETS: [i64; 3] = [3 * 60, 6 * 60, 12 * 60];

#[derive(Default)]
struct Schedule {
    outage: i64,
    observed: i64,
    next: usize,
    claims: Vec<i64>,
}

impl Schedule {
    fn claim(&mut self, outage: i64, now: i64, extra: bool) -> bool {
        if self.outage != outage {
            self.outage = outage;
            // Model outages can be backdated by an hour to the first failure.
            self.observed = now;
            self.next = 0;
        }
        let due = OFFSETS.partition_point(|offset| self.observed + offset <= now);
        if due <= self.next {
            return false;
        }
        // Never catch up in a burst. A regular probe due now covers this check.
        self.next = due;
        self.claims.retain(|at| now - at < SLOT_SECONDS);
        if !extra || self.claims.len() >= OFFSETS.len() {
            return false;
        }
        self.claims.push(now);
        true
    }
}

#[derive(Default)]
pub(crate) struct Rechecks(HashMap<String, Schedule>);

impl Rechecks {
    pub(super) async fn refresh(
        &mut self,
        store: &AppStore,
        slot: i64,
        now: i64,
    ) -> HashMap<String, Recheck> {
        let open = match store.read(move |c| pending_rechecks(c, slot, now)).await {
            Ok(open) => open,
            Err(error) => {
                tracing::warn!(%error, "read daily Share outages for model rechecks failed");
                return HashMap::new();
            }
        };
        self.0.retain(|id, schedule| {
            open.contains_key(id)
                || schedule
                    .claims
                    .last()
                    .is_some_and(|at| now - at < SLOT_SECONDS)
        });
        open
    }

    pub(super) fn claim(
        &mut self,
        target: &ShareRouteTarget,
        selected: &SelectedApp,
        check: &Recheck,
        now: i64,
        deferred: bool,
    ) -> bool {
        selected.app_type == check.app
            && self.0.entry(target.share_id.clone()).or_default().claim(
                check.started_ms,
                now,
                deferred || check.slot_settled,
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recheck_at_three_six_and_twelve_minutes_then_stop() {
        let mut schedule = Schedule::default();
        let start = SLOT_SECONDS - 200;
        for offset in [0, 179, 180, 181, 359, 360, 719, 720, 900, 1800, 3600] {
            assert_eq!(
                schedule.claim(1, start + offset, true),
                matches!(offset, 180 | 360 | 720),
                "at {offset}s"
            );
        }
    }

    #[test]
    fn new_outages_share_the_budget_and_regular_probes_are_not_extras() {
        let mut schedule = Schedule::default();
        assert!(!schedule.claim(1, 0, true));
        assert!(!schedule.claim(1, 180, false));
        assert!(!schedule.claim(1, 210, true));
        assert!(schedule.claim(1, 360, true));
        assert!(schedule.claim(1, 720, true));
        assert!(!schedule.claim(2, 800, true));
        assert!(schedule.claim(2, 980, true));
        assert!(!schedule.claim(2, 1160, true));
        assert!(!schedule.claim(2, 1520, true));
        assert!(!schedule.claim(3, 2000, true));
        assert!(schedule.claim(3, 2180, true));
    }
}
