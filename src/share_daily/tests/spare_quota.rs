use super::*;
use crate::subscription_usage::Book;
use axum::{body::Body, http::Request};
use tower::ServiceExt;

const NOW: i64 = T + 10 * DAY_MS;

/// A reading of `picos` at `milli` thousandths of a 7-day window.
fn reading(c: &Connection, share: &str, milli: i64, picos: i128, ts: i64) {
    c.execute(
        "INSERT OR REPLACE INTO share_daily_capacity(share_id,window_days,used_milli,metered_picos,observed_ms)
         VALUES(?1,7,?2,?3,?4)",
        params![share, milli, picos.to_string(), ts],
    )
    .unwrap();
}

/// `usd` a day at full use.
fn serves(c: &Connection, share: &str, usd: i64, ts: i64) {
    reading(c, share, 1000, quota_picos(usd) * 7, ts);
}

/// The same use on each of the last `days` complete days.
fn used_daily<'a>(
    shares: &[(&'a str, f64)],
    days: i64,
    ts: i64,
) -> Vec<(&'a str, i64, i128, bool)> {
    shares
        .iter()
        .flat_map(|&(share, usd)| {
            (1..=days).map(move |ago| (share, day_of(ts) - ago, (usd * 1e6) as i128, false))
        })
        .collect()
}

fn accounts(c: &Connection, book: &Book, ts: i64) -> Vec<spare::Account> {
    spare::accounts(c, &buyer("seller"), book, &policy(c).unwrap(), ts).unwrap()
}

fn one(c: &Connection, book: &Book) -> Option<spare::Spare> {
    let mut found = accounts(c, book, NOW);
    assert_eq!(found.len(), 1);
    found.remove(0).spare
}

/// The seller's Share with nothing on sale.
fn idle() -> Connection {
    let (c, offer) = market();
    offers::set_status(&c, "seller", &offer, "closed", T).unwrap();
    c
}

fn counted(days: &[(&str, i64, i128, bool)]) -> Book {
    Book::counted(0, days)
}

#[test]
fn the_production_account_leaves_about_400_a_day_and_315_is_suggested() {
    let c = idle();
    reading(&c, SHARE, 390, 1_788_120_000_000_000, NOW);
    let book = counted(&used_daily(&[(SHARE, 255.45)], 7, NOW));
    // 1788.12 / 39% / 7 = 654.99, and `usage::capacity` drops the cents.
    assert_eq!(
        one(&c, &book).unwrap(),
        spare::Spare {
            capacity_daily_usd: 654,
            used_daily_usd: 255,
            committed_daily_usd: 0,
            spare_daily_usd: 399,
            suggest_daily_usd: 315,
            days: 7,
            partial: false,
        }
    );
}

#[test]
fn suggests_four_fifths_in_steps_of_15_within_the_sites_limits() {
    for (spare, min, usd) in [
        (0, 15, 0),
        (18, 15, 0),
        (19, 15, 15),
        (399, 15, 315),
        (400, 330, 0),
        (10_000_000, 15, 99_990),
        (i64::MAX, 15, 99_990),
    ] {
        assert_eq!(spare::suggest(spare, min), usd, "{spare} {min}");
    }
}

#[test]
fn a_small_or_busy_account_suggests_nothing_below_the_smallest_purchase() {
    let c = idle();
    c.execute("UPDATE share_daily_policy SET min_daily_usd=30", [])
        .unwrap();
    serves(&c, SHARE, 20, NOW);
    let quiet = one(&c, &counted(&[])).unwrap();
    assert_eq!((quiet.spare_daily_usd, quiet.suggest_daily_usd), (20, 0));
    let busy = counted(&used_daily(&[(SHARE, 90.0)], 7, NOW));
    let busy = one(&c, &busy).unwrap();
    assert_eq!((busy.used_daily_usd, busy.spare_daily_usd), (90, 0));
}

#[test]
fn nothing_is_said_without_a_recent_reading_or_three_counted_days() {
    let c = idle();
    let days = used_daily(&[(SHARE, 10.0)], 7, NOW);
    assert_eq!(one(&c, &counted(&days)), None);
    serves(&c, SHARE, 100, NOW - 3 * DAY_MS);
    assert_eq!(one(&c, &counted(&days)), None);
    serves(&c, SHARE, 100, NOW);
    // The Router has not finished its first count.
    assert_eq!(one(&c, &Book::default()), None);
    let from = |ago: i64| Book::counted(day_of(NOW) - ago, &days);
    assert_eq!(one(&c, &from(2)), None);
    let three = one(&c, &from(3)).unwrap();
    assert_eq!((three.days, three.used_daily_usd), (3, 10));
    // A day the Share was created on is not a whole one.
    let created = |ago: i64| {
        c.execute(
            "UPDATE shares SET created_at=?1",
            params![time(NOW - ago * DAY_MS).unwrap()],
        )
        .unwrap();
        one(&c, &counted(&days)).map(|s| s.days)
    };
    assert_eq!(created(3), None);
    assert_eq!(created(4), Some(3));
    assert_eq!(created(30), Some(7));
}

#[test]
fn use_without_a_price_is_a_lower_bound() {
    let c = idle();
    serves(&c, SHARE, 100, NOW);
    let mut days = used_daily(&[(SHARE, 10.0)], 7, NOW);
    days[2].3 = true;
    let seen = one(&c, &counted(&days)).unwrap();
    assert!(seen.partial);
    assert_eq!(seen.used_daily_usd, 10);
    // Neither today nor the day before the seven counts.
    let book = counted(&[
        (SHARE, day_of(NOW), 70_000_000, true),
        (SHARE, day_of(NOW) - 8, 70_000_000, true),
    ]);
    let seen = one(&c, &book).unwrap();
    assert_eq!((seen.partial, seen.used_daily_usd), (false, 0));
}

#[test]
fn shares_of_one_account_share_the_lowest_reading_and_add_their_use() {
    let c = idle();
    share(&c, "share-b");
    let book = counted(&used_daily(&[(SHARE, 40.0), ("share-b", 60.0)], 7, NOW));
    serves(&c, SHARE, 500, NOW);
    serves(&c, "share-b", 400, NOW);
    let apart = accounts(&c, &book, NOW);
    let left = |a: &spare::Account| a.spare.unwrap().spare_daily_usd;
    assert_eq!(apart.iter().map(left).collect::<Vec<_>>(), [460, 340]);
    c.execute("UPDATE shares SET capacity_pool_id='pool'", [])
        .unwrap();
    let all = accounts(&c, &book, NOW);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].shares, [SHARE, "share-b"]);
    let seen = all[0].spare.unwrap();
    assert_eq!(
        (
            seen.capacity_daily_usd,
            seen.used_daily_usd,
            seen.spare_daily_usd
        ),
        (400, 100, 300)
    );
    // Somebody else's Share is not looked at.
    c.execute(
        "UPDATE shares SET owner_email='bob@example.org' WHERE share_id='share-b'",
        [],
    )
    .unwrap();
    assert_eq!(accounts(&c, &book, NOW)[0].shares, [SHARE]);
}

