use super::*;
use crate::{
    database_lock::DatabaseLock,
    model_price_catalog::PricingCatalog,
    model_pricing::{ContextTier, ServiceTier},
    share_value_pricing::ValueTokens,
    store::share_value_quotas::owner_prices::{OwnerRates, owner_model_price},
};
use day_usage::log;

fn prices() -> PricingCatalog {
    let mut price = owner_model_price(
        "actual",
        "",
        &OwnerRates {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: 100_000,
            cache_write_5m: 3_000_000,
            cache_write_1h: Some(4_000_000),
        },
    );
    price.long_context_threshold = Some(1_000_000);
    for tier in ServiceTier::LEGACY {
        let mut rates = price.rates[&(tier, ContextTier::Base)];
        rates.input_micros_per_1m *= 2;
        price.rates.insert((tier, ContextTier::Long), rates);
    }
    price
        .rates
        .get_mut(&(ServiceTier::Priority, ContextTier::Base))
        .unwrap()
        .output_micros_per_1m = 5_000_000;
    PricingCatalog::for_tests(vec![price])
}

fn token(c: &Connection) {
    // Real columns and usage format, without needing a hold or running settlement.
    c.execute_batch("CREATE TEMP TABLE token_market_orders AS SELECT * FROM main.token_market_orders LIMIT 0;
        CREATE UNIQUE INDEX orders_id ON token_market_orders(id);
        CREATE INDEX token_market_orders_history ON token_market_orders(started_ms DESC);
        CREATE INDEX token_market_orders_buyer ON token_market_orders(buyer,started_ms DESC);
        CREATE TEMP TABLE token_market_contracts AS SELECT * FROM main.token_market_contracts LIMIT 0;
        CREATE TEMP TABLE token_market_attempts AS SELECT * FROM main.token_market_attempts LIMIT 0;
        INSERT INTO token_market_attempts(id,order_id) VALUES('try-1','order'),('try-2','order');").unwrap();
    let usage = ValueTokens {
        fresh_input: 1_000_000,
        ..Default::default()
    };
    c.execute("INSERT INTO token_market_orders(id,buyer,started_ms,status,model,terms_json,usage_json,attempt_id)
        VALUES('order','ann',?1,'success','actual','{}',?2,'try-2'),
              ('failed','ann',?1,'failed','actual','{}',?2,NULL),
              ('other','bob',?1,'success','actual','{}',?2,NULL)",
        params![T, json!(usage).to_string()]).unwrap();
    c.execute(
        "INSERT INTO token_market_contracts(order_id,version,decision_json) VALUES('order',2,?1)",
        params![json!({"usage": ValueTokens{output: 1_000_000,..Default::default()}}).to_string()],
    )
    .unwrap();
}

#[tokio::test]
async fn successful_orders_replace_all_attempt_receipts_and_use_the_buyers_identity() {
    let (c, _) = market();
    token(&c);
    for id in [
        "try-1",
        "try-2",
        "order",
        "failed",
        "direct",
        "gateway",
        "rented",
        "probe",
        "error",
        "interrupted",
    ] {
        log(&c, id, T, "actual", 1_000_000);
    }
    log(&c, "no-price", T, "unknown", 1_000_000);
    c.execute_batch("UPDATE share_request_logs SET is_health_check=1 WHERE request_id='probe';
        UPDATE share_request_logs SET status_code=500 WHERE request_id='error';
        UPDATE share_request_logs SET is_streaming=1,stream_status='incomplete' WHERE request_id='interrupted';").unwrap();
    let conn = DatabaseLock::new(c);
    for (who, expected) in [(Some(buyer("ann")), 5), (Some(buyer("bob")), 1), (None, 6)] {
        let mut cost = 0;
        guidance::scan(&conn, &prices(), who.as_ref(), T, T + DAY_MS, |s| {
            assert_eq!(s.model, "actual");
            assert!(["ann@example.org", "bob@example.org"].contains(&s.user.as_str()));
            cost += s.picos;
        })
        .await
        .unwrap();
        assert_eq!(cost, quota_picos(expected));
    }
}

#[tokio::test]
async fn daily_sums_keep_each_requests_context_tier_and_cache_ttl() {
    let (c, _) = market();
    // Two base calls together exceed the long threshold. Only the third is long.
    for id in ["base1", "base2", "long"] {
        log(&c, id, T, "ACTUAL", 1_000_000);
    }
    log(&c, "cache", T, "actual", 0);
    c.execute_batch("UPDATE share_request_logs SET cache_read_tokens=1 WHERE request_id='long';
        UPDATE share_request_logs SET output_tokens=1000000,effective_service_tier='fast',
        cache_creation_tokens=3,cache_creation_5m_tokens=1,cache_creation_1h_tokens=1 WHERE request_id='cache';").unwrap();
    let mut cost = 0;
    let mut groups = 0;
    guidance::scan(
        &DatabaseLock::new(c),
        &prices(),
        Some(&buyer("ann")),
        T,
        T + DAY_MS,
        |s| {
            groups += 1;
            cost += s.picos;
        },
    )
    .await
    .unwrap();
    assert_eq!(groups, 3);
    assert_eq!(cost, quota_picos(9) + 100_000 + 11_000_000);
}

#[test]
fn own_queries_seek_the_existing_email_and_buyer_ranges() {
    let (c, _) = market();
    for (source, table, index, column) in [
        (
            guidance::Source::Share,
            "share_request_logs",
            "idx_share_request_logs_user_email_created",
            "user_email=? AND created_at",
        ),
        (
            guidance::Source::Token,
            "token_market_orders",
            "token_market_orders_buyer",
            "buyer=? AND started_ms",
        ),
    ] {
        let plan = rows(
            &c,
            &format!("EXPLAIN QUERY PLAN {}", source.sql(true)),
            params!["ann@example.org", 0, 0, T, DAY_MS, 0, T],
            |r| r.get::<_, String>(3),
        )
        .unwrap();
        assert!(
            plan.iter().any(|s| s.contains(&format!("SEARCH {table}"))
                && s.contains(index)
                && s.contains(column)),
            "{plan:?}"
        );
        assert!(
            !plan.iter().any(|s| s.contains(&format!("SCAN {table}"))),
            "{plan:?}"
        );
    }
}

#[tokio::test]
async fn usual_uses_positive_complete_days_and_rounds_the_nearest_rank_up_once() {
    let (c, _) = market();
    let end = day_of(T) * DAY_MS;
    for (ago, input) in [
        (14, 1),
        (11, 20_000_000),
        (3, 70_000_001),
        (2, 99_000_000),
        (1, 35_000_000),
        (0, 100_000_000),
        (15, 100_000_000),
        (7, 0),
    ] {
        // Output at $2/M. Use a separate small input for a fractional amount.
        log(
            &c,
            &ago.to_string(),
            end - ago * DAY_MS,
            "actual",
            input % 2,
        );
        c.execute(
            "UPDATE share_request_logs SET output_tokens=?1 WHERE request_id=?2",
            params![input / 2, ago.to_string()],
        )
        .unwrap();
    }
    log(&c, "unpriced", end - DAY_MS, "unknown", 1_000_000);
    let conn = DatabaseLock::new(c);
    let who = buyer("ann");
    let prices = prices();
    let read = || guidance::usual(&conn, &prices, &who, T);
    assert_eq!(
        read().await.unwrap(),
        json!({"usedPicos":["1000000","20000000000000","70000001000000","99000000000000","35000000000000"],"dailyUsd":75})
    );
    assert_eq!(
        guidance::usual(&conn, &prices, &buyer("bob"), T)
            .await
            .unwrap()["usedPicos"],
        json!([])
    );
    conn.lock()
        .await
        .execute("UPDATE share_daily_policy SET min_daily_usd=100", [])
        .unwrap();
    assert_eq!(read().await.unwrap()["dailyUsd"], 100);
    conn.lock().await.execute("UPDATE share_request_logs SET user_email='bob@example.org' WHERE request_id IN ('1','2','3')",[]).unwrap();
    assert!(read().await.unwrap()["dailyUsd"].is_null());
    assert_eq!(
        guidance::usual(&conn, &prices, &buyer("bob"), T)
            .await
            .unwrap()["dailyUsd"],
        100
    );
}

#[tokio::test]
async fn usual_is_private_and_only_accepts_the_signed_in_identity() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    let state = proxy_test_state(&proxy_test_config("daily-usual"), Default::default());
    {
        let c = state.store.conn.lock().await;
        let session = crate::market_finance_auth::test_session(&c, "buyer");
        c.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            params![crate::store::hash_token("signed"), session.session_id],
        )
        .unwrap();
    }
    for (token, status) in [("bad", 401), ("signed", 200)] {
        let request = axum::http::Request::builder()
            .uri("/v1/share-daily/me/usual?buyer=other")
            .header("authorization", format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        let response = tower::ServiceExt::oneshot(router().with_state(state.clone()), request)
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        if status == 200 {
            let body = axum::body::to_bytes(response.into_body(), 2048)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({"usedPicos":[],"dailyUsd":null})
            );
        }
    }
}

#[tokio::test]
async fn raw_pages_release_the_lock_and_keep_ties_even_after_a_page_of_failures() {
    let (c, _) = market();
    token(&c);
    c.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<800)
        INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
            app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,
            cache_read_tokens,cache_creation_tokens,is_streaming,user_email,created_at)
        SELECT 'log-'||i,'a','s','s','p','p','codex','actual','actual',iif(i<=256,500,200),1,
            1000000,0,0,0,0,'ann@example.org',?1 FROM n",params![T/1000]).unwrap();
    c.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<800)
        INSERT INTO token_market_orders(id,buyer,started_ms,status,model,terms_json,usage_json)
        SELECT 'token-'||i,'ann',started_ms,iif(i>544,'failed','success'),model,terms_json,usage_json
        FROM n,token_market_orders WHERE id='order'",[]).unwrap();
    let conn = DatabaseLock::new(c);
    for who in [None, Some(buyer("ann"))] {
        let mut count = 0;
        let mut cost = 0;
        guidance::scan(&conn, &prices(), who.as_ref(), T, T + DAY_MS, |s| {
            assert!(conn.try_lock().is_ok());
            assert!(s.requests <= 256);
            count += s.requests;
            cost += s.picos;
        })
        .await
        .unwrap();
        let extra = i64::from(who.is_none());
        assert_eq!(count, 2 * 544 + 1 + extra);
        assert_eq!(cost, quota_picos(count + 1));
    }
}

