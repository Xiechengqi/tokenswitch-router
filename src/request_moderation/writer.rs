//! Separate bounded queues keep observations and feedback out of block admission capacity.
use super::{AppStore, Metrics, ModerationRuntime, NewEvent, store};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

const BATCH: usize = 32;
type ReceiverSet = (
    mpsc::Receiver<Queued>,
    mpsc::Receiver<Queued>,
    mpsc::Receiver<super::feedback::Record>,
);
struct Queued {
    event: NewEvent,
    at: Instant,
}

pub(super) struct EventWriter {
    blocks: mpsc::Sender<Queued>,
    observations: mpsc::Sender<Queued>,
    feedback: mpsc::Sender<super::feedback::Record>,
    receivers: Mutex<Option<ReceiverSet>>,
    dropped: AtomicU64,
    retries: AtomicU64,
    last_wait: AtomicU64,
}
impl EventWriter {
    pub fn new() -> Self {
        let (blocks, high) = mpsc::channel(256);
        let (observations, low) = mpsc::channel(128);
        let (feedback, facts) = mpsc::channel(256);
        Self {
            blocks,
            observations,
            feedback,
            receivers: Mutex::new(Some((high, low, facts))),
            dropped: AtomicU64::new(0),
            retries: AtomicU64::new(0),
            last_wait: AtomicU64::new(0),
        }
    }
    pub async fn enqueue(&self, event: NewEvent, metrics: &Metrics) {
        let item = Queued {
            event,
            at: Instant::now(),
        };
        if item.event.blocked {
            if !matches!(
                tokio::time::timeout(Duration::from_millis(100), self.blocks.send(item)).await,
                Ok(Ok(()))
            ) {
                Metrics::bump(&metrics.event_write_failures);
                tracing::warn!("moderation block queue full or closed");
            }
        } else if self.observations.try_send(item).is_err() {
            Metrics::bump(&self.dropped);
        }
    }
    pub fn feedback(&self, item: super::feedback::Record) {
        if self.feedback.try_send(item).is_err() {
            Metrics::bump(&self.dropped);
        }
    }
    pub fn status(&self) -> Value {
        json!({"feedback":self.feedback.max_capacity()-self.feedback.capacity(),"blocks":self.blocks.max_capacity()-self.blocks.capacity(),
            "observations":self.observations.max_capacity()-self.observations.capacity(),
            "dropped":self.dropped.load(Ordering::Relaxed),"retries":self.retries.load(Ordering::Relaxed),
            "lastWaitMs":self.last_wait.load(Ordering::Relaxed)})
    }
}

pub async fn run_writer(
    runtime: Arc<ModerationRuntime>,
    store: AppStore,
    mut shutdown: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let writer = &runtime.writer;
    let (mut high, mut low, mut facts) = writer
        .receivers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .expect("one moderation writer");
    let mut draining = false;
    loop {
        let first = tokio::select! {
            biased;
            _=shutdown.changed(), if !draining=>{
                high.close(); low.close(); facts.close(); draining=true; continue;
            }
            Some(item)=high.recv()=>item,
            Some(item)=facts.recv()=>{
                {
                    let conn=store.conn.lock().await;
                    if let Err(error)=super::feedback::write(&conn,&item) {
                        Metrics::bump(&runtime.metrics.event_write_failures);
                        tracing::warn!(%error,"moderation feedback write failed");
                    }
                }
                // A sustained burst of feedback must not starve observations.
                let Ok(next) = high.try_recv().or_else(|_| low.try_recv()) else {
                    continue;
                };
                next
            }
            Some(item)=low.recv()=>item,
            else=>break,
        };
        writer
            .last_wait
            .store(first.at.elapsed().as_millis() as u64, Ordering::Relaxed);
        let mut batch = vec![first.event];
        while batch.len() < BATCH {
            let Ok(item) = high.try_recv().or_else(|_| low.try_recv()) else {
                break;
            };
            batch.push(item.event);
        }
        for attempt in 0..3 {
            let result = {
                let conn = store.conn.lock().await;
                store::record_batch(&conn, &batch)
            };
            match result {
                Ok(capped) => {
                    runtime
                        .metrics
                        .events_capped
                        .fetch_add(capped as u64, Ordering::Relaxed);
                    break;
                }
                Err(error) if attempt == 2 => {
                    tracing::warn!(%error, count=batch.len(),"moderation write batch failed");
                    // Isolate a malformed event. Repeating a successful write
                    // is harmless because the ingress id is unique.
                    for event in &batch {
                        let conn = store.conn.lock().await;
                        match store::record_batch(&conn, std::slice::from_ref(event)) {
                            Ok(n) => {
                                runtime
                                    .metrics
                                    .events_capped
                                    .fetch_add(n as u64, Ordering::Relaxed);
                            }
                            Err(_) => Metrics::bump(&runtime.metrics.event_write_failures),
                        }
                    }
                }
                Err(_) => {
                    Metrics::bump(&writer.retries);
                    tokio::time::sleep(Duration::from_millis(25 << attempt)).await;
                }
            }
        }
    }
    runtime.flush(&store).await;
    Ok(())
}