#[test]
fn a_listing_takes_its_quota_and_the_buyers_use_counts_once() {
    let (c, offer) = market();
    share(&c, "share-b");
    c.execute("UPDATE shares SET capacity_pool_id='pool'", [])
        .unwrap();
    serves(&c, SHARE, 1000, NOW);
    let id = subscribed(&c, &buyer("ann"), &offer, 60, T);
    // The owner uses $100 a day next to a buyer who uses $50.
    let book = counted(&used_daily(&[(SHARE, 50.0), ("share-b", 100.0)], 7, NOW));
    for ago in 1..=7 {
        used(&c, &id, day_of(NOW) - ago, 50, true);
    }
    let all = accounts(&c, &book, NOW);
    assert!(all[0].listed);
    let seen = all[0].spare.unwrap();
    assert_eq!(
        (
            seen.used_daily_usd,
            seen.committed_daily_usd,
            seen.spare_daily_usd
        ),
        (100, 300, 600)
    );
    // Closed for new buyers: only what is sold stays promised.
    offers::set_status(&c, "seller", &offer, "closed", T).unwrap();
    let all = accounts(&c, &book, NOW);
    assert!(!all[0].listed);
    let seen = all[0].spare.unwrap();
    assert_eq!((seen.committed_daily_usd, seen.spare_daily_usd), (60, 840));
    // Without statements the account needs the larger of use and promise.
    c.execute("DELETE FROM share_daily_usage", []).unwrap();
    let seen = one(&c, &book).unwrap();
    assert_eq!((seen.used_daily_usd, seen.spare_daily_usd), (90, 850));
}