#[tokio::test]
async fn hourly_counts_distinct_five_minute_slots_then_takes_the_user_day_median() {
    let (c, _) = market();
    let users = ["ann@example.org", "bob@example.org", "seller@example.org"];
    let add = |c: &Connection, day: usize, n: usize, email: &str| {
        for slot in 0..n {
            let id = format!("slot-{day}-{slot}");
            let at = T - (day as i64) * DAY_MS + (slot as i64) * 5 * MINUTE_MS;
            log(c, &id, at, "actual", 1_000_000);
            c.execute(
                "UPDATE share_request_logs SET user_email=?1 WHERE request_id=?2",
                params![email, id],
            )
            .unwrap();
        }
    };
    for day in 0..9 {
        add(&c, day, 6, users[day % 3]);
        // All these extra calls fall into the first slot, not additional minutes.
        for i in 0..day {
            let id = format!("extra-{day}-{i}");
            log(&c, &id, T - day as i64 * DAY_MS + 1, "actual", 1_000_000);
            c.execute(
                "UPDATE share_request_logs SET user_email=?1 WHERE request_id=?2",
                params![users[day % 3], id],
            )
            .unwrap();
        }
    }
    add(&c, 10, 5, users[2]);
    add(&c, 15, 6, users[0]);
    let conn = DatabaseLock::new(c);
    let prices = prices();
    let read = || guidance::hourly(&conn, &prices, T + HOUR_MS);
    assert!(read().await.unwrap().is_empty());
    add(&*conn.lock().await, 9, 6, users[0]);
    // Ten half-hour days cost 6,6,7,...14. The middle pair costs 9 and 10.
    assert_eq!(
        read().await.unwrap(),
        vec![json!({"model":"actual","usdPerHour":19.0})]
    );
    conn.lock()
        .await
        .execute(
            "UPDATE share_request_logs SET user_email=?1 WHERE user_email=?2",
            params![users[0], users[2]],
        )
        .unwrap();
    assert!(read().await.unwrap().is_empty());
}

