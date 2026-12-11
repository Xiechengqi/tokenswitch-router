use super::*;
use crate::admin::upgrade_task::{UpgradeStatus, UpgradeTaskSnapshot};
use axum::{Router, body::Body, routing::get};
use bytes::Bytes;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn task() -> UpgradeHandle {
    UpgradeHandle::new(UpgradeTaskSnapshot::new("test", None), None, Arc::default())
}

fn candidate(handle: &UpgradeHandle) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("router-download-test-{}", handle.task_id))
}

#[test]
fn options_and_redirects_preserve_the_release_origin_and_prefix() {
    let defaults = UpgradeDownloadOptions::default().prepare().unwrap();
    assert_eq!(defaults.binary.as_str(), RELEASE_BINARY_URL);
    assert!(defaults.proxy_host.is_none() && defaults.rate.is_none());
    for prefix in ["https://sina.dev", "https://mirror.example:8443/cache///"] {
        let options = serde_json::from_value::<UpgradeDownloadOptions>(serde_json::json!({
            "githubProxyBaseUrl": prefix, "maxDownloadBytesPerSecond": 262144
        }))
        .unwrap()
        .prepare()
        .unwrap();
        assert_eq!(
            options.binary.as_str(),
            format!("{}/{RELEASE_BINARY_URL}", prefix.trim_end_matches('/'))
        );
        assert_eq!(options.rate.unwrap().get(), 262144);
    }
    for invalid in [
        "",
        "http://example.com",
        "https:///example.com",
        "https://@example.com",
        "https://a:b@example.com",
        "https://example.com/path?",
        "https://example.com/#",
        "https://example.com:0",
    ] {
        assert!(proxy_prefix(invalid).is_err(), "{invalid}");
    }
    assert!(proxy_prefix(&format!("https://mirror.test/{}", "镜".repeat(230))).is_err());
    for value in [0, 1 << 53] {
        assert!(
            UpgradeDownloadOptions {
                max_download_bytes_per_second: Some(value),
                ..Default::default()
            }
            .prepare()
            .is_err()
        );
    }
    assert!(
        serde_json::from_str::<UpgradeDownloadOptions>(r#"{"maxDownloadBytesPerSec":1024}"#)
            .is_err()
    );
    let start = Url::parse("https://mirror.example:8443/cache/asset").unwrap();
    for approved in [
        "https://mirror.example:8443/moved",
        "https://release-assets.githubusercontent.com/asset?sig=temporary",
    ] {
        assert!(allowed_redirect(&start, &Url::parse(approved).unwrap()));
    }
    for rejected in [
        "http://mirror.example:8443/cache",
        "https://another.example/file",
        "https://github.com:8443/x",
        "https://user@github.com/x",
    ] {
        assert!(!allowed_redirect(&start, &Url::parse(rejected).unwrap()));
    }
}

async fn local_download(app: Router) -> ReleaseDownload {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    ReleaseDownload {
        client: Client::builder().no_proxy().build().unwrap(),
        binary: Url::parse(&format!("http://{addr}/asset")).unwrap(),
        proxy_host: None,
        rate: None,
    }
}

#[tokio::test]
async fn local_chunked_download_finishes_with_two_log_lines_and_no_fake_percentage() {
    let app = Router::new().route(
        "/asset",
        get(|| async {
            Body::from_stream(futures_util::stream::iter([Ok::<_, std::io::Error>(
                Bytes::from_static(b"\x7fELFtest"),
            )]))
        }),
    );
    let download = local_download(app).await;
    let handle = task();
    let path = candidate(&handle);
    download.download(&path, &handle).await.unwrap();
    let snapshot = handle.snapshot().await;
    assert_eq!(snapshot.downloaded_bytes, 8);
    assert!(snapshot.total_bytes.is_none() && snapshot.progress.is_none());
    assert_eq!(snapshot.logs.len(), 2);
    assert!(snapshot.logs[0].message.contains("unlimited"));
    assert!(snapshot.logs[1].message.contains("download complete"));
    assert!(snapshot.logs[1].message.ends_with(" MB/s)"));
    assert_eq!(tokio::fs::read(&path).await.unwrap(), b"\x7fELFtest");
    tokio::fs::remove_file(path).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn five_minute_limited_transfer_advances_state_without_exhausting_timeout_or_logging_ticks() {
    let mut download = UpgradeDownloadOptions::default().prepare().unwrap();
    download.rate = NonZeroU64::new(1024);
    let mut binary = vec![0u8; 300 * 1024];
    binary[..4].copy_from_slice(b"\x7fELF");
    let total = binary.len() as u64;
    let response = Response::from(http::Response::new(reqwest::Body::from(binary)));
    let handle = task();
    let path = candidate(&handle);
    let started = Instant::now();
    let mut progress = DownloadProgress {
        total: Some(total),
        bytes: 0,
        last_tick: started,
    };
    download
        .transfer(response, &path, &handle, &mut progress, started)
        .await
        .unwrap();
    assert!(started.elapsed() >= Duration::from_secs(300));
    assert!(
        started.elapsed() < Duration::from_secs(310),
        "elapsed {:?}",
        started.elapsed()
    );
    let state = handle.snapshot().await;
    assert!(state.revision >= 250 && state.last_seq == 0);
    assert_eq!(progress.bytes, total);
    tokio::fs::remove_file(path).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn network_stalls_time_out_and_interrupts_wake_the_rate_limiter() {
    let download = UpgradeDownloadOptions::default().prepare().unwrap();
    let stream = futures_util::stream::pending::<Result<Bytes, std::io::Error>>();
    let response = Response::from(http::Response::new(reqwest::Body::wrap_stream(stream)));
    let handle = task();
    let path = candidate(&handle);
    let started = Instant::now();
    let mut progress = DownloadProgress {
        total: None,
        bytes: 0,
        last_tick: started,
    };
    let failure = download
        .transfer(response, &path, &handle, &mut progress, started)
        .await
        .unwrap_err();
    assert!(failure.to_string().contains("timed out"));
    assert_eq!(started.elapsed(), NETWORK_IDLE_TIMEOUT);
    tokio::fs::remove_file(path).await.unwrap();
    let token = CancellationToken::new();
    let stop = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(5)).await;
        stop.cancel();
    });
    let started = Instant::now();
    assert!(
        Pacer::new(NonZeroU64::new(1))
            .wait(Duration::from_secs(1), &token, false)
            .await
            .is_err()
    );
    assert!(started.elapsed() < Duration::from_millis(10));
}