#[test]
fn an_account_listed_or_rented_as_a_whole_has_nothing_left() {
    let (c, offer, _) = whole_share::rented();
    serves(&c, "twin", 500, T);
    let ts = NOW;
    serves(&c, "twin", 500, ts);
    let of = |c: &Connection| {
        accounts(c, &counted(&[]), ts)
            .into_iter()
            .find(|a| a.shares.iter().any(|id| id == "twin"))
            .unwrap()
            .spare
            .unwrap()
    };
    let seen = of(&c);
    assert_eq!((seen.spare_daily_usd, seen.suggest_daily_usd), (0, 0));
    offers::set_status(&c, "seller", &offer, "closed", T).unwrap();
    assert_eq!(of(&c).spare_daily_usd, 0);
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended',ended_ms=?1",
        params![T],
    )
    .unwrap();
    assert_eq!(of(&c).spare_daily_usd, 500);
}

#[test]
fn two_hundred_shares_take_one_scan_and_only_indexed_lookups() {
    let (mut c, offer) = market();
    subscribed(&c, &buyer("ann"), &offer, 60, T);
    for n in 0..200 {
        let id = format!("share-{n:03}");
        share(&c, &id);
        serves(&c, &id, 100, NOW);
    }
    c.query_log = Some(Default::default());
    let log = c.query_log.clone().unwrap();
    assert_eq!(accounts(&c, &counted(&[]), NOW).len(), 201);
    c.query_log = None;
    let queries = std::mem::take(&mut *log.lock().unwrap());
    let readings = queries
        .iter()
        .filter(|sql| sql.contains("share_daily_capacity"))
        .count();
    // One more for the Share that has an offer; its account is read there too.
    assert_eq!(readings, 202);
    assert!(queries.len() <= 202 + 8, "{}", queries.len());
    let distinct: std::collections::BTreeSet<_> = queries.into_iter().collect();
    let mut scans = Vec::new();
    for sql in distinct {
        let plan = rows(&c, &format!("EXPLAIN QUERY PLAN {sql}"), [], |r| {
            r.get::<_, String>(3)
        })
        .unwrap();
        scans.extend(plan.into_iter().filter(|line| {
            line.starts_with("SCAN") && !line.contains("INDEX") && !line.contains("VIRTUAL")
        }));
    }
    scans.retain(|line| {
        !["SCAN CONSTANT ROW", "SCAN days", "SCAN d", "SCAN w"].contains(&line.as_str())
    });
    assert_eq!(scans, ["SCAN s"]);
}

#[test]
fn buyers_visitors_and_clients_never_see_it() {
    let (c, offer) = market();
    serves(&c, SHARE, 500, T);
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    let policy = policy(&c).unwrap();
    let own = views::candidates(&c, "seller@example.org", None, T).unwrap();
    for value in [
        views::catalog(&c, None, 30, None, T).unwrap(),
        views::catalog(&c, Some(&buyer("ann")), 30, None, T).unwrap(),
        views::mine(&c, &buyer("ann"), T).unwrap(),
        views::client_sale(&c, &own[0], &policy).unwrap(),
        own[0].view.clone(),
    ] {
        let text = value.to_string().to_lowercase();
        assert!(!text.contains("spare") && !text.contains("suggestdaily"));
    }
}

