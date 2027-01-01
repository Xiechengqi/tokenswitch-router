//! First dispatch only. A wake-up invites a fresh admission, never reserves a slot.
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};
use tokio_util::sync::CancellationToken;

pub(super) static QUEUE: LazyLock<Queue> = LazyLock::new(Queue::default);

#[derive(Default)]
pub(super) struct Queue {
    lines: Mutex<HashMap<Capacity, Line>>,
    has_waiters: AtomicBool,
    space: Mutex<Space>,
}

const MIB: usize = 1024 * 1024;

#[derive(Default)]
struct Usage {
    count: usize,
    bytes: usize,
}

#[derive(Default)]
struct Space {
    all: Usage,
    buyers: HashMap<String, Usage>,
}

// Timed waits and capacity waits retain the same body. Charge it once, even
// when the request changes lines or is rechecking admission.
pub(super) struct Place<'a> {
    queue: &'a Queue,
    buyer: String,
    bytes: usize,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut space = self.queue.space.lock().unwrap_or_else(|e| e.into_inner());
        space.all.count -= 1;
        space.all.bytes -= self.bytes;
        let used = space.buyers.get_mut(&self.buyer).unwrap();
        used.count -= 1;
        used.bytes -= self.bytes;
        if used.count == 0 {
            space.buyers.remove(&self.buyer);
        }
    }
}

// A buyer can finish an order on a different model.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Capacity {
    Model(String),
    Buyer(String),
    Pace(Instant),
}

impl From<&str> for Capacity {
    fn from(model: &str) -> Self {
        Self::Model(model.to_owned())
    }
}

#[derive(Default)]
struct Line {
    buyers: VecDeque<Lane>,
    // Notify coalesces simultaneous releases. Keep each invitation until used.
    releases: usize,
    len: usize,
    last: Option<String>,
}

struct Lane {
    buyer: String,
    waiting: VecDeque<Arc<Notify>>,
    // Each buyer gets an independent slow check. Different Keys belonging
    // to one buyer may allow different suppliers.
    next_check: usize,
}

impl Lane {
    fn advance(&mut self) {
        self.next_check %= self.waiting.len();
        self.waiting[self.next_check].notify_one();
    }
}

impl Line {
    fn lane(&mut self, buyer: &str) -> &mut Lane {
        self.buyers.iter_mut().find(|l| l.buyer == buyer).unwrap()
    }

    fn push(&mut self, buyer: &str, wake: Arc<Notify>) {
        self.len += 1;
        if let Some(lane) = self.buyers.iter_mut().find(|l| l.buyer == buyer) {
            lane.waiting.push_back(wake);
        } else {
            let lane = Lane {
                buyer: buyer.to_owned(),
                waiting: VecDeque::from([wake]),
                next_check: 0,
            };
            // Insert before the last buyer served. At startup, yield a
            // lone buyer's backlog to the first newcomer. A stream of
            // one-off callers must not keep overtaking that backlog.
            let yield_last = self.buyers.back().is_some_and(|tail| match &self.last {
                Some(last) => tail.buyer == *last,
                None => self.buyers.len() == 1 && tail.waiting.len() > 1,
            });
            if yield_last && self.releases == 0 {
                self.buyers.insert(self.buyers.len() - 1, lane);
            } else {
                self.buyers.push_back(lane);
            }
        }
    }

    fn notify(&self) {
        if self.releases > 0 {
            self.buyers[0].waiting[0].notify_one();
        }
    }
}

pub(super) struct Ticket<'a> {
    place: Place<'a>,
    stop: CancellationToken,
    capacity: Capacity,
    wake: Arc<Notify>,
    until: Instant,
}

fn budget(ms: i64, remaining: i64) -> i64 {
    ms.clamp(0, 60_000).min((remaining - 30_000).max(0))
}