#[tokio::test(start_paused = true)]
async fn a_link_already_at_256_kib_per_second_gets_the_full_transfer_budget() {
    let stream = async_stream::stream! {
        let chunk = Bytes::from(vec![0; 256 * 1024]);
        for _ in 0..240 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            yield Ok::<_, std::io::Error>(chunk.clone());
        }
    };
    let response = Response::from(http::Response::new(reqwest::Body::wrap_stream(stream)));
    let mut body = DownloadBody::new(response, NonZeroU64::new(256 * 1024), Instant::now(), None);
    let cancel = CancellationToken::new();
    let mut transferred = 0;
    while let Some(part) = body.next(&cancel).await.unwrap() {
        transferred += part.len();
    }
    assert_eq!(transferred, 240 * 256 * 1024);
}

#[tokio::test]
async fn cancellation_during_a_limited_download_preserves_the_last_bytes_and_never_completes() {
    let app = Router::new().route(
        "/asset",
        get(|| async {
            let mut data = vec![0u8; 4096];
            data[..4].copy_from_slice(b"\x7fELF");
            data
        }),
    );
    let mut download = local_download(app).await;
    download.rate = NonZeroU64::new(1024);
    let handle = task();
    let path = candidate(&handle);
    let worker = {
        let path = path.clone();
        let handle = handle.clone();
        tokio::spawn(async move { download.download(&path, &handle).await })
    };
    timeout(Duration::from_secs(2), async {
        while tokio::fs::metadata(&path)
            .await
            .map(|m| m.len())
            .unwrap_or(0)
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    handle.cancel().await.unwrap();
    assert!(
        timeout(Duration::from_secs(1), worker)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    let state = handle.snapshot().await;
    assert!(state.downloaded_bytes > 0 && state.downloaded_bytes < 4096);
    assert!(
        state
            .logs
            .iter()
            .any(|log| log.message.ends_with("speed limit 0.001024 MB/s"))
    );
    assert_eq!(
        state.downloaded_bytes,
        tokio::fs::metadata(&path).await.unwrap().len()
    );
    assert!(
        !state
            .logs
            .iter()
            .any(|log| log.message.contains("download complete"))
    );
    tokio::fs::remove_file(path).await.unwrap();
}

#[tokio::test]
async fn partial_binary_and_wrong_size_fail_before_a_successful_transfer() {
    let download = UpgradeDownloadOptions::default().prepare().unwrap();
    for (bytes, length) in [
        (b"\x7fELF123".as_slice(), 9),
        (b"\x7fELF123".as_slice(), 5),
        (&[][..], 0),
    ] {
        let handle = task();
        let path = candidate(&handle);
        let started = Instant::now();
        let response = Response::from(http::Response::new(reqwest::Body::from(bytes)));
        let mut progress = DownloadProgress {
            bytes: 0,
            total: Some(length),
            last_tick: started,
        };
        assert!(
            download
                .transfer(response, &path, &handle, &mut progress, started)
                .await
                .is_err()
        );
        tokio::fs::remove_file(path).await.unwrap();
    }
}

#[tokio::test]
async fn invalid_proof_stops_before_fetching_a_candidate() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new()
        .route(
            "/asset.sigstore.json",
            get(|| async { "<html>mirror</html>" }),
        )
        .route(
            "/asset",
            get(move || async move {
                count.fetch_add(1, Ordering::Relaxed);
                "unexpected"
            }),
        );
    let mut download = local_download(app).await;
    download.proxy_host = Some("mirror.example".into());
    let handle = task();
    let path = candidate(&handle);
    let error = download.download(&path, &handle).await.err().unwrap();
    assert!(error.to_string().contains("release proof"));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(
        handle.snapshot().await.logs[0]
            .message
            .contains("mirror.example")
    );
    assert!(!path.exists());
}

#[tokio::test]
async fn damaged_download_never_logs_completion_and_records_its_partial_bytes() {
    let app = Router::new().route("/asset", get(|| async { "<html>not a release</html>" }));
    let download = local_download(app).await;
    let handle = task();
    let path = candidate(&handle);
    let failure = download.download(&path, &handle).await.err().unwrap();
    handle
        .finish(
            UpgradeStatus::Failed,
            Some(failure.to_string()),
            &failure.to_string(),
        )
        .await;
    let state = handle.snapshot().await;
    assert!(
        state
            .logs
            .last()
            .unwrap()
            .message
            .contains("0 bytes downloaded")
    );
    assert!(
        !state
            .logs
            .iter()
            .any(|log| log.message.contains("download complete"))
    );
    tokio::fs::remove_file(path).await.unwrap();
    let proof = VerifiedRelease {
        size: 4,
        sha256: "a".repeat(64),
    };
    assert!(proof.check_digest(&"a".repeat(64)).is_ok());
    assert!(proof.check_digest(&"b".repeat(64)).is_err());
}
