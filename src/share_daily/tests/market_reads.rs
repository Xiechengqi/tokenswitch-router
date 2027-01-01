use super::*;
use crate::proxy::tests::{proxy_test_config, proxy_test_state};
use axum::{body::Body, http::Request};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

// The plain connection reads one key at a time. The page connection has the
// same snapshot and clock, but reads the whole set at the first lookup.
fn compare(c: &Connection) {
    for name in [None, Some("ann"), Some("bob"), Some("seller")] {
        let who = name.map(buyer);
        let who = who.as_ref();
        assert_eq!(
            custom_source::shop(&c.page(), who, T),
            custom_source::shop(c, who, T)
        );
        assert_eq!(
            pools::list(&c.page(), who, T).unwrap(),
            pools::list(c, who, T).unwrap()
        );
        if let Some(b) = who {
            assert_eq!(
                views::mine(&c.page(), b, T).unwrap(),
                views::mine(c, b, T).unwrap()
            );
        }
    }
    for user in ["seller", "bob"] {
        assert_eq!(
            views::selling(&c.page(), user, T).unwrap(),
            views::selling(c, user, T).unwrap()
        );
        let candidates = |db: &Connection| {
            views::candidates(db, &buyer(user).email, None, T)
                .unwrap()
                .into_iter()
                .map(|v| json!([v.view, v.models, v.supplier]))
                .collect::<Vec<_>>()
        };
        assert_eq!(candidates(&c.page()), candidates(c));
    }
}

#[test]
fn subscriptions_share_one_public_token_pause_lookup_per_page() {
    let (mut c, offer) = market();
    let who = buyer("ann");
    let id = subscribed(&c, &who, &offer, 30, T);
    share(&c, "another");
    let second = offers::create(&c, &seller(), "another", &TERMS, T).unwrap();
    subscribed(&c, &who, &second, 30, T);
    let log = Arc::new(Mutex::new(Vec::new()));
    c.query_log = Some(log.clone());
    for (sql, paused) in [
        ("UPDATE token_market_settings SET enabled=1", Value::Null),
        (
            "INSERT INTO token_market_blocks VALUES('buyer','ann','private owner note')",
            json!("buyer_paused"),
        ),
        (
            "UPDATE token_market_settings SET enabled=0",
            json!("market_closed"),
        ),
    ] {
        c.execute(sql, []).unwrap();
        log.lock().unwrap().clear();
        let page = views::mine(&c.page(), &who, T).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 2);
        assert_eq!(page.get("tokenPaused"), Some(&paused));
        assert_eq!(
            log.lock()
                .unwrap()
                .iter()
                .filter(|sql| sql.contains("token_market_blocks")
                    && sql.contains("token_market_settings"))
                .count(),
            1
        );
        let detail = views::buyer_detail(&c, "ann", &id, T).unwrap();
        for body in [page, detail] {
            assert!(!body.to_string().contains("private owner note"));
        }
    }
}

#[test]
fn page_rows_keep_the_same_owners_trials_access_and_history() {
    let (c, whole, _) = whole_share::rented();
    let original = views::active(&c, &policy(&c).unwrap())
        .unwrap()
        .into_iter()
        .find(|o| o.share == SHARE)
        .unwrap()
        .id;
    let ann = buyer("ann");
    let bob = buyer("bob");
    let quote = orders::quote(&c, &bob, &original, 30, PERIOD_DAYS, false, T).unwrap();
    let paid = subscribed(&c, &ann, &original, TERMS.total_daily_usd, T);
    assert_eq!(
        code(orders::purchase(&c, &bob, &quote.id, "stale-quote-001", T)),
        "DAILY_CAPACITY_CHANGED"
    );
    let custom = listings::peer(&c, "relay", TERMS, None);
    custom_source::relay(&c, "relay");
    let group = pools::create(&c, &seller(), &group(), T).unwrap();
    join(&c, "ann", &group, 30, T).unwrap();
    let shop = custom_source::shop(&c.page(), Some(&ann), T);
    let item = |id: &str| {
        shop["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"] == id)
            .unwrap()
    };
    assert_eq!(item(&whole)["whole"], true);
    assert_eq!(item(&original)["subscriptionId"], paid);
    assert_eq!(item(&original)["availableDailyUsd"], 0);
    assert_eq!(item(&custom)["source"]["custom"], true);
    assert_eq!(item(&custom)["trial"], true);
    compare(&c);
    orders::trial(&c, &ann, &custom, T).unwrap();
    client(&c, true, T);
    let after = custom_source::shop(&c.page(), Some(&ann), T);
    assert_eq!(
        after["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"] == custom)
            .unwrap()["trial"],
        false
    );
    down(&c, T - HOUR_MS, None);
    access::approval(&c, true);
    crate::market_access::set_product_access_decision_tx(
        &c,
        "seller",
        &seller().email,
        &bob.id,
        &bob.email,
        "share",
        "paid",
        "deny",
        "seller",
        &time(T).unwrap(),
    )
    .unwrap();
    compare(&c);
    assert_eq!(
        pools::list(&c.page(), Some(&bob), T).unwrap()["items"][0]["access"]["status"],
        "denied"
    );
    assert_eq!(
        pools::list(&c.page(), None, T).unwrap()["items"][0]["access"]["status"],
        "apply"
    );
}

