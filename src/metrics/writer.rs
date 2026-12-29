//! Durable reports live in the business outbox. Proxy observations are best effort
//! and bounded so an unavailable metrics database cannot exhaust Router memory.
use super::{
    AppStore, MetricsRegistry,
    models::{LlmRequestMetric, ProjectionStatus},
};
use crate::error::AppError;
use crate::store::metrics_projection::PAGE;
use std::{collections::VecDeque, sync::Mutex, time::Duration};
use tokio::sync::Notify;

#[derive(Debug, Default)]
pub(super) struct Writer {
    queue: Mutex<VecDeque<LlmRequestMetric>>,
    status: Mutex<ProjectionStatus>,
    pub wake: Notify,
}

impl Writer {
    pub fn push(&self, metric: LlmRequestMetric) {
        let mut queue = self.queue.lock().unwrap();
        if queue.len() >= 2048 {
            self.status.lock().unwrap().proxy_dropped += 1;
            return;
        }
        queue.push_back(metric);
        self.wake.notify_one();
    }
    pub fn status(&self) -> ProjectionStatus {
        let proxy_queue = self.queue.lock().unwrap().len();
        ProjectionStatus {
            proxy_queue,
            ..self.status.lock().unwrap().clone()
        }
    }
}

impl MetricsRegistry {
    /// Never hold a business connection across a metrics write. On ambiguous
    /// commit or failed acknowledgement the next pass is safe to replay.
    pub(crate) async fn project_once(
        &self,
        app_store: &AppStore,
        cursors: &mut Option<[i64; 2]>,
    ) -> Result<bool, AppError> {
        let current = match *cursors {
            Some(c) => c,
            None => self.store.projection_cursors().await?,
        };
        let mut page = app_store.metric_page(current).await?;
        let more = page.depth > PAGE as u64;
        {
            let mut status = self.writer.status.lock().unwrap();
            status.pending = page.depth;
            status.oldest_pending_at = page.oldest;
            status.backfilling = current != [0, 0];
        }
        let count = {
            let queue = self.writer.queue.lock().unwrap();
            let n = queue.len().min(PAGE);
            page.metrics.extend(queue.iter().take(n).cloned());
            n
        };
        let wrote = !page.metrics.is_empty();
        let next = if wrote || page.cursors != current {
            self.store.write_batch(page.metrics, page.cursors).await?
        } else {
            current
        };
        *cursors = Some(next);
        let more_proxy = {
            let mut queue = self.writer.queue.lock().unwrap();
            queue.drain(..count);
            !queue.is_empty()
        };
        app_store.ack_metric_page(&page.sequences).await?;
        let mut status = self.writer.status.lock().unwrap();
        status.pending = page.depth.saturating_sub(page.sequences.len() as u64);
        if status.pending == 0 {
            status.oldest_pending_at = None;
        }
        status.backfilling = next != [0, 0];
        status.last_success_at = Some(chrono::Utc::now().timestamp());
        if wrote {
            status.last_write_at = status.last_success_at;
        }
        status.consecutive_failures = 0;
        Ok(more || more_proxy || status.backfilling)
    }

    // The normal writer has stopped. Only its in-memory proxy rows need
    // flushing here. Unacknowledged business outbox pages survive a restart.
    pub(crate) async fn flush_requests(&self, store: &AppStore) {
        let mut cursors = None;
        while self.writer.status().proxy_queue > 0 {
            if let Err(error) = self.project_once(store, &mut cursors).await {
                tracing::warn!(%error, "final request metrics write failed");
                break;
            }
        }
    }

    pub async fn run_writer(&self, app_store: &AppStore) {
        if !self.enabled {
            return;
        }
        let mut cursors = None;
        loop {
            match self.project_once(app_store, &mut cursors).await {
                Ok(true) => tokio::time::sleep(Duration::from_millis(10)).await,
                Ok(false) => {
                    let _ =
                        tokio::time::timeout(Duration::from_secs(2), self.writer.wake.notified())
                            .await;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(err) => {
                    self.record_db_error();
                    let failures = {
                        let mut status = self.writer.status.lock().unwrap();
                        status.failures += 1;
                        status.consecutive_failures += 1;
                        status.consecutive_failures
                    };
                    tracing::warn!(%err,failures,"metrics projection will retry");
                    tokio::time::sleep(Duration::from_millis(250 << failures.min(6))).await;
                }
            }
        }
    }
}
