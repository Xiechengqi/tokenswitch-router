use super::*;
use crate::market_provider_rank::generate_conn;
use crate::proxy::tests::{proxy_test_config, proxy_test_state};
use axum::{body::Body, http::Request, response::Response};
use tower::ServiceExt;

async fn get(state: &crate::ServerState, path: &str) -> Response {
    crate::market_providers::router()
        .with_state(state.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/v1/market-providers{path}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn body(response: Response) -> Value {
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn published() -> crate::ServerState {
    let state = proxy_test_state(&proxy_test_config("provider-offers"), Default::default());
    let c = state.store.conn.lock().await;
    stock(&c);
    custom_source::relay(&c, SHARE);
    custom_source::verify(&c, SHARE, &state.store.market_email, now() + DAY_MS);
    c.execute(
        "UPDATE shares SET share_name='Private account',subdomain='private@example.com' WHERE share_id=?1",
        params![SHARE],
    ).unwrap();
    c.execute(
        "UPDATE share_daily_offers SET created_ms=?1",
        params![now() - DAY_MS],
    )
    .unwrap();
    alive(&c, now());
    generate_conn(&c, Utc::now(), None).unwrap();
    drop(c);
    state
}

fn only_keys(value: &Value, allowed: &[&str]) {
    for key in value.as_object().unwrap().keys() {
        assert!(
            allowed.contains(&key.as_str()),
            "unexpected public key {key}"
        );
    }
}

pub(super) fn check_profile(profile: &Value) {
    only_keys(
        profile,
        &[
            "id",
            "displayName",
            "official",
            "rankPosition",
            "rankedCount",
        ],
    );
    assert!(profile["id"].as_str().unwrap().starts_with("mp_"));
    assert!(!profile["displayName"].as_str().unwrap().is_empty());
    assert!(profile["official"].is_boolean());
    if let Some(rank) = profile.get("rankPosition") {
        let total = profile["rankedCount"].as_i64().unwrap();
        assert!((1..=total).contains(&rank.as_i64().unwrap()));
    } else {
        assert!(profile.get("rankedCount").is_none());
    }
}

async fn catalog(state: &crate::ServerState) -> Value {
    routes::catalog_page(state, None, 30, None).await.unwrap()
}

#[tokio::test]
async fn cached_shop_follows_live_names_status_and_official_identity_without_republishing() {
    let mut state = published().await;
    let initial = catalog(&state).await;
    let profile = &initial["items"][0]["sellerProfile"];
    check_profile(profile);
    assert!(profile.get("rankPosition").is_none());
    let before = body(get(&state, "").await).await;
    assert_eq!(before["generation"]["rankedCount"], 0);
    assert_eq!(before["providers"][0]["quality"]["paidBuyerCount"], 0);
    assert_eq!(before["providers"][0]["rankState"], "collecting");
    assert_eq!(
        profile["displayName"],
        before["providers"][0]["displayName"]
    );

    // A stale numeric value must never turn a collecting entry into a rank.
    state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE market_provider_rank_entries SET rank_position=9;
         UPDATE market_provider_profiles SET display_name='Maple', status='paused',
         updated_at='2098-01-01T00:00:00Z' WHERE user_id='seller';",
        )
        .unwrap();
    let after = body(get(&state, "").await).await;
    assert_eq!(after["generation"]["id"], before["generation"]["id"]);
    assert_eq!(after["providers"][0]["status"], "paused");
    let renamed = catalog(&state).await;
    assert_eq!(
        renamed["items"][0]["sellerProfile"],
        json!({"id":profile["id"],"displayName":"Maple","official":false})
    );
    assert_eq!(after["providers"][0]["displayName"], "Maple");

    state.config.router_owner_email = Some(" SELLER@example.org ".into());
    let official = catalog(&state).await;
    let profile = &official["items"][0]["sellerProfile"];
    assert_eq!(profile["official"], true);
    assert_eq!(profile["displayName"], "Official Provider");
    assert_eq!(
        profile["displayName"],
        body(get(&state, "").await).await["providers"][0]["displayName"]
    );
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE market_provider_profiles SET status='identity_conflict' WHERE user_id='seller'",
            [],
        )
        .unwrap();
    assert!(
        catalog(&state).await["items"][0]
            .get("sellerProfile")
            .is_none()
    );
}

#[tokio::test]
async fn static_offers_route_matches_detail_and_shop_and_only_exposes_public_fields() {
    let state = published().await;
    let list = get(&state, "").await;
    assert_eq!(
        list.headers()["cache-control"],
        "public, max-age=60, stale-while-revalidate=300"
    );
    let list = body(list).await;
    let id = list["providers"][0]["id"].as_str().unwrap();
    let response = get(&state, "/offers").await;
    assert_eq!(response.headers()["cache-control"], "public, max-age=5");
    assert!(response.headers().contains_key("etag"));
    let page = body(response).await;
    only_keys(&page, &["offers", "modelFamilies", "clients"]);
    assert_eq!(page["clients"], json!({}));
    assert_eq!(page["modelFamilies"], json!({"gpt-6.1-terra":"openai"}));
    only_keys(&page["offers"], &[id]);
    let items = &page["offers"][id];
    let detail = body(get(&state, &format!("/{id}")).await).await;
    assert!(detail.get("clientOffers").is_none());
    assert_eq!(items, &detail["dailySupply"]);
    let offer = &items[0];
    only_keys(
        offer,
        &[
            "id",
            "shareName",
            "providerIdentity",
            "source",
            "models",
            "fixedModel",
            "subscriptionLevel",
            "monthlyUnits",
            "availableDailyUsd",
            "totalDailyUsd",
            "minDailyUsd",
            "rateMilli",
            "burnMilli",
            "whole",
            "available",
            "uptimeMilli",
            "steady",
        ],
    );
    only_keys(
        &offer["providerIdentity"],
        &[
            "schemaVersion",
            "familyId",
            "category",
            "displayName",
            "icon",
            "iconColor",
            "catalogVersion",
        ],
    );
    only_keys(&offer["source"], &["custom", "name", "verification"]);
    only_keys(
        &offer["source"]["verification"],
        &["models", "explanation", "expiresMs"],
    );
    for private in [
        "@",
        "seller",
        SHARE,
        "client-a",
        "relay.example.net",
        "Private account",
        "PRIVATE-NOTE",
    ] {
        assert!(!page.to_string().contains(private), "{private}");
    }
    let c = state.store.conn.lock().await;
    let shop = views::catalog(&c, None, TERMS.min_daily_usd, None, now()).unwrap();
    let item = &shop["items"][0];
    for field in [
        "id",
        "rateMilli",
        "burnMilli",
        "uptimeMilli",
        "steady",
        "models",
        "fixedModel",
        "subscriptionLevel",
        "monthlyUnits",
    ] {
        assert_eq!(offer.get(field), item.get(field), "{field}");
    }
    assert_eq!(offer["available"], item["blockedReason"].is_null());
    assert_eq!(offer["available"], true);
    assert_eq!(offer["fixedModel"], "gpt-6.1-terra");
}

#[tokio::test]
async fn retired_profiles_and_sellers_outside_the_generation_are_not_public() {
    let state = published().await;
    {
        let c = state.store.conn.lock().await;
        listings::peer(&c, "new-share", TERMS, None);
        for seller in ["seller", "bob"] {
            crate::test_support::online_listing(
                &c,
                &format!("host-{seller}"),
                seller,
                &buyer(seller).email,
            );
        }
        c.execute(
            "UPDATE market_provider_profiles SET status='retired' WHERE user_id='seller'",
            [],
        )
        .unwrap();
    }
    assert_eq!(body(get(&state, "").await).await["providers"], json!([]));
    let page = body(get(&state, "/offers").await).await;
    assert_eq!(page["offers"], json!({}));
    assert_eq!(page["clients"], json!({}));
    for remove_profile in [false, true] {
        if remove_profile {
            state
                .store
                .conn
                .lock()
                .await
                .execute_batch(
                    "DELETE FROM market_provider_identity_events WHERE market_provider_id IN
                    (SELECT id FROM market_provider_profiles WHERE user_id='bob');
                 DELETE FROM market_provider_profiles WHERE user_id='bob';",
                )
                .unwrap();
        }
        let page = catalog(&state).await;
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| item.get("sellerProfile").is_none()));
    }
}