impl Queue {
    pub(super) fn hold(&self, buyer: &str, bytes: usize) -> Option<Place<'_>> {
        let mut space = self.space.lock().unwrap_or_else(|e| e.into_inner());
        if space.all.count >= 512 || bytes > 32 * MIB || bytes > 128 * MIB - space.all.bytes {
            return None;
        }
        let used = space.buyers.entry(buyer.to_owned()).or_default();
        if used.count >= 64 || bytes > 32 * MIB - used.bytes {
            return None;
        }
        used.count += 1;
        used.bytes += bytes;
        space.all.count += 1;
        space.all.bytes += bytes;
        Some(Place {
            queue: self,
            buyer: buyer.to_owned(),
            bytes,
        })
    }

    #[cfg(test)]
    pub(super) fn join<'a>(
        &'a self,
        stop: &CancellationToken,
        buyer: &str,
        capacity: impl Into<Capacity>,
        remaining: i64,
    ) -> Option<Ticket<'a>> {
        self.join_body(stop, buyer, capacity.into(), remaining, 0)
    }

    pub(super) fn join_body<'a>(
        &'a self,
        stop: &CancellationToken,
        buyer: &str,
        capacity: Capacity,
        remaining: i64,
        bytes: usize,
    ) -> Option<Ticket<'a>> {
        let ms = std::env::var("TOKENSWITCH_TOKEN_MARKET_QUEUE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30_000);
        let ms = budget(ms, remaining);
        if ms == 0 || stop.is_cancelled() {
            return None;
        }
        let place = self.hold(buyer, bytes)?;
        let wake = Arc::new(Notify::new());
        let mut lines = self.lines.lock().unwrap_or_else(|e| e.into_inner());
        lines
            .entry(capacity.clone())
            .or_default()
            .push(buyer, wake.clone());
        self.has_waiters.store(true, Ordering::Relaxed);
        Some(Ticket {
            place,
            stop: stop.clone(),
            capacity,
            wake,
            until: Instant::now() + Duration::from_millis(ms as u64),
        })
    }

    pub(super) fn released(&self, model: &str) {
        if self.has_waiters.load(Ordering::Relaxed) {
            self.release(Capacity::Model(model.to_owned()));
        }
    }

    pub(super) fn buyer_released(&self, buyer: &str) {
        // Avoid locking and allocating a buyer ID on the normal settlement path.
        if self.has_waiters.load(Ordering::Relaxed) {
            self.release(Capacity::Buyer(buyer.to_owned()));
        }
    }

    fn release(&self, capacity: Capacity) {
        let mut lines = self.lines.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(line) = lines.get_mut(&capacity) {
            line.releases = (line.releases + 1).min(line.len);
            line.notify();
        }
    }
}

