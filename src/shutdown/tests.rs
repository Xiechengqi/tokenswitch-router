use super::*;
use axum::response::{IntoResponse, Sse};
use futures_util::{FutureExt, stream};
use tokio::time::{Duration, Instant};

async fn check_feed(feed: Feed, expected: &[u8]) {
    let drain = Drain::default();
    let open = || {
        let input =
            stream::iter([Ok(Event::default().event("ready").data("{}"))]).chain(stream::pending());
        Sse::new(drain.events(feed, input))
            .into_response()
            .into_body()
            .into_data_stream()
    };
    let mut current = open();
    assert!(current.next().await.unwrap().is_ok());
    assert!(current.next().now_or_never().is_none());
    let start = Instant::now();
    drain.begin();
    for mut stream in [current, open()] {
        if !expected.is_empty() {
            assert_eq!(stream.next().await.unwrap().unwrap().as_ref(), expected);
        }
        assert!(stream.next().await.is_none());
    }
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn share_edits_end_with_restart_including_late_subscribers() {
    check_feed(Feed::ShareEdits, b"event: restarting\ndata: {}\n\n").await;
}

#[tokio::test(start_paused = true)]
async fn chat_ends_on_stop() {
    check_feed(Feed::Chat, b"").await;
}

#[tokio::test(start_paused = true)]
async fn log_tail_ends_on_stop() {
    check_feed(Feed::LogTail, b"").await;
}

#[tokio::test(start_paused = true)]
async fn upgrade_log_ends_on_stop() {
    check_feed(Feed::Upgrade, b"").await;
}

use std::sync::Arc;
use tokio::time::sleep;

#[tokio::test(start_paused = true)]
async fn idle_and_live_feeds_do_not_spend_the_ordinary_budget() {
    let drain = Arc::new(Drain::default());
    let connection = drain.connection();
    let streams = [Feed::Chat, Feed::ShareEdits, Feed::LogTail, Feed::Upgrade]
        .map(|feed| drain.events(feed, stream::pending()));
    let start = Instant::now();
    drain.begin();
    connection
        .run(async {
            drain.stop.cancelled().await;
            for mut stream in streams {
                while let Some(event) = stream.next().await {
                    let _ = event.unwrap();
                }
            }
        })
        .await;
    drain.wait().await;
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(drain.summary(), (0, false));
}

#[tokio::test(start_paused = true)]
async fn multiplexed_stuck_download_does_not_cut_an_answer_short() {
    let drain = Arc::new(Drain::default());
    let connection = drain.connection();
    let start = Instant::now();
    let answer = connection.stream(async {
        mark_inference();
        let body = axum::body::Body::from_stream(async_stream::stream! {
            yield Ok::<_, Infallible>("begin");
            sleep(Duration::from_secs(10)).await;
            yield Ok("end");
        });
        axum::body::to_bytes(body, 100).await.unwrap()
    });
    let download = connection.stream(std::future::pending::<()>());
    let (body, (), ()) = tokio::join!(biased;
        answer,
        async {
            assert!(download.await.is_none());
            assert_eq!(start.elapsed(), Duration::from_secs(3));
        },
        async { drain.begin() },
    );
    assert_eq!(body.unwrap(), "beginend");
    assert_eq!(start.elapsed(), Duration::from_secs(10));
    assert_eq!(drain.summary(), (1, true));
}

#[tokio::test(start_paused = true)]
async fn hung_inference_is_cut_at_the_shared_deadline() {
    let drain = Arc::new(Drain::default());
    let connection = drain.connection();
    let start = Instant::now();
    let result = connection
        .stream(async {
            mark_inference();
            mark_inference(); // internal dispatches do not count twice
            drain.begin();
            std::future::pending::<()>().await;
        })
        .await;
    assert!(result.is_none());
    assert_eq!(start.elapsed(), Duration::from_secs(30));
    assert_eq!(drain.summary(), (1, true));
}

#[tokio::test(start_paused = true)]
async fn settlement_can_outlive_the_response_body() {
    let drain = Arc::new(Drain::default());
    let connection = drain.connection();
    let start = Instant::now();
    let (tx, rx) = tokio::sync::oneshot::channel();
    connection
        .stream(async {
            mark_inference();
            spawn(async move {
                sleep(Duration::from_secs(5)).await;
                tx.send(1).unwrap();
            });
        })
        .await
        .unwrap();
    drain.begin();
    drain.wait().await;
    assert_eq!(rx.now_or_never().unwrap().unwrap(), 1);
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    assert_eq!(drain.summary(), (1, false));
}

#[test]
fn inference_excludes_counts_and_catalogs() {
    use crate::proxy::is_inference;
    use http::Method;
    for path in [
        "/v1/responses",
        "/v1/messages",
        "/v1/chat/completions",
        "/v1beta/models/g:streamGenerateContent",
        "/v1/embeddings",
    ] {
        assert!(is_inference(&Method::POST, path), "{path}");
    }
    for path in [
        "/v1/messages/count_tokens",
        "/v1/responses/input_tokens",
        "/v1beta/models/g:countTokens",
        "/v1beta/models",
        "/web-api/terminal",
    ] {
        assert!(!is_inference(&Method::POST, path), "{path}");
    }
    assert!(!is_inference(&Method::GET, "/v1/models"));
}

#[tokio::test(start_paused = true)]
async fn ssh_and_writers_stay_available_then_stop_together() {
    let drain = Drain::default();
    let (tx, _) = tokio::sync::watch::channel(false);
    let make_task = |seconds| {
        let mut rx = tx.subscribe();
        tokio::spawn(async move {
            rx.changed().await.unwrap();
            sleep(Duration::from_secs(seconds)).await;
            Ok(())
        })
    };
    let tasks = vec![("ssh", make_task(4)), ("writer", make_task(5))];
    let start = Instant::now();
    drain.begin();
    sleep(Duration::from_secs(30)).await;
    assert!(!*tx.borrow());
    drain.stop_services(&tx, tasks).await.unwrap();
    assert_eq!(start.elapsed(), Duration::from_secs(35));
}

#[tokio::test(start_paused = true)]
async fn stalled_services_leave_time_for_the_last_database_sync_and_log_worker() {
    let drain = Drain::default();
    let (tx, _) = tokio::sync::watch::channel(false);
    let start = Instant::now();
    drain.begin();
    sleep(Duration::from_secs(30)).await;
    let tasks = vec![
        ("writer", tokio::spawn(std::future::pending())),
        ("ssh", tokio::spawn(std::future::pending())),
    ];
    drain.stop_services(&tx, tasks).await.unwrap();
    assert_eq!(start.elapsed(), Duration::from_secs(37));
    assert_eq!(
        drain.flush_deadline() - Instant::now(),
        Duration::from_secs(5)
    );
    assert!(
        drain.flush_deadline() + Duration::from_secs(2) + RUNTIME_GRACE
            < start + Duration::from_secs(45)
    );
}
