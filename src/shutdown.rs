//! One signal for admission, HTTP and upgraded requests. Tunnels and
//! background workers stay available until this phase has drained.
mod requests;
mod services;
pub(crate) use requests::{Connection, Request, mark_inference, spawn};
pub(crate) use services::RUNTIME_GRACE;

use std::convert::Infallible;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::time::{Instant, sleep_until};
use tokio_util::task::TaskTracker;

use axum::response::sse::Event;
use futures_util::{Stream, StreamExt, stream::BoxStream};
use tokio_util::sync::CancellationToken;

const ORDINARY: Duration = Duration::from_secs(3);
const INFERENCE: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
pub(crate) struct Drain {
    pub stop: CancellationToken,
    started: OnceLock<(Instant, usize)>,
    answers: TaskTracker,
    pub upgrades: TaskTracker,
    cut: AtomicBool,
}

#[derive(Clone, Copy)]
pub(crate) enum Feed {
    ShareEdits,
    Chat,
    Upgrade,
    LogTail,
}

impl Drain {
    pub fn begin(&self) {
        self.started
            .get_or_init(|| (Instant::now(), self.answers.len()));
        self.stop.cancel();
    }

    pub fn connection(self: &Arc<Self>) -> Connection {
        Connection {
            drain: self.clone(),
            answers: TaskTracker::new(),
        }
    }

    pub fn summary(&self) -> (usize, bool) {
        (
            self.started.get().unwrap().1,
            self.cut.load(Ordering::Relaxed),
        )
    }

    pub fn deadline(&self) -> Instant {
        self.started.get().unwrap().0 + INFERENCE
    }

    // Always measure both deadlines from the original signal. A stream
    // promoted to inference while waiting still has the full 30 seconds.
    async fn limit<F: Future>(&self, future: F, inference: impl Fn() -> bool) -> Option<F::Output> {
        let cutoff = async {
            self.stop.cancelled().await;
            sleep_until(self.started.get().unwrap().0 + ORDINARY).await;
            if inference() {
                sleep_until(self.deadline()).await;
            }
        };
        tokio::select! {
            biased;
            result = future => Some(result),
            () = cutoff => {
                self.cut.store(true, Ordering::Relaxed);
                None
            }
        }
    }

    pub async fn wait(&self) {
        // HTTP has stopped accepting upgrades. Existing sessions can still
        // own a pump after the last frame, so join them before its ticket.
        self.upgrades.close();
        self.limit(self.upgrades.wait(), || true).await;
        self.answers.close();
        self.limit(self.answers.wait(), || true).await;
    }

    // Cover the whole poll, including a blocked snapshot, file read or DB lock.
    pub fn events(
        &self,
        feed: Feed,
        input: impl Stream<Item = Result<Event, Infallible>> + Send + 'static,
    ) -> BoxStream<'static, Result<Event, Infallible>> {
        let stop = self.stop.clone();
        Box::pin(async_stream::stream! {
            let mut input = Box::pin(input);
            loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => {
                        if matches!(feed, Feed::ShareEdits) {
                            yield Ok(Event::default().event("restarting").data("{}"));
                        }
                        break;
                    }
                    item = input.next() => match item {
                        Some(event) => yield event,
                        None => break,
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests;
