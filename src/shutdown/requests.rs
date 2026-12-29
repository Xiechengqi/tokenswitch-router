//! Scope follows Hyper's HTTP/1 request or HTTP/2 stream. The same ticket
//! follows a response pump past the last byte and into its settlement work.
use super::*;
use futures_util::future::BoxFuture;
use tokio_util::task::task_tracker::TaskTrackerToken;

#[derive(Clone)]
pub(crate) struct Connection {
    pub drain: Arc<Drain>,
    pub(super) answers: TaskTracker,
}

pub(crate) struct Request {
    connection: Connection,
    answer: OnceLock<(TaskTrackerToken, TaskTrackerToken)>,
}

tokio::task_local! {
    static CURRENT: Arc<Request>;
}

// Handlers can refine the classification after path rewriting. Internal
// retries, dispatches and billing work all belong to the same answer.
pub(crate) fn mark_inference() {
    let _ = CURRENT.try_with(|request| request.mark());
}

impl Request {
    pub fn is_inference(&self) -> bool {
        self.answer.get().is_some()
    }

    pub fn mark(&self) {
        self.answer.get_or_init(|| {
            (
                self.connection.drain.answers.token(),
                self.connection.answers.token(),
            )
        });
    }

    pub fn scope<'a, F>(self: &Arc<Self>, future: F) -> BoxFuture<'a, F::Output>
    where
        F: Future + Send + 'a,
    {
        Box::pin(CURRENT.scope(self.clone(), future))
    }
}

impl Connection {
    pub fn request(&self) -> Arc<Request> {
        Arc::new(Request {
            connection: self.clone(),
            answer: OnceLock::new(),
        })
    }

    // One stream per executor task, even on a multiplexed connection.
    pub fn stream<'a, F>(&self, future: F) -> BoxFuture<'a, Option<F::Output>>
    where
        F: Future + Send + 'a,
    {
        let request = self.request();
        let drain = self.drain.clone();
        Box::pin(async move {
            drain
                .limit(request.scope(future), || request.is_inference())
                .await
        })
    }

    pub fn run<'a, F>(&self, future: F) -> BoxFuture<'a, Option<F::Output>>
    where
        F: Future + Send + 'a,
    {
        let conn = self.clone();
        Box::pin(async move { conn.drain.limit(future, || !conn.answers.is_empty()).await })
    }
}

pub(crate) fn spawn(future: impl Future<Output = ()> + Send + 'static) {
    let request = CURRENT.try_with(Arc::clone).ok();
    let task: BoxFuture<'static, ()> = Box::pin(future);
    if let Some(request) = request.filter(|r| r.is_inference()) {
        tokio::spawn(async move {
            let drain = &request.connection.drain;
            drain.limit(request.scope(task), || true).await;
        });
    } else {
        tokio::spawn(task);
    }
}
