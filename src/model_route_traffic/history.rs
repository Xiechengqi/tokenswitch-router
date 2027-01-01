//! The live log's existing lock owns the queue. The writer takes ownership
//! before doing any work, including looking up names and serializing events.
use super::{Arc, ModelRouteTraffic, ModelRouteTrafficEvent, VecDeque};

const CAPACITY: usize = 4096;
const BATCH: usize = 500;

#[derive(Debug)]
pub(crate) struct Pending {
    pub user: String,
    pub event: ModelRouteTrafficEvent,
}

#[derive(Default, Debug)]
pub(super) struct Queue {
    items: VecDeque<Pending>,
    dropped: u64,
    failing: bool,
}

impl Queue {
    pub(super) fn push(&mut self, user: &str, event: &ModelRouteTrafficEvent) {
        if self.items.len() == CAPACITY {
            self.items.pop_front();
            self.dropped += 1;
        }
        self.items.push_back(Pending {
            user: user.into(),
            event: event.clone(),
        });
    }

    pub(super) fn status(&self) -> &'static str {
        if self.failing { "failing" } else { "on" }
    }
}

impl ModelRouteTraffic {
    pub(crate) fn take_history(self: &Arc<Self>) -> Option<Batch> {
        let mut state = self.lock();
        let queue = state.history.as_mut()?;
        let count = BATCH.min(queue.items.len());
        (count > 0).then(|| Batch {
            owner: self.clone(),
            items: queue.items.drain(..count).collect(),
        })
    }

    pub(crate) fn history_drops(&self) -> u64 {
        self.lock().history.as_ref().map_or(0, |q| q.dropped)
    }

    pub(crate) fn clear_history(&self) {
        let old = self.lock().history.as_mut().map(|q| {
            q.failing = false;
            std::mem::take(&mut q.items)
        });
        drop(old);
    }
}

/// Stays with the blocking write through COMMIT, even if its waiter goes away.
/// Dropping an uncommitted batch restores the oldest surviving items first.
pub(crate) struct Batch {
    owner: Arc<ModelRouteTraffic>,
    pub items: Vec<Pending>,
}

impl Batch {
    pub(crate) fn instance(&self) -> &str {
        &self.owner.instance_id
    }

    pub(crate) fn committed(mut self) {
        self.items.clear();
        self.owner.lock().history.as_mut().unwrap().failing = false;
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        if self.items.is_empty() {
            return;
        }
        let mut state = self.owner.lock();
        let queue = state.history.as_mut().unwrap();
        queue.failing = true;
        let skip = (self.items.len() + queue.items.len()).saturating_sub(CAPACITY);
        queue.dropped += skip as u64;
        for item in self.items.drain(skip..).rev() {
            queue.items.push_front(item);
        }
    }
}