#[tokio::test]
async fn failed_offers_do_not_poison_the_ranking_or_the_cache_and_closed_sales_are_empty() {
    let state = published().await;
    state
        .store
        .conn
        .lock()
        .await
        .execute("UPDATE token_market_verifications SET models='{}'", [])
        .unwrap();
    assert!(get(&state, "/offers").await.status().is_server_error());
    assert_eq!(
        body(get(&state, "").await).await["providers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    state
        .store
        .conn
        .lock()
        .await
        .execute("UPDATE share_daily_policy SET sales_enabled=0", [])
        .unwrap();
    assert_eq!(
        body(get(&state, "/offers").await).await,
        json!({"offers":{},"modelFamilies":{},"clients":{}})
    );
}

#[tokio::test]
async fn client_groups_match_public_listing_terms_and_access_without_identifying_machines() {
    let state = published().await;
    let list = body(get(&state, "").await).await;
    let id = list["providers"][0]["id"].as_str().unwrap();
    {
        let c = state.store.conn.lock().await;
        for (host, country, price, days, trial) in [
            ("private-free", "us", 0, None, 0),
            ("private-days", " US ", 0, Some(7), 0),
            ("private-paid", "de", 900, None, 1),
            ("private-busy", " DE ", 900, None, 1),
            ("private-no-trial", "DE", 900, None, 0),
            ("private-other", "JP", 900, None, 0),
            ("private-higher", "AU", 2000, None, 0),
            ("private-occupied", "", 0, None, 0),
            ("private-unlisted", "FR", 100, None, 0),
        ] {
            crate::test_support::online_listing(&c, host, "seller", "seller@example.org");
            c.execute(
                "INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,created_at,updated_at)
                 VALUES(?1,'seller@example.org',?2,'now','now')",
                params![host, format!("tunnel-{host}")],
            ).unwrap();
            c.execute(
                "UPDATE online_client_listings SET country_code=?2,cycle_price_minor=?3,free_days=?4,
                 trial_hours=?5,title='Private title',egress_ip='192.0.2.44' WHERE installation_id=?1",
                params![host, country, price, days, trial],
            ).unwrap();
        }
        c.execute("UPDATE online_client_listings SET state='unlisted' WHERE installation_id='private-unlisted'", []).unwrap();
        for host in ["private-busy", "private-occupied"] {
            crate::test_support::online_lease(
                &c,
                &format!("lease-{host}"),
                host,
                "seller",
                "ann",
                &Utc::now().to_rfc3339(),
            );
        }
    }
    for (free, paid) in [(false, false), (false, true), (true, false)] {
        if free || paid {
            let c = state.store.conn.lock().await;
            c.execute(
                "INSERT INTO market_supplier_access_policies(supplier_user_id,supplier_email,product_kind,pricing_kind,mode,created_at,updated_at)
                 VALUES('seller','seller@example.org','client_host','free',?1,'now','now'),
                       ('seller','seller@example.org','client_host','paid',?2,'now','now')
                 ON CONFLICT DO UPDATE SET mode=excluded.mode",
                params![if free { "whitelist" } else { "blacklist" }, if paid { "whitelist" } else { "blacklist" }],
            ).unwrap();
        }
        *state.store.market_provider_offers.lock().await = Default::default();
        let page = body(get(&state, "/offers").await).await;
        let response = get(&state, &format!("/{id}")).await;
        assert_eq!(response.headers()["cache-control"], "public, max-age=5");
        let detail = body(response).await;
        let groups = &page["clients"][id];
        assert_eq!(groups, &detail["clientOffers"]);
        assert_eq!(detail["inventory"]["hostTotal"], 8);
        assert_eq!(detail["inventory"]["idleHostTotal"], 6);
        let group = |country: &str,
                     price: i64,
                     days: Option<i64>,
                     trial: i64,
                     idle: i64,
                     total: i64| {
            json!({
                "countryCode":country,"cyclePriceMinor":price,"freeDays":days,"trialHours":trial,
                "needsApproval":if price == 0 {free} else {paid},"idleHosts":idle,"totalHosts":total
            })
        };
        assert_eq!(
            groups,
            &json!([
                group("US", 0, None, 0, 1, 1),
                group("US", 0, Some(7), 0, 1, 1),
                group("DE", 900, None, 0, 1, 1),
                group("DE", 900, None, 1, 1, 2),
                group("JP", 900, None, 0, 1, 1),
                group("AU", 2000, None, 0, 1, 1),
                group("—", 0, None, 0, 0, 1),
            ])
        );
        let shop = crate::online_client_market::public_listings_value(&state)
            .await
            .unwrap();
        let listings = shop["listings"].as_array().unwrap();
        assert_eq!(listings.len(), 8);
        for listing in listings {
            let country = listing["country"].as_str().unwrap().trim().to_uppercase();
            let group = groups
                .as_array()
                .unwrap()
                .iter()
                .find(|g| {
                    g["countryCode"] == if country.is_empty() { "—" } else { &country }
                        && ["cyclePriceMinor", "freeDays", "trialHours"]
                            .iter()
                            .all(|k| g[*k] == listing[*k])
                })
                .unwrap();
            assert_eq!(
                group["needsApproval"],
                listing["accessPolicy"] == "approval"
            );
        }
        for private in [
            "private-",
            "tunnel-",
            "@",
            "\"seller\"",
            "Private title",
            "192.0.2.44",
            "installationId",
            "userId",
        ] {
            assert!(!page.to_string().contains(private), "{private}");
            assert!(!detail.to_string().contains(private), "{private}");
        }
    }
}

#[tokio::test]
async fn unreadable_client_terms_leave_daily_offers_and_country_counts_intact() {
    let state = published().await;
    {
        let c = state.store.conn.lock().await;
        crate::test_support::online_listing(&c, "broken", "seller", "seller@example.org");
        // Within SQLite's range check, but cannot be decoded as whole hours.
        c.execute("UPDATE online_client_listings SET trial_hours=1.5", [])
            .unwrap();
    }
    let page = body(get(&state, "/offers").await).await;
    assert!(page.get("clients").is_none());
    let id = page["offers"].as_object().unwrap().keys().next().unwrap();
    let detail = body(get(&state, &format!("/{id}")).await).await;
    assert!(detail.get("clientOffers").is_none());
    assert_eq!(detail["clientSupply"][0]["idleHosts"], 1);
    assert_eq!(detail["dailySupply"], page["offers"][id]);
}

#[test]
fn changing_client_terms_does_not_change_rank_or_stored_metrics() {
    use crate::market_provider_rank::{latest_rank_projections, tests::tied_sellers};
    let mut c = crate::test_support::database().unwrap();
    let at = tied_sellers(&c);
    crate::test_support::online_listing(&c, "private-client", "a", "a@example.com");
    let metrics =
        |c: &Connection| {
            c.query_row(
        "SELECT metrics_json FROM market_provider_rank_entries WHERE market_provider_id='mp_a'
         ORDER BY created_at DESC LIMIT 1", [], |r| r.get::<_, String>(0)
    ).unwrap()
        };
    generate_conn(&c, at, None).unwrap();
    let before = latest_rank_projections(&c).unwrap();
    assert!(before["mp_a"].score_bps.is_some());
    let stored = metrics(&c);
    c.execute_batch(
        "UPDATE online_client_listings SET cycle_price_minor=900,trial_hours=1;
         INSERT INTO market_supplier_access_policies(supplier_user_id,supplier_email,product_kind,pricing_kind,mode,created_at,updated_at)
         VALUES('a','a@example.com','client_host','paid','whitelist','now','now');"
    ).unwrap();
    c.query_log = Some(Default::default());
    generate_conn(&c, at + chrono::Duration::seconds(1), None).unwrap();
    let log = c.query_log.take().unwrap();
    assert!(log.lock().unwrap().iter().all(|q| !q.contains("market_supplier_access_policies") && !q.contains("l.trial_hours")));
    assert_eq!(latest_rank_projections(&c).unwrap(), before);
    assert_eq!(metrics(&c), stored);
}

#[tokio::test]
async fn ten_times_as_many_sellers_and_offers_take_the_same_number_of_queries() {
    fn clients(c: &Connection, id: &str, email: &str) {
        for price in [0, 900] {
            let host = format!("host-{id}-{price}");
            crate::test_support::online_listing(c, &host, id, email);
            c.execute(
                "UPDATE online_client_listings SET cycle_price_minor=?2 WHERE installation_id=?1",
                params![host, price],
            )
            .unwrap();
        }
    }
    let state = published().await;
    let mut counts = Vec::new();
    let mut catalog_counts = Vec::new();
    let mut list_counts = Vec::new();
    for size in [1, 10] {
        let ranked = if size == 1 { 1 } else { 2 };
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        {
            let mut c = state.store.conn.lock().await;
            c.query_log = None;
            if size == 1 {
                clients(&c, "seller", "seller@example.org");
            }
            for n in 1..size {
                let seller = offers::Seller {
                    id: format!("private-{n}"),
                    email: format!("owner-{n}@example.com"),
                };
                let key = format!("internal-{n}");
                c.execute(
                    "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
                     VALUES(?1,?2,?3,?3,?3)",
                    params![seller.id, seller.email, time(T).unwrap()],
                ).unwrap();
                clients(&c, &seller.id, &seller.email);
                share(&c, &key);
                custom_source::relay(&c, &key);
                c.execute(
                    "UPDATE shares SET owner_email=?2, subdomain=?3 WHERE share_id=?1",
                    params![key, seller.email, format!("public-{n}")],
                )
                .unwrap();
                offers::create(&c, &seller, &key, &TERMS, T).unwrap();
            }
            if size > 1 {
                c.execute(
                    "UPDATE share_daily_offers SET created_ms=?1",
                    params![now() - DAY_MS],
                )
                .unwrap();
                alive(&c, now());
                generate_conn(&c, Utc::now() + chrono::Duration::seconds(1), None).unwrap();
                c.execute(
                    "UPDATE market_provider_profiles SET status='paused' WHERE user_id='private-1'",
                    [],
                )
                .unwrap();
            }
            // The original seller moves from first of one to second of two.
            c.execute(
                "UPDATE market_provider_rank_entries AS e SET rank_state='ranked',
                rank_position=CASE WHEN p.user_id='seller' THEN ?1 ELSE 1 END
                FROM market_provider_profiles p WHERE p.id=e.market_provider_id
                AND p.user_id IN ('seller','private-1')
                AND e.generation_id=(SELECT id FROM market_provider_rank_generations
                    WHERE state='published' ORDER BY published_at DESC LIMIT 1)",
                params![ranked],
            )
            .unwrap();
            c.query_log = Some(log.clone());
        }
        *state.store.market_provider_offers.lock().await = Default::default();
        let (first, second) = tokio::join!(get(&state, "/offers"), get(&state, "/offers"));
        let page = body(first).await;
        assert_eq!(page, body(second).await);
        assert_eq!(page["offers"].as_object().unwrap().len(), size);
        assert_eq!(page["clients"].as_object().unwrap().len(), size);
        {
            let mut sql = log.lock().unwrap();
            assert_eq!(
                sql.iter()
                    .filter(|q| q.contains("market_supplier_access_policies"))
                    .count(),
                2
            );
            assert_eq!(
                sql.iter()
                    .filter(|q| q.contains("token_market_verifications"))
                    .count(),
                1
            );
            counts.push(sql.len());
            sql.clear();
        }
        state.store.share_daily_catalog.lock().await.clear();
        let shop = catalog(&state).await;
        {
            let mut sql = log.lock().unwrap();
            assert_eq!(
                sql.iter()
                    .filter(|q| q.contains("market_provider_rank_entries"))
                    .count(),
                1
            );
            catalog_counts.push(sql.len());
            sql.clear();
        }
        let list = body(get(&state, "").await).await;
        list_counts.push(log.lock().unwrap().len());
        assert_eq!(list["generation"]["rankedCount"], ranked);
        let items = shop["items"].as_array().unwrap();
        assert_eq!(items.len(), size);
        assert!(
            items
                .iter()
                .any(|item| item["sellerProfile"]["rankPosition"] == ranked)
        );
        for item in items {
            let profile = &item["sellerProfile"];
            check_profile(profile);
            let id = profile["id"].as_str().unwrap();
            let public = list["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == id)
                .unwrap();
            assert!(
                page["offers"][id]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|o| o["id"] == item["id"])
            );
            for key in ["id", "displayName", "official", "rankPosition"] {
                assert_eq!(profile[key], public[key], "{key}");
            }
            assert_eq!(
                profile.get("rankPosition").is_some(),
                public["rankState"] == "ranked"
            );
            if public["rankState"] == "ranked" {
                assert_eq!(profile["rankedCount"], list["generation"]["rankedCount"]);
            }
        }
        let text = shop.to_string();
        for private in [
            "@",
            "user_id",
            "userId",
            "\"seller\"",
            "private-",
            "client-a",
            "installationId",
        ] {
            assert!(!text.contains(private), "{private}");
        }
    }
    assert_eq!(counts[0], counts[1]);
    assert_eq!(catalog_counts[0], catalog_counts[1]);
    assert_eq!(list_counts[0], list_counts[1]);
}

#[test]
fn monthly_price_uses_the_first_purchasable_amount_or_the_whole_share() {
    let (c, whole, _) = whole_share::rented();
    c.execute(
        "UPDATE share_daily_offers SET total_daily_usd=45 WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    let items = supply::for_seller(&c, "seller", T, true).unwrap();
    assert_eq!(items.len(), 2);
    assert!(items.iter().any(|item| item.whole));
    for item in items {
        let amount = if item.whole {
            assert_eq!(item.id, whole);
            assert_eq!(item.monthly_units, units(45 * USD));
            item.total_daily_usd
        } else {
            assert_eq!(item.min_daily_usd, 30);
            orders::choices(item.min_daily_usd, item.available_daily_usd)
                .pop()
                .unwrap()
        };
        let shop = views::catalog(&c, None, amount, None, T).unwrap();
        let row = shop["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == item.id)
            .unwrap();
        assert_eq!(item.monthly_units, row["monthlyUnits"]);
    }
}
