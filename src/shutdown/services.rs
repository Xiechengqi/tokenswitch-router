use super::*;
use crate::{AppStore, MetricsRegistry, combine_service_results, service_task_result, share_daily};
use anyhow::Result;
use futures_util::future::BoxFuture;
use tokio::{sync::watch, task::JoinHandle, time::timeout_at};

// systemd allows 45s. Leave 5s for final writes even after 30s of HTTP
// and 7s of services, then 2s for the log worker and a bounded runtime exit.
const SERVICES: Duration = Duration::from_secs(7);
const FLUSH: Duration = Duration::from_secs(5);
pub(crate) const RUNTIME_GRACE: Duration = Duration::from_millis(500);
type Task = JoinHandle<Result<()>>;

impl Drain {
    pub fn elapsed(&self) -> Duration {
        self.started.get().unwrap().0.elapsed()
    }

    pub fn stop_http(&self, task: Option<Task>) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            if let Some(mut task) = task {
                match timeout_at(self.deadline(), &mut task).await {
                    Ok(result) => return service_task_result("http", result),
                    Err(_) => {
                        self.cut.store(true, Ordering::Relaxed);
                        task.abort();
                        tracing::warn!("HTTP shutdown deadline reached");
                    }
                }
            }
            // Even an unexpected listener exit can leave upgrades running.
            self.wait().await;
            Ok(())
        })
    }

    pub fn stop_services<'a>(
        &'a self,
        stop: &'a watch::Sender<bool>,
        tasks: Vec<(&'static str, Task)>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let deadline = (Instant::now() + SERVICES).min(self.deadline() + SERVICES);
            // All handles are already running. One broadcast starts SSH
            // shutdown and every background drain before the first join.
            stop.send_replace(true);
            let mut result = Ok(());
            for (service, mut task) in tasks {
                match timeout_at(deadline, &mut task).await {
                    Ok(joined) => {
                        let stopped = service_task_result(service, joined);
                        result = if result.is_ok() {
                            stopped
                        } else {
                            combine_service_results(result, stopped)
                        };
                    }
                    Err(_) => {
                        tracing::warn!(service, "service shutdown deadline reached");
                        task.abort();
                    }
                }
            }
            result
        })
    }

    pub(super) fn flush_deadline(&self) -> Instant {
        self.deadline() + SERVICES + FLUSH
    }

    pub fn flush(
        &self,
        store: AppStore,
        metrics: Arc<MetricsRegistry>,
        sync: bool,
    ) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            // The database adapter can block while a remote sync is in
            // flight. Keep the deadline on a different task.
            let mut writes = tokio::spawn(Box::pin(async move {
                {
                    let c = store.conn.lock().await;
                    let ts = chrono::Utc::now().timestamp_millis();
                    share_daily::concurrency::flush(&c, ts);
                    share_daily::service_counts::flush(&c, ts);
                }
                if tokio::time::timeout(
                    Duration::from_secs(1),
                    Box::pin(metrics.flush_requests(&store)),
                )
                .await
                .is_err()
                {
                    tracing::warn!("final metrics write timed out");
                }
                if sync && let Err(error) = store.sync_database() {
                    tracing::warn!(%error, "final Turso Embedded Replica sync failed");
                }
                // Only use time left after the existing writes and sync. The
                // outer flush deadline still bounds the entire sequence.
                match tokio::time::timeout(
                    Duration::from_secs(1),
                    Box::pin(metrics.flush_gateway_requests(&store)),
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(%error, "final gateway request write failed"),
                    Err(_) => tracing::warn!("final gateway request write timed out"),
                }
            }));
            match timeout_at(self.flush_deadline(), &mut writes).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(%error, "final database writes failed"),
                Err(_) => {
                    writes.abort();
                    tracing::warn!("final database write deadline reached");
                }
            }
        })
    }
}
