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
}

// A buyer can finish an order on a different model. Keep buyer waits out of
// the seller's FIFO while sharing the queue limits and the ticket deadline.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Capacity {
    Model(String),
    Buyer(String),
}

impl From<&str> for Capacity {
    fn from(model: &str) -> Self {
        Self::Model(model.to_owned())
    }
}

#[derive(Default)]
struct Line {
    waiting: VecDeque<(String, Arc<Notify>)>,
    // Notify coalesces simultaneous releases. Count them so the next head
    // can run immediately, in order, even if both arrived before the first poll.
    releases: usize,
    // Slow checks visit the line in order. The head's Key may exclude a
    // supplier that another buyer could use.
    next_check: usize,
}

impl Line {
    fn advance(&mut self) {
        self.next_check %= self.waiting.len();
        self.waiting[self.next_check].1.notify_one();
    }
}

pub(super) struct Ticket<'a> {
    queue: &'a Queue,
    stop: CancellationToken,
    capacity: Capacity,
    wake: Arc<Notify>,
    until: Instant,
}

fn budget(ms: i64, remaining: i64) -> i64 {
    ms.clamp(0, 60_000).min((remaining - 30_000).max(0))
}

impl Queue {
    pub(super) fn join<'a>(
        &'a self,
        stop: &CancellationToken,
        buyer: &str,
        capacity: impl Into<Capacity>,
        remaining: i64,
    ) -> Option<Ticket<'a>> {
        let ms = std::env::var("TOKENSWITCH_TOKEN_MARKET_QUEUE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(20_000);
        let ms = budget(ms, remaining);
        let mut lines = self.lines.lock().unwrap_or_else(|e| e.into_inner());
        if ms == 0
            || stop.is_cancelled()
            || lines.values().map(|l| l.waiting.len()).sum::<usize>() >= 128
            || lines
                .values()
                .flat_map(|l| &l.waiting)
                .filter(|(b, _)| b == buyer)
                .count()
                >= 8
        {
            return None;
        }
        let wake = Arc::new(Notify::new());
        let capacity = capacity.into();
        lines
            .entry(capacity.clone())
            .or_default()
            .waiting
            .push_back((buyer.to_owned(), wake.clone()));
        self.has_waiters.store(true, Ordering::Relaxed);
        Some(Ticket {
            queue: self,
            stop: stop.clone(),
            capacity,
            wake,
            until: Instant::now() + Duration::from_millis(ms as u64),
        })
    }

    pub(super) fn released(&self, model: &str) {
        self.release(Capacity::Model(model.to_owned()));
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
            line.releases = (line.releases + 1).min(line.waiting.len());
            line.waiting[0].1.notify_one();
        }
    }
}

impl Ticket<'_> {
    pub(super) fn limit_wait(&mut self) {
        self.until = self.until.min(Instant::now() + Duration::from_secs(20));
    }

    pub(super) fn still_busy(&mut self, capacity: Capacity) {
        let mut lines = self.queue.lines.lock().unwrap_or_else(|e| e.into_inner());
        if self.capacity != capacity {
            let waiter = self.remove(&mut lines);
            lines
                .entry(capacity.clone())
                .or_default()
                .waiting
                .push_back(waiter);
            self.capacity = capacity;
            return;
        }
        let line = lines.get_mut(&self.capacity).unwrap();
        if Arc::ptr_eq(&line.waiting[line.next_check].1, &self.wake) {
            line.next_check += 1;
            line.advance();
        }
    }

    pub(super) async fn wait(&self) -> bool {
        let check_at = Instant::now() + Duration::from_millis(2000 + rand::random::<u8>() as u64);
        while !self.stop.is_cancelled() && Instant::now() < self.until {
            let check = {
                let mut lines = self.queue.lines.lock().unwrap_or_else(|e| e.into_inner());
                let line = lines.get_mut(&self.capacity).unwrap();
                let first = Arc::ptr_eq(&line.waiting[0].1, &self.wake);
                if first && line.releases > 0 {
                    line.releases -= 1;
                    return true;
                }
                Arc::ptr_eq(&line.waiting[line.next_check].1, &self.wake)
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

    fn remove(&self, lines: &mut HashMap<Capacity, Line>) -> (String, Arc<Notify>) {
        let line = lines.get_mut(&self.capacity).unwrap();
        let pos = line
            .waiting
            .iter()
            .position(|(_, w)| Arc::ptr_eq(w, &self.wake))
            .unwrap();
        let waiter = line.waiting.remove(pos).unwrap();
        if line.waiting.is_empty() {
            lines.remove(&self.capacity);
        } else {
            if pos < line.next_check {
                line.next_check -= 1;
            } else if pos == line.next_check {
                line.advance();
            }
            if pos == 0 && line.releases > 0 {
                line.waiting[0].1.notify_one();
            }
        }
        waiter
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        let mut lines = self.queue.lines.lock().unwrap_or_else(|e| e.into_inner());
        self.remove(&mut lines);
        if lines.is_empty() {
            self.queue.has_waiters.store(false, Ordering::Relaxed);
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
    async fn limits_span_models_and_cancellation_returns_both_slots() {
        let q = Queue::default();
        let drain = crate::shutdown::Drain::default();
        let mut held = vec![];
        for buyer in 0..16 {
            let id = buyer.to_string();
            for _ in 0..8 {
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
        assert_eq!(budget(20_000, 60_000), 20_000);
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