const PATHS: [&str; 10] = [
    "share-daily/catalog",
    "share-daily/me/offers",
    "share-daily/me/candidates",
    "share-daily/me/subscriptions",
    "share-daily/me/spare",
    "share-daily/pools",
    "token-market/me/supply",
    "token-market/me/keys",
    "token-market/models",
    "client-market/online/listings",
];

fn sessions(c: &Connection) {
    for name in ["seller", "ann", "bob"] {
        let session = crate::market_finance_auth::test_session(c, name);
        c.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            params![crate::store::hash_token(name), session.session_id],
        )
        .unwrap();
    }
}

async fn pages() -> crate::ServerState {
    let mut state = proxy_test_state(&proxy_test_config("market-reads"), Default::default());
    state.store.subscription_usage = Arc::new(crate::subscription_usage::Book::counted(0, &[]));
    let c = state.store.conn.lock().await;
    let offer = stock(&c);
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    pools::create(&c, &seller(), &group(), T).unwrap();
    sessions(&c);
    let prices = state
        .store
        .pricing_catalog()
        .execution_snapshot(now() / 1000)
        .unwrap();
    c.execute(
        "INSERT INTO share_value_pricing_snapshots VALUES ('page-prices',?1,1,'model-prices',1)",
        params![json!(prices).to_string()],
    )
    .unwrap();
    c.execute_batch("UPDATE share_value_pricing_config SET revision='page-prices';
        UPDATE installations SET client_activated_at=created_at;
        INSERT INTO token_market_products VALUES ('astra','astra',1,json_object('codex_oauth',null),1);").unwrap();
    crate::test_support::online_listing(&c, "client-b", "seller", "seller@example.org");
    drop(c);
    state
}

async fn get_as(state: &crate::ServerState, path: &str, token: &str) -> axum::response::Response {
    let router = if path.starts_with("share-") {
        routes::router()
    } else if path.starts_with("token-") {
        crate::token_market::control::router()
    } else {
        crate::online_client_market::router()
    };
    router
        .with_state(state.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/v1/{path}"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn request(state: &crate::ServerState, path: &str) -> Value {
    let token = if path.contains("me/subscriptions") {
        "ann"
    } else {
        "seller"
    };
    let response = get_as(state, path, token).await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 8 << 20)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{path}");
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn public_seller_fields_follow_the_buyer_window_and_include_past_groups() {
    let state = pages().await;
    let past = {
        let c = state.store.conn.lock().await;
        let at = now().max(T);
        let past = pools::create(&c, &seller(), &group(), at).unwrap();
        pools::cancel(&c, "seller", &past, at).unwrap();
        crate::market_provider_rank::generate_conn(&c, Utc::now(), None).unwrap();
        c.execute(
            "UPDATE market_provider_rank_entries SET rank_state='ranked',rank_position=1",
            [],
        )
        .unwrap();
        past
    };
    let catalog = request(&state, "share-daily/catalog").await;
    let expected = &catalog["items"][0]["sellerProfile"];
    provider_offers::check_profile(expected);
    assert_eq!(expected["rankPosition"], 1);
    let groups = request(&state, "share-daily/pools").await;
    let items = groups["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|p| p["id"] == past && p["status"] == "failed")
    );
    assert!(items.iter().any(|p| p["status"] == "open"));
    for item in items {
        provider_offers::check_profile(&item["sellerProfile"]);
        assert_eq!(&item["sellerProfile"], expected);
    }
    let mine = request(&state, "share-daily/me/offers").await;
    provider_offers::check_profile(&mine["sellerProfile"]);
    assert_eq!(&mine["sellerProfile"], expected);
    assert!(mine["sellerRecord"].is_object());

    let subscriptions = "share-daily/me/subscriptions";
    let ann = request(&state, subscriptions).await;
    let sub = &ann["items"][0];
    let detail = format!("{subscriptions}/{}", sub["id"].as_str().unwrap());
    for seller in [&sub["seller"], &request(&state, &detail).await["seller"]] {
        provider_offers::check_profile(&seller["sellerProfile"]);
        assert_eq!(&seller["sellerProfile"], expected);
        assert_eq!(seller["installationId"], "client-a");
    }
    assert_eq!(
        get_as(&state, &detail, "bob").await.status(),
        StatusCode::NOT_FOUND
    );
    let other = get_as(&state, subscriptions, "bob").await;
    assert_eq!(other.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(other.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["items"],
        json!([])
    );
    let c = state.store.conn.lock().await;
    assert!(
        !views::buyer_detail(&c, "ann", sub["id"].as_str().unwrap(), now())
            .unwrap()
            .to_string()
            .contains("sellerProfile")
    );
    assert!(
        !views::catalog(&c, None, 30, None, now())
            .unwrap()
            .to_string()
            .contains("sellerProfile")
    );
    assert!(
        !public_pools(&c, now())
            .unwrap()
            .to_string()
            .contains("sellerProfile")
    );
}

#[tokio::test]
async fn missing_rank_table_only_removes_profiles_and_does_not_block_checkout() {
    let state = proxy_test_state(&proxy_test_config("missing-share-rank"), Default::default());
    let (offer, pool) = {
        let c = state.store.conn.lock().await;
        let offer = stock(&c);
        share(&c, "second");
        alive(&c, T);
        offers::create(&c, &seller(), "second", &TERMS, T).unwrap();
        subscribed(&c, &buyer("ann"), &offer, 30, T);
        let pool = pools::create(&c, &seller(), &group(), T).unwrap();
        pools::create(&c, &seller(), &group(), T).unwrap();
        sessions(&c);
        crate::market_provider_rank::generate_conn(&c, Utc::now(), None).unwrap();
        (offer, pool)
    };
    for failed in [false, true] {
        if failed {
            state
                .store
                .conn
                .lock()
                .await
                .execute("DROP TABLE market_provider_rank_entries", [])
                .unwrap();
        }
        for path in ["share-daily/catalog", "share-daily/pools"] {
            let page = request(&state, path).await;
            let items = page["items"].as_array().unwrap();
            assert_eq!(items.len(), 2);
            for item in items {
                assert_eq!(item.get("sellerProfile").is_none(), failed);
                assert!(item["sellerRecord"].is_object());
            }
        }
        let offers = request(&state, "share-daily/me/offers").await;
        assert_eq!(offers.get("sellerProfile").is_none(), failed);
        let mine = request(&state, "share-daily/me/subscriptions").await;
        let seller = &mine["items"][0]["seller"];
        assert_eq!(seller["installationId"], "client-a");
        assert_eq!(seller.get("sellerProfile").is_none(), failed);
    }
    let c = state.store.conn.lock().await;
    let bob = buyer("bob");
    alive(&c, T);
    assert!(
        pools::quote(&c, &bob, &pool, 30, T)
            .unwrap()
            .get("sellerProfile")
            .is_none()
    );
    let quote = orders::quote(&c, &bob, &offer, 30, PERIOD_DAYS, false, T).unwrap();
    assert!(json!(quote).get("sellerProfile").is_none());
    atomic(&c, |c| {
        orders::purchase(c, &bob, &quote.id, "missing-rank-order", T)
    })
    .unwrap();
}

#[tokio::test]
async fn page_query_counts_do_not_follow_the_number_of_offers() {
    let state = pages().await;
    let log = Arc::new(Mutex::new(Vec::new()));
    fund(&*state.store.conn.lock().await, "ann", 5000);
    let mut small = Vec::new();
    for (start, end) in [(1, 10), (10, 60)] {
        {
            let mut c = state.store.conn.lock().await;
            c.query_log = None;
            for n in start..end {
                let id = format!("offer-{n}");
                share(&c, &id);
                let offer = offers::create(&c, &seller(), &id, &TERMS, T).unwrap();
                subscribed(&c, &buyer("ann"), &offer, 30, T);
                c.execute("INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms,max_coefficient_ppm)
                    SELECT ?1,id,?1,?1,'test',auth_version,1,100000 FROM users WHERE id='seller'",params![id]).unwrap();
            }
            alive(&c, now());
            let email = state.store.market_email.as_str();
            let grants = json!({(email):{"email":email,"role":"token_market","active":true}});
            c.execute(
                "UPDATE shares SET user_grants_json=json_patch(user_grants_json,?1),
                 share_access_policy_version=?2,created_at='2020-01-01T00:00:00Z'",
                params![
                    grants.to_string(),
                    i64::from(crate::models::SHARE_CONTRACT_VERSION)
                ],
            )
            .unwrap();
            c.query_log = Some(log.clone());
        }
        *state.store.token_market_catalog.lock().await = None;
        for (i, path) in PATHS.iter().enumerate() {
            log.lock().unwrap().clear();
            let response = request(&state, path).await;
            let count = log.lock().unwrap().len();
            assert!(count > 0, "{path}");
            if matches!(
                *path,
                "share-daily/catalog" | "share-daily/me/subscriptions" | "share-daily/me/offers"
            ) {
                assert_eq!(response["items"].as_array().unwrap().len(), end);
            }
            if *path == "token-market/me/keys" {
                assert_eq!(response["items"].as_array().unwrap().len(), end - 1);
            }
            if *path == "token-market/me/supply" {
                assert_eq!(response["schedules"].as_object().unwrap().len(), end);
            }
            if end == 10 {
                small.push(count);
            } else {
                assert!(
                    count.abs_diff(small[i]) <= 10,
                    "{path}: {} vs {count}",
                    small[i]
                );
            }
        }
    }
}

#[tokio::test]
async fn pages_finish_while_the_writer_is_locked_after_authentication() {
    let state = pages().await;
    let db = &state.store.conn;
    assert_eq!(db.readers.available_permits(), 4);
    for path in PATHS {
        // Drain any permit left by the previous page's seller profile read.
        let _ = futures_util::poll!(Box::pin(db.reader_wait.notified()));
        let gate = db.readers.clone().acquire_many_owned(4).await.unwrap();
        let mut page = Box::pin(request(&state, path));
        tokio::select! {
            _ = db.reader_wait.notified() => (),
            _ = &mut page => panic!("{path} did not queue a reader"),
        }
        let _writer = db.try_lock().unwrap();
        drop(gate);
        tokio::time::timeout(Duration::from_secs(5), page)
            .await
            .unwrap_or_else(|_| panic!("{path} waited for writer"));
    }
}

#[tokio::test]
async fn a_writer_can_commit_without_changing_an_in_progress_page() {
    let state = pages().await;
    let db = state.store.conn.clone();
    state
        .store
        .read(move |c| {
            // Read the table directly both times, bypassing the page policy cache.
            let enabled = || {
                c.query_row(
                    "SELECT sales_enabled FROM share_daily_policy WHERE id=1",
                    [],
                    |r| r.get::<_, bool>(0),
                )
            };
            assert!(enabled()?);
            db.try_lock().unwrap().execute(
                "UPDATE share_daily_policy SET sales_enabled=0 WHERE id=1",
                [],
            )?;
            assert!(enabled()?);
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        !state
            .store
            .read(|c| Ok(policy(c)?.sales_enabled))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn read_handles_reject_writes_and_cancel_queued_work() {
    let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
    let gate = store
        .conn
        .readers
        .clone()
        .acquire_many_owned(4)
        .await
        .unwrap();
    let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = called.clone();
    let mut waiting = Box::pin(store.read(move |_| {
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }));
    assert!(futures_util::poll!(&mut waiting).is_pending());
    drop(waiting);
    drop(gate);
    store
        .read(|c| {
            assert!(
                c.execute("UPDATE share_daily_policy SET sales_enabled=0", [])
                    .is_err()
            );
            Ok(())
        })
        .await
        .unwrap();
    assert!(!called.load(std::sync::atomic::Ordering::SeqCst));
}

#[tokio::test]
async fn anonymous_catalog_is_single_flight_and_never_contains_personal_results() {
    let state = proxy_test_state(&proxy_test_config("anonymous-catalog"), Default::default());
    let store = &state.store;
    let log = Arc::new(Mutex::new(Vec::new()));
    let id = {
        let mut c = store.conn.lock().await;
        let id = stock(&c);
        c.query_log = Some(log.clone());
        id
    };
    let page = |user: Option<&str>| routes::catalog_page(&state, user.map(buyer), 30, None);
    let (a, b) = tokio::join!(page(None), page(None));
    let cached = a.unwrap();
    assert_eq!(cached, b.unwrap());
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|sql| sql.contains("FROM share_daily_policy"))
            .count(),
        1
    );
    assert_eq!(cached["rentalsPaused"], false);
    assert_eq!(cached["items"][0]["own"], false);
    assert!(cached["items"][0].get("access").is_none());
    assert!(cached["items"][0]["subscriptionId"].is_null());
    assert_eq!(page(Some("seller")).await.unwrap()["items"][0]["own"], true);
    {
        let c = store.conn.lock().await;
        pause_rentals(&c);
        let bob = buyer("bob");
        crate::market_access::set_product_access_decision_tx(
            &c,
            "seller",
            &seller().email,
            &bob.id,
            &bob.email,
            "share",
            "paid",
            "deny",
            "seller",
            &time(T).unwrap(),
        )
        .unwrap();
    }
    assert_eq!(
        page(Some("bob")).await.unwrap()["items"][0]["access"]["status"],
        "denied"
    );
    let live = page(Some("ann")).await.unwrap();
    assert_eq!(live["rentalsPaused"], true);
    assert_eq!(live["policy"]["salesEnabled"], true);
    assert_eq!(live["items"].as_array().unwrap().len(), 1);
    assert_eq!(page(None).await.unwrap(), cached);
    {
        let c = store.conn.lock().await;
        offers::set_status(&c, "seller", &id, "paused", T).unwrap();
    }
    assert_eq!(page(Some("seller")).await.unwrap()["items"], json!([]));
    assert_eq!(page(None).await.unwrap(), cached);
    assert_eq!(
        routes::catalog_page(&state, None, 35, None).await.unwrap()["items"],
        json!([])
    );
    assert_eq!(
        routes::catalog_page(&state, None, 30, Some("other".into()))
            .await
            .unwrap()["providers"],
        json!({})
    );
    {
        let mut entries = store.share_daily_catalog.lock().await;
        let cell = entries.get_mut(&(30, None)).unwrap();
        Arc::get_mut(cell).unwrap().get_mut().unwrap().0 -= Duration::from_secs(5);
    }
    assert_eq!(page(None).await.unwrap()["rentalsPaused"], true);
    assert_eq!(page(None).await.unwrap()["items"], json!([]));
    let sub = {
        let c = store.conn.lock().await;
        c.execute("UPDATE market_finance_control SET new_orders_paused=0", [])
            .unwrap();
        offers::set_status(&c, "seller", &id, "active", T).unwrap();
        subscribed(&c, &buyer("ann"), &id, 30, T)
    };
    let buyer_view = page(Some("ann")).await.unwrap();
    assert_eq!(buyer_view["rentalsPaused"], false);
    assert_eq!(buyer_view["items"][0]["subscriptionId"], sub);
    assert_eq!(buyer_view["items"][0]["availableDailyUsd"], 270);
    assert_eq!(page(None).await.unwrap()["items"], json!([]));
}