#[tokio::test]
async fn catalog_uses_only_a_finished_public_snapshot_and_never_waits_for_it() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    let state = proxy_test_state(&proxy_test_config("daily-hours"), Default::default());
    let cache = &state.store.share_daily_hourly;
    let ask = || async {
        // Guests share one page for five seconds; read a fresh one each time.
        state.store.share_daily_catalog.lock().await.clear();
        let req = axum::http::Request::builder()
            .uri("/v1/share-daily/catalog")
            .header("authorization", "Bearer guest")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = tower::ServiceExt::oneshot(router().with_state(state.clone()), req)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    assert!(ask().await.get("hourly").is_none());
    let row = json!({"model":"actual","usdPerHour":17.0});
    {
        let mut writing = cache.write().unwrap();
        *writing = (now(), vec![row.clone()]);
        assert!(guidance::cached(&state.store, now()).is_empty());
    }
    // No time index on this shadow table. The worker will fail, never the catalog.
    state.store.conn.lock().await.execute_batch(
        "CREATE TEMP TABLE token_market_orders AS SELECT * FROM main.token_market_orders LIMIT 0;").unwrap();
    let view = ask().await;
    assert_eq!(view["hourly"], json!([row]));
    assert!(view.get("usedPicos").is_none());
    assert!(
        guidance::hourly(&state.store.conn, &prices(), now())
            .await
            .is_err()
    );
    cache.write().unwrap().0 -= 2 * HOUR_MS;
    assert!(ask().await.get("hourly").is_none());
}

#[test]
fn hourly_models_follow_the_same_product_and_request_filter_as_plan_advice() {
    let (c, _) = market();
    let prices = vec![
        json!({"model":"gpt-old","usdPerHour":10.}),
        json!({"model":"claude-opus-5-6","usdPerHour":18.}),
        json!({"model":"openai/gpt-6.3-astra","usdPerHour":27.}),
    ];
    let runtime = json!({"codex":{"app":"codex","kind":"openai","modelPolicy":{
        "mode":"passthrough","requestFilter":{"mode":"denylist","models":["gpt-old"]}}}});
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1 WHERE share_id=?2",
        params![runtime.to_string(), SHARE],
    )
    .unwrap();
    let mut models = guidance::Capabilities::new();
    let mut view = views::catalog_with_models(&c, None, 30, None, T, Some(&mut models))
        .unwrap()
        .view;
    guidance::attach(&mut view, prices, models);
    assert_eq!(
        view["items"][0]["hourlyModels"],
        json!(["openai/gpt-6.3-astra"])
    );
    assert!(!view.to_string().contains("denylist"));
}