impl Ticket<'_> {
    pub(super) fn paced(&self) -> bool {
        matches!(self.capacity, Capacity::Pace(_))
    }

    pub(super) fn limit_wait(&mut self) {
        self.until = self.until.min(Instant::now() + Duration::from_secs(20));
    }

    pub(super) fn still_busy(&mut self, capacity: Capacity) {
        let mut lines = self
            .place
            .queue
            .lines
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.capacity != capacity {
            self.remove(&mut lines);
            lines
                .entry(capacity.clone())
                .or_default()
                .push(&self.place.buyer, self.wake.clone());
            self.capacity = capacity;
            return;
        }
        let lane = lines
            .get_mut(&self.capacity)
            .unwrap()
            .lane(&self.place.buyer);
        if Arc::ptr_eq(&lane.waiting[lane.next_check], &self.wake) {
            lane.next_check += 1;
            lane.advance();
        }
    }

    pub(super) async fn wait(&self) -> bool {
        if let Capacity::Pace(at) = self.capacity {
            if at > self.until {
                return false;
            }
            return tokio::select! {
                biased;
                _ = self.stop.cancelled() => false,
                _ = tokio::time::sleep_until(at) => Instant::now() <= self.until,
            };
        }
        let check_at = Instant::now() + Duration::from_millis(2000 + rand::random::<u8>() as u64);
        while !self.stop.is_cancelled() && Instant::now() < self.until {
            let check = {
                let mut lines = self
                    .place
                    .queue
                    .lines
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let line = lines.get_mut(&self.capacity).unwrap();
                let first = Arc::ptr_eq(&line.buyers[0].waiting[0], &self.wake);
                if first && line.releases > 0 {
                    line.releases -= 1;
                    line.last = Some(self.place.buyer.clone());
                    line.buyers.rotate_left(1);
                    line.notify();
                    return true;
                }
                let lane = line.lane(&self.place.buyer);
                Arc::ptr_eq(&lane.waiting[lane.next_check], &self.wake)
            };
            tokio::select! {
                biased;
                _ = self.stop.cancelled() => break,
                _ = tokio::time::sleep_until(self.until) => break,
                _ = self.wake.notified() => (),
                _ = tokio::time::sleep_until(check_at), if check => return true,
            }
        }
        false
    }

    fn remove(&self, lines: &mut HashMap<Capacity, Line>) {
        let line = lines.get_mut(&self.capacity).unwrap();
        line.len -= 1;
        if line.len == 0 {
            lines.remove(&self.capacity);
            return;
        }
        let lane = line.lane(&self.place.buyer);
        let pos = lane
            .waiting
            .iter()
            .position(|w| Arc::ptr_eq(w, &self.wake))
            .unwrap();
        lane.waiting.remove(pos);
        if lane.waiting.is_empty() {
            line.buyers.retain(|l| l.buyer != self.place.buyer);
        } else if pos < lane.next_check {
            lane.next_check -= 1;
        } else if pos == lane.next_check {
            lane.advance();
        }
        line.releases = line.releases.min(line.len);
        line.notify();
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        let mut lines = self
            .place
            .queue
            .lines
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.remove(&mut lines);
        if lines.is_empty() {
            self.place.queue.has_waiters.store(false, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    #[tokio::test(start_paused = true)]
    async fn switching_from_a_trial_slot_to_a_seller_keeps_the_original_budget() {
        let q = Queue::default();
        let drain = crate::shutdown::Drain::default();
        let start = Instant::now();
        let mut slot = q
            .join(&drain.stop, "a", Capacity::Buyer("a".into()), 30_500)
            .unwrap();
        tokio::time::advance(Duration::from_millis(100)).await;
        q.buyer_released("b");
        q.released("a");
        assert_eq!(slot.wait().now_or_never(), None);
        q.buyer_released("a");
        assert_eq!(slot.wait().now_or_never(), Some(true));
        slot.still_busy("model".into());
        q.buyer_released("a");
        assert!(!slot.wait().await);
        assert_eq!(start.elapsed(), Duration::from_millis(500));
        drop(slot);
        assert!(q.lines.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_head_does_not_block_other_buyers_slow_checks() {
        let q = Queue::default();
        let drain = crate::shutdown::Drain::default();
        let mut first = q.join(&drain.stop, "a", "m", 90_000).unwrap();
        let second = q.join(&drain.stop, "b", "m", 90_000).unwrap();
        let start = Instant::now();
        let ((), retry) = tokio::join!(
            async {
                assert!(first.wait().await);
                first.still_busy("m".into());
            },
            second.wait()
        );
        assert!(retry);
        assert!((2000..=2256).contains(&start.elapsed().as_millis()));
        q.released("m");
        assert_eq!(first.wait().now_or_never(), Some(true));
    }

    #[tokio::test(start_paused = true)]
    async fn two_releases_serve_two_in_order_even_before_polling() {
        let q = Queue::default();
        let drain = crate::shutdown::Drain::default();
        let first = q.join(&drain.stop, "a", "m", 90_000).unwrap();
        let second = q.join(&drain.stop, "b", "m", 90_000).unwrap();
        let third = q.join(&drain.stop, "c", "m", 90_000).unwrap();
        q.released("other");
        assert_eq!(first.wait().now_or_never(), None);
        q.released("m");
        q.released("m");
        assert_eq!(second.wait().now_or_never(), None);
        assert_eq!(first.wait().now_or_never(), Some(true));
        drop(first);
        assert_eq!(third.wait().now_or_never(), None);
        assert_eq!(second.wait().now_or_never(), Some(true));
        drop(second);
        assert_eq!(third.wait().now_or_never(), None);
        let start = Instant::now();
        assert!(third.wait().await);
        assert!((2000..=2256).contains(&start.elapsed().as_millis()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_batch_yields_the_next_turn_then_buyers_alternate_in_fifo_order() {
        let q = Queue::default();
        let stop = CancellationToken::new();
        let join = |buyer| q.join(&stop, buyer, "m", 90_000).unwrap();
        let mut batch: VecDeque<_> = (0..64).map(|_| join("a")).collect();
        let b = join("b");
        q.released("m");
        assert_eq!(batch[0].wait().now_or_never(), None);
        assert_eq!(b.wait().now_or_never(), Some(true));
        drop(b);
        let more = join("b");
        q.released("m");
        q.released("m");
        assert_eq!(more.wait().now_or_never(), None);
        assert_eq!(batch[1].wait().now_or_never(), None);
        assert_eq!(batch.pop_front().unwrap().wait().now_or_never(), Some(true));
        assert_eq!(more.wait().now_or_never(), Some(true));
        drop(more);
        q.released("m");
        q.released("m");
        assert_eq!(batch[1].wait().now_or_never(), None);
        assert_eq!(batch.pop_front().unwrap().wait().now_or_never(), Some(true));
        assert_eq!(batch[0].wait().now_or_never(), Some(true));
    }

    #[tokio::test(start_paused = true)]
    async fn slow_checks_visit_all_buyers_without_waiting_for_a_batch_to_finish() {
        let q = Queue::default();
        let stop = CancellationToken::new();
        let join = |buyer| q.join(&stop, buyer, "m", 90_000).unwrap();
        let batch: Vec<_> = (0..64).map(|_| join("a")).collect();
        let b = join("b");
        let c = join("c");
        let start = Instant::now();
        assert_eq!(
            tokio::join!(batch[0].wait(), b.wait(), c.wait()),
            (true, true, true)
        );
        assert!((2000..=2256).contains(&start.elapsed().as_millis()));
    }

    #[tokio::test(start_paused = true)]
    async fn timed_and_capacity_waits_share_byte_limits_and_release_on_cancel_or_shutdown() {
        let q = Queue::default();
        let stop = CancellationToken::new();
        let at = Instant::now() + Duration::from_secs(10);
        let join = |buyer, capacity, bytes| q.join_body(&stop, buyer, capacity, 90_000, bytes);
        let pace = join("a", Capacity::Pace(at), 31 * MIB).unwrap();
        let mut a = join("a", "m".into(), MIB).unwrap();
        assert!(join("a", "m2".into(), 1).is_none());
        a.still_busy(Capacity::Buyer("a".into()));
        assert!(join("a", "m".into(), 1).is_none());
        let others = ["b", "c", "d"].map(|buyer| join(buyer, "m".into(), 32 * MIB).unwrap());
        assert!(join("e", Capacity::Pace(at), 1).is_none());
        assert_eq!(pace.wait().now_or_never(), None);
        drop(pace);
        let again = join("a", Capacity::Pace(at), 31 * MIB).unwrap();
        stop.cancel();
        assert!(!again.wait().await);
        assert!(!a.wait().await);
        drop((again, a, others));
        assert!(q.space.lock().unwrap().buyers.is_empty());
        assert!(!q.has_waiters.load(Ordering::Relaxed));
    }

    #[tokio::test(start_paused = true)]
    async fn limits_span_models_and_cancellation_returns_both_slots() {
        let q = Queue::default();
        let drain = crate::shutdown::Drain::default();
        let mut held = vec![];
        for buyer in 0..8 {
            let id = buyer.to_string();
            for _ in 0..64 {
                held.push(q.join(&drain.stop, &id, "m", 90_000).unwrap());
            }
            assert!(q.join(&drain.stop, &id, "another", 90_000).is_none());
        }
        assert!(q.join(&drain.stop, "new", "m", 90_000).is_none());
        let first = held.remove(0);
        assert_eq!(first.wait().now_or_never(), None);
        drop(first);
        assert!(q.join(&drain.stop, "0", "another", 90_000).is_some());
        assert!(q.join(&drain.stop, "new", "m", 90_000).is_some());
        drop(held);
        assert!(q.lines.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_reserves_answer_time_and_shutdown_ends_the_wait() {
        assert_eq!(budget(-1, 120_000), 0);
        assert_eq!(budget(90_000, 120_000), 60_000);
        assert_eq!(budget(30_000, 60_000), 30_000);
        let q = Queue::default();
        let drain = crate::shutdown::Drain::default();
        assert!(q.join(&drain.stop, "a", "m", 30_000).is_none());
        let start = Instant::now();
        let short = q.join(&drain.stop, "a", "m", 30_500).unwrap();
        assert!(!short.wait().await);
        assert_eq!(start.elapsed(), Duration::from_millis(500));
        drop(short);
        let long = q.join(&drain.stop, "b", "m", 90_000).unwrap();
        let (retry, ()) = tokio::join!(long.wait(), async { drain.begin() });
        assert!(!retry);
        assert_eq!(start.elapsed(), Duration::from_millis(500));
        assert!(q.join(&drain.stop, "c", "m", 90_000).is_none());
    }
}
