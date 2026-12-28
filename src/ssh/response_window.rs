use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

// SSH data and OPEN_CONFIRMATION share one ordered TCP stream. A full
// default window (2 MiB) can put minutes of image data ahead of a reply.
// Start with three 8 KiB writes from the Client bridge. At 10 KiB/s
// this leaves room for control traffic within the 5s probe timeout.
pub(super) const INITIAL: u32 = 24 * 1024;
const MAX: u32 = 2 * 1024 * 1024;
// russh replenishes below half a window. A full sample may therefore
// span two round trips even on a high-bandwidth link.
const FAST: Duration = Duration::from_millis(750);
const SLOW: Duration = Duration::from_millis(1500);

// russh uses a session-wide target for subsequent window adjustments.
// Only forwarded DATA sizes affect the response window. Session liveness
// also counts remote credit replenishment, never SSH keepalives.
pub(super) struct ResponseWindow {
    pub(super) progress: Arc<AtomicU64>,
    target: u32,
    since: Instant,
    sample: u64,
}

impl Default for ResponseWindow {
    fn default() -> Self {
        Self {
            progress: Arc::default(),
            target: INITIAL,
            since: Instant::now(),
            sample: 0,
        }
    }
}

impl ResponseWindow {
    /// WINDOW_ADJUST is evidence the remote end consumed our upload,
    /// unlike enqueueing bytes into a local SSH or TCP buffer.
    pub(super) fn upload_progress(&self) {
        self.progress.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record(&mut self, bytes: usize) {
        self.record_at(bytes, Instant::now());
    }

    fn record_at(&mut self, bytes: usize, now: Instant) {
        if bytes == 0 {
            return;
        }
        self.progress.fetch_add(bytes as u64, Ordering::Relaxed);
        let elapsed = now.duration_since(self.since);
        self.sample += bytes as u64;
        if elapsed >= SLOW {
            self.target = INITIAL;
        } else if self.sample < u64::from(self.target) {
            return;
        } else if elapsed < FAST {
            self.target = (self.target * 2).min(MAX);
        }
        self.since = now;
        self.sample = 0;
    }

    pub(super) fn target(&self) -> u32 {
        // russh asks before delivering the triggering packet to data().
        // This only affects future grants, never credit already issued.
        if self.since.elapsed() >= SLOW {
            INITIAL
        } else {
            self.target
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_image_stays_bounded_and_fast_transfers_recover_the_full_window() {
        let mut window = ResponseWindow::default();
        let mut now = window.since;
        for _ in 0..144 {
            now += Duration::from_millis(400);
            window.record_at(8192, now);
            assert_eq!(window.target, INITIAL);
        }
        assert_eq!(window.progress.load(Ordering::Relaxed), 144 * 8192);
        for _ in 0..1024 {
            now += Duration::from_millis(1);
            window.record_at(8192, now);
            assert!(window.target <= MAX);
        }
        assert_eq!(window.target, MAX);
        window.record_at(1, now + Duration::from_secs(2));
        assert_eq!(window.target, INITIAL);
    }

    #[test]
    fn high_latency_fast_link_grows_without_counting_empty_packets_or_other_sessions() {
        let mut window = ResponseWindow::default();
        let other = ResponseWindow::default();
        let now = window.since;
        window.record_at(0, now);
        assert_eq!(window.progress.load(Ordering::Relaxed), 0);
        for i in 0..3 {
            window.record_at(8192, now + Duration::from_millis(i * 280));
        }
        assert_eq!(window.target, 2 * INITIAL);
        assert_eq!(other.progress.load(Ordering::Relaxed), 0);
        assert_eq!(other.target(), INITIAL);
    }
}
