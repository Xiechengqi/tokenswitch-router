use super::*;
use crate::federation::tests::{TIME, node, verify};
use std::sync::atomic::AtomicUsize;

fn response(body: impl Into<String>) -> reqwest::Response {
    axum::http::Response::new(body.into()).into()
}

#[tokio::test]
async fn only_numeric_stock_leaves_the_guide() {
    let body = json!({
        "name": "spoof", "origin":"https://wrong.example.org",
        "token":{"open":true,"models":2,"lowestPpm":100_000,"trial":"text"},
        "share":{"open":true,"offers":3,"from30":2520,"items":["x".repeat(40*1024)]},
        "client":{"available":5,"fromCents":0,"approval":true},
        "families":[{"tokenPpm":10}]
    })
    .to_string();
    assert!(transport::json::<Value>(response(&body)).await.is_err());
    let stock = read_guide(response(body)).await.unwrap();
    assert_eq!(stock.token, Some(json!({"models":2,"lowestPpm":100_000})));
    assert_eq!(stock.share, Some(json!({"offers":3,"from30":2520})));
    assert_eq!(stock.client, Some(json!({"available":5,"fromCents":0})));
    assert!(read_guide(response("<html>legacy</html>")).await.is_err());
    let missing = axum::http::Response::builder()
        .status(404)
        .body(r#"{"token":{}}"#)
        .unwrap();
    assert!(read_guide(missing.into()).await.is_err());
    let huge = json!({"client":{"available":1,"fromCents":0},"items":["x".repeat(GUIDE_LIMIT)]});
    assert!(read_guide(response(huge.to_string())).await.is_err());
}

#[tokio::test]
async fn stock_without_a_price_still_counts() {
    let body =
        r#"{"token":{"open":true,"models":2,"lowestPpm":null},"share":{"open":true,"offers":3}}"#;
    let stock = read_guide(response(body)).await.unwrap();
    assert_eq!(stock.token, Some(json!({"models":2,"lowestPpm":null})));
    assert_eq!(stock.share, Some(json!({"offers":3,"from30":null})));
    assert_eq!(stock.client, None);
}

#[tokio::test]
async fn closed_malformed_or_out_of_range_items_do_not_affect_valid_markets() {
    let guide = json!({
        "token":{"open":true,"models":1,"lowestPpm":1},
        "share":{"open":true,"offers":1,"from30":100},
        "client":{"available":1_000_000,"fromCents":0}
    });
    for (market, key, invalid) in [
        ("token", "open", json!(false)),
        ("share", "open", json!(false)),
        ("token", "models", json!(1_000_001)),
        ("share", "offers", json!(-1)),
        ("client", "available", json!(0)),
        ("client", "available", json!("1")),
        ("token", "lowestPpm", json!(0)),
        ("token", "lowestPpm", json!(100_000_001)),
        ("share", "from30", json!(0.5)),
        ("share", "from30", json!(i64::MAX)),
        ("client", "fromCents", json!(-1)),
        ("client", "fromCents", json!(u64::MAX)),
    ] {
        let mut body = guide.clone();
        body[market][key] = invalid;
        let s = read_guide(response(body.to_string())).await.unwrap();
        assert_eq!(s.token.is_none(), market == "token", "{key}");
        assert_eq!(s.share.is_none(), market == "share", "{key}");
        assert_eq!(s.client.is_none(), market == "client", "{key}");
    }
}

fn in_stock() -> Stock {
    Stock {
        client: Some(json!({"available":5,"fromCents":0})),
        ..Stock::default()
    }
}

async fn request(f: &Arc<Federation>, at: i64, count: &Arc<AtomicUsize>, ok: bool) -> Value {
    let count = count.clone();
    f.market_snapshot(
        move || at,
        move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            async move {
                ensure!(ok, "offline");
                Ok(in_stock())
            }
        },
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn demand_only_single_flight_and_live_directory() {
    let f = node("local.example.org");
    let other = node("sgptokenswitch.cc");
    verify(&f, &other, "seed", TIME);
    let count = Arc::new(AtomicUsize::new(0));
    tokio::time::advance(Duration::from_secs(901)).await;
    assert!(f.market.lock().unwrap().checked_at.is_none());
    let (a, b, c) = tokio::join!(
        request(&f, TIME, &count, true),
        request(&f, TIME, &count, true),
        request(&f, TIME, &count, true)
    );
    assert_eq!(a, b);
    assert_eq!(b, c);
    assert_eq!(
        a,
        json!({"checkedAt":TIME, "sites":[{
            "name":"singapore","origin":other.origin,"token":null,"share":null,
            "client":{"available":5,"fromCents":0}
        }]})
    );
    assert_eq!(request(&f, TIME + 299, &count, false).await, a);
    f.disk
        .write()
        .unwrap()
        .owner
        .settings
        .blocked_origins
        .push(other.origin.clone());
    assert_eq!(
        request(&f, TIME + 299, &count, true).await["sites"],
        json!([])
    );
    assert_eq!(count.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn off_unverified_expired_and_conflicting_origins_do_not_fetch() {
    let f = node("local.example.org");
    let other = node("sgptokenswitch.cc");
    verify(&f, &other, "seed", TIME);
    let count = Arc::new(AtomicUsize::new(0));
    f.disk.write().unwrap().owner.settings.mode = Mode::Off;
    assert_eq!(request(&f, TIME, &count, true).await["sites"], json!([]));
    f.disk.write().unwrap().owner.settings.mode = Mode::Browse;
    f.dns_valid_until.store(0, Ordering::Relaxed);
    assert_eq!(request(&f, TIME, &count, true).await["sites"], json!([]));
    f.dns_valid_until.store(TIME + 600, Ordering::Relaxed);
    assert_eq!(
        request(&f, TIME + TTL, &count, true).await["sites"],
        json!([])
    );
    verify(&f, &node("sgptokenswitch.cc"), "seed", TIME + 1);
    assert_eq!(
        request(&f, TIME + 1, &count, true).await["sites"],
        json!([])
    );
    assert_eq!(count.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn refresh_returns_old_snapshot_and_failures_never_extend_stock_lifetime() {
    let f = node("local.example.org");
    let other = node("community.example.org");
    f.dns_valid_until.store(TIME + 2000, Ordering::Relaxed);
    let count = Arc::new(AtomicUsize::new(0));
    verify(&f, &other, "announce", TIME);
    let first = request(&f, TIME, &count, true).await;
    for at in [TIME + 300, TIME + 600] {
        verify(&f, &other, "announce", at);
        for _ in 0..3 {
            let stale = request(&f, at, &count, false).await;
            assert_eq!(stale["sites"], first["sites"]);
            assert_eq!(stale["checkedAt"], at - 300);
        }
        tokio::task::yield_now().await;
        assert_eq!(request(&f, at, &count, false).await["checkedAt"], at);
    }
    assert_eq!(count.load(Ordering::Relaxed), 3);
    verify(&f, &other, "announce", TIME + 899);
    assert_eq!(
        request(&f, TIME + 899, &count, false).await["sites"],
        first["sites"]
    );
    assert_eq!(
        request(&f, TIME + 900, &count, false).await["sites"],
        json!([])
    );
}

#[tokio::test(start_paused = true)]
async fn cold_deadline_keeps_partial_results_and_limits_fanout() {
    let f = node("local.example.org");
    for i in 0..18 {
        verify(&f, &node(&format!("a{i:02}.example.org")), "operator", TIME);
    }
    verify(&f, &node("ustokenswitch.cc"), "seed", TIME);
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let start = tokio::time::Instant::now();
    let first = f
        .market_snapshot(
            || TIME,
            move |origin| {
                calls.fetch_add(1, Ordering::Relaxed);
                async move {
                    if origin != "https://ustokenswitch.cc" {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                    Ok(in_stock())
                }
            },
        )
        .await;
    assert_eq!(start.elapsed(), Duration::from_secs(4));
    assert_eq!(first["sites"].as_array().unwrap().len(), 1);
    assert_eq!(first["sites"][0]["name"], "usa");
    assert_eq!(count.load(Ordering::Relaxed), 9); // one completed, eight in flight
    tokio::time::sleep(Duration::from_secs(8)).await;
    let all = request(&f, TIME, &count, false).await;
    assert_eq!(count.load(Ordering::Relaxed), 16);
    assert_eq!(all["sites"][15]["origin"], "https://a14.example.org");
}