async fn get(state: &crate::ServerState, path: &str, token: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .uri(format!("/v1/share-daily/{path}"))
        .header("authorization", format!("Bearer {token}"));
    let response = routes::router()
        .with_state(state.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    if path == "me/spare" && status == StatusCode::OK {
        assert_eq!(response.headers()["cache-control"], "private, no-store");
    }
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

#[tokio::test]
async fn only_the_owner_gets_the_sum_of_what_could_go_on_sale() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    let mut state = proxy_test_state(&proxy_test_config("share-spare"), Default::default());
    let ts = now();
    let days = used_daily(&[(SHARE, 100.0), ("share-b", 20.0)], 7, ts);
    state.store.subscription_usage = std::sync::Arc::new(counted(&days));
    let offer = {
        let c = state.store.conn.lock().await;
        let offer = stock(&c);
        for id in ["share-b", "share-c", "share-d"] {
            share(&c, id);
        }
        c.execute_batch(
            "UPDATE shares SET created_at='2020-01-01T00:00:00Z';
             UPDATE shares SET capacity_pool_id='pool' WHERE share_id IN ('share-b','share-c');",
        )
        .unwrap();
        // The routes read the prices, so the empty test tariff will not do.
        let prices = state.store.pricing_catalog().execution_snapshot(ts / 1000);
        c.execute(
            "INSERT INTO share_value_pricing_snapshots VALUES('spare-test',?1,1,'model-prices',1)",
            params![json!(prices.unwrap()).to_string()],
        )
        .unwrap();
        c.execute(
            "UPDATE share_value_pricing_config SET revision='spare-test'",
            [],
        )
        .unwrap();
        for (id, usd) in [(SHARE, 1000), ("share-b", 520), ("share-d", 220)] {
            serves(&c, id, usd, ts);
        }
        for (name, token) in [("seller", "test-seller"), ("ann", "test-ann")] {
            let who = crate::market_finance_auth::test_session(&c, name);
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                params![crate::store::hash_token(token), who.session_id],
            )
            .unwrap();
        }
        offer
    };
    let seller = "test-seller";
    // Without a header a debug build signs a developer in, so a dead session.
    for path in ["me/spare", "me/candidates"] {
        let (status, body) = get(&state, path, "signed-out").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body.get("accounts").is_none() && body.get("items").is_none());
    }
    let nothing = json!({"accounts": 0, "dailyUsd": 0, "shareId": null});
    assert_eq!(get(&state, "me/spare", "test-ann").await.1, nothing);
    // The account behind two Shares counts once, the listed one not at all.
    let (status, sum) = get(&state, "me/spare", seller).await;
    assert_eq!(status, StatusCode::OK, "{sum}");
    assert_eq!(
        sum,
        json!({"accounts": 2, "dailyUsd": 720, "shareId": "share-b"})
    );
    let (_, page) = get(&state, "me/candidates", seller).await;
    let of = |id: &str| {
        let items = page["items"].as_array().unwrap();
        items.iter().find(|i| i["shareId"] == id).unwrap()["spare"].clone()
    };
    assert_eq!(
        of("share-b"),
        json!({"capacityDailyUsd": 520, "usedDailyUsd": 20, "committedDailyUsd": 0,
            "spareDailyUsd": 500, "suggestDailyUsd": 390, "days": 7, "partial": false})
    );
    assert_eq!(of("share-c"), of("share-b"));
    assert_eq!(of(SHARE)["spareDailyUsd"], 600);
    {
        let c = state.store.conn.lock().await;
        offers::set_status(&c, "seller", &offer, "closed", T).unwrap();
    }
    let (_, sum) = get(&state, "me/spare", seller).await;
    assert_eq!(
        sum,
        json!({"accounts": 3, "dailyUsd": 1620, "shareId": SHARE})
    );
    // A Client that cannot sell yet.
    state
        .store
        .conn
        .lock()
        .await
        .execute("DELETE FROM share_daily_clients", [])
        .unwrap();
    assert_eq!(get(&state, "me/spare", seller).await.1, nothing);
    {
        let c = state.store.conn.lock().await;
        usage::supported_tx(&c, "client-a", true, None, T).unwrap();
        c.execute("UPDATE share_daily_policy SET sales_enabled=0", [])
            .unwrap();
    }
    assert_eq!(get(&state, "me/spare", seller).await.1, nothing);
}
