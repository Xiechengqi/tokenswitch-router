use super::*;

pub(super) fn fresh() -> Connection {
    let c = crate::test_support::database().unwrap();
    c.execute("UPDATE token_market_settings SET enabled=1", [])
        .unwrap();
    let at = time(T).unwrap();
    c.execute("INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at) VALUES('s','seller@example.org',?1,?1,?1)",params![at]).unwrap();
    crate::market_provider_identity::ensure_market_provider_identity_tx(
        &c,
        Some("s"),
        "seller@example.org",
        &at,
    )
    .unwrap();
    catalog(&c);
    c
}

pub(super) fn willing(pool: &str) -> Offer {
    let mut o = offer(pool, pool);
    o.allow_trial = true;
    o
}

pub(super) fn buy(
    c: &Connection,
    api: Api,
    key: &str,
    offers: &[Offer],
    ts: i64,
) -> Result<Attempt> {
    buy_as(c, "b", api, key, offers, ts)
}
fn buy_as(
    c: &Connection,
    buyer: &str,
    api: Api,
    key: &str,
    offers: &[Offer],
    ts: i64,
) -> Result<Attempt> {
    let t = terms(c);
    atomic(c, |c| buy_tx(c, buyer, api, key, offers, ts, &t))
}
fn buy_tx(
    c: &Connection,
    buyer: &str,
    api: Api,
    key: &str,
    offers: &[Offer],
    ts: i64,
    t: &pricing::Terms,
) -> Result<Attempt> {
    let mut offers = offers.to_vec();
    for o in &mut offers {
        o.binding.api = api;
    }
    let funding = trial::funding(
        c,
        buyer,
        ts,
        false,
        trial::Supply::Evaluated {
            offers: &mut offers,
            required_search: false,
        },
    )?;
    let id = begin_with_ceiling_tx(
        c,
        &Purchase {
            api,
            buyer,
            key,
            idem: &Uuid::new_v4().to_string(),
            hash: "hash",
            model: MODEL,
            terms: t,
            deadline: ts + 600000,
            bounds: BOUNDS,
        },
        ts,
        None,
        &funding,
        None,
        None,
    )?;
    let a = allocate_tx(c, &id, &offers, None, ts, &any)?;
    c.execute(
        "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
        params![a.id, ts],
    )?;
    Ok(a)
}

fn value(c: &Connection, id: &str) -> i64 {
    c.query_row(
        "SELECT trial_value_units FROM token_market_orders WHERE id=?1 AND payout IS NULL",
        params![id],
        |r| r.get(0),
    )
    .unwrap()
}

fn low(r: Result<Attempt>, why: Value) {
    let AppError::Coded {
        code,
        details,
        status,
        ..
    } = r.unwrap_err()
    else {
        panic!("expected 402")
    };
    assert_eq!(code, "token_market_balance_low");
    assert_eq!(status, axum::http::StatusCode::PAYMENT_REQUIRED);
    assert_eq!(details["trial"], why);
}

#[tokio::test]
async fn no_supply_counts_once_per_request_before_and_after_using_the_trial() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use axum::{body::Body, extract::Request, http::header};

    let state = proxy_test_state(&proxy_test_config("trial-shortage"), Default::default());
    let c = fresh();
    let (_, key) = keys::create_tx(
        &c,
        &state.store.token_market_keys,
        "b",
        rules(None, "day"),
        now(),
    )
    .unwrap();
    *state.store.conn.lock().await = c;
    for count in 1..=2 {
        let req = Request::builder()
            .uri("/v1/responses")
            .method("POST")
            .header("x-api-key", &key)
            .header(header::ACCEPT_LANGUAGE, "zh-CN")
            .body(Body::from(
                json!({"model": MODEL, "input":"hi"}).to_string(),
            ))
            .unwrap();
        let response = inference::handle(state.clone(), req).await;
        assert_eq!(response.status(), 503);
        assert!(!response.headers().contains_key(header::RETRY_AFTER));
        let bytes = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], "model_temporarily_unavailable");
        assert_eq!(body["details"], json!({"reason":"no_supply"}));
        assert!(body["message"].as_str().unwrap().starts_with(&format!(
            "目前没有卖家能提供 {MODEL}。可为这把密钥设置备用模型"
        )));
        let c = state.store.conn.lock().await;
        let refusals: i64 = c.query_row(
            "SELECT sum(requests) FROM token_market_refusals WHERE model=?1 AND reason='model_temporarily_unavailable'",
            params![MODEL], |r| r.get(0),
        ).unwrap();
        assert_eq!(refusals, count);
        if count == 1 {
            let ts = now();
            let a = buy(&c, Api::Responses, "web", &[willing("a")], ts).unwrap();
            settle_tx(&c, &a.order, complete(25000), ts + 1).unwrap();
            assert_eq!(value(&c, &a.order), trial::LIMIT);
        }
    }
}

#[test]
fn checked_empty_supply_skips_search_payment_but_keeps_the_in_flight_limit() {
    let c = fresh();
    let check = |required_search| {
        trial::funding(
            &c,
            "b",
            T,
            false,
            trial::Supply::Evaluated {
                offers: &mut Vec::new(),
                required_search,
            },
        )
    };
    assert!(matches!(check(true), Ok(trial::Funding::Out(0))));
    for pool in ["a", "b"] {
        buy(&c, Api::Responses, "web", &[willing(pool)], T).unwrap();
    }
    assert!(matches!(check(false), Err(AppError::Coded {
        status: axum::http::StatusCode::TOO_MANY_REQUESTS,
        code: trial::BUSY, details, ..
    }) if details["retryAfterSeconds"] == 1));
}

#[test]
fn paid_only_supply_distinguishes_unavailable_and_used_trials() {
    let c = fresh();
    let paid_only = [offer("paid", "paid")];
    low(
        buy(&c, Api::Responses, "web", &paid_only, T),
        json!("none_available"),
    );
    let a = buy(&c, Api::Responses, "web", &[willing("a")], T).unwrap();
    settle_tx(&c, &a.order, complete(25000), T + 1).unwrap();
    low(
        buy(&c, Api::Responses, "web", &paid_only, T + 2),
        json!("used"),
    );
}

#[test]
fn account_is_shared_by_web_and_keys_and_topup_restores_normal_billing() {
    let c = fresh();
    let (k, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", rules(None, "day"), T).unwrap();
    let call = |key: &str, ts| buy(&c, Api::Responses, key, &[willing("a")], ts);
    let a = call(&k, T).unwrap();
    let idem: String = c
        .query_row("SELECT idem FROM token_market_orders", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        replay_tx(&c, "b", &idem, "hash").unwrap().unwrap()["orderId"],
        a.order
    );
    settle_tx(&c, &a.order, complete(25001), T + 1).unwrap();
    settle_tx(&c, &a.order, complete(1), T + 2).unwrap();
    assert!(value(&c, &a.order) > MINIMUM);
    assert_eq!(billed(&c, &a.order), (0, 0, 0));
    low(call("web", T + 2), json!("used"));
    assert!(claim_tx(&c, "b", &a.order, "unavailable", "missing answer", T + 2).is_err());
    assert!(payout_tx(&c, &a.order, "router", "credited", "", T + MATURITY_MS).is_err());
    for table in [
        "market_journal_transactions",
        "market_wallet_accounts",
        "token_market_carry",
        "token_market_claims",
    ] {
        assert_eq!(
            c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    wallet::reconcile_wallet_tx(&c, "b").unwrap();
    wallet::credit_verified_topup_tx(&c, "b", "topup", 10, "proof", &time(T).unwrap()).unwrap();
    let paid = call(&k, T + 3).unwrap();
    assert!(matches!(
        call("web", T + 4),
        Err(AppError::Coded {
            status: axum::http::StatusCode::TOO_MANY_REQUESTS,
            code: "token_market_balance_busy",
            ..
        })
    ));
    settle_tx(&c, &paid.order, complete(1000), T + 5).unwrap();
    assert!(billed(&c, &paid.order).1 > 0);
    low(call("web", T + 6), Value::Null);
}

#[test]
fn trial_respects_key_reservations_and_price_caps_without_charging_the_key() {
    let c = fresh();
    let vault = KeyVault::for_test();
    let (key, _) = keys::create_tx(&c, &vault, "b", rules(Some(MINIMUM), "day"), T).unwrap();
    let call = |key: &str, ts| buy(&c, Api::Responses, key, &[willing("a")], ts);
    let a = call(&key, T).unwrap();
    assert_eq!(call(&key, T + 1).unwrap_err().code(), Some(keys::BUSY));
    let mut limited = rules(None, "day");
    limited.max_coefficient_ppm = Some(Some(50_000));
    let (second, _) = keys::create_tx(&c, &vault, "b", limited, T + 2).unwrap();
    assert_eq!(
        call(&second, T + 3).unwrap_err().code(),
        Some("token_market_price_limit")
    );
    assert_eq!(
        c.query_row("SELECT count(*) FROM market_wallet_holds", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    settle_tx(&c, &a.order, complete(1000), T + 4).unwrap();
    assert_eq!(keys::spent_tx(&c, &key, 0).unwrap(), 0);
    assert!(call(&key, T + 5).is_ok());
}

#[test]
fn parallel_admissions_share_two_execution_slots_and_delivery_frees_one_before_recovery() {
    let c = fresh();
    let t = terms(&c);
    let orders = std::sync::Mutex::new(Vec::new());
    let results = concurrent_writes::<10, _>(&c, |w, _| {
        let a = buy_tx(w, "b", Api::Responses, "web", &[willing("a")], T, &t)?;
        orders.lock().unwrap().push(a);
        Ok(())
    });
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        2,
        "{results:?}"
    );
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(e) if e.code() == Some(trial::BUSY)))
            .count(),
        8
    );
    let orders = orders.into_inner().unwrap();
    let a = &orders[0];
    evidence::create(&c, &a.order).unwrap();
    seal(&c, a);
    let call = |ts| buy(&c, Api::Responses, "web", &[willing("a")], ts);
    let third = call(T + 150).unwrap();
    assert_eq!(call(T + 151).unwrap_err().code(), Some(trial::BUSY));
    worker::release(&c, T + 200).unwrap();
    assert_eq!(value(&c, &orders[1].order), 0);
    assert_eq!(reason(&c, &third.order).0, "interrupted");
    assert_eq!(
        c.query_row(
            "SELECT status FROM token_market_orders WHERE id=?1",
            params![a.order],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "awaiting_usage"
    );
    receipt(&c, a, 1, 1000, T + 300);
    evidence::settle(&c, &a.order, T + 300101).unwrap();
    assert_eq!(value(&c, &a.order), 51148);
    let b = call(T + 400000).unwrap();
    assert!(expire_tx(&c, &b.order, T + 1000000).unwrap());
    assert_eq!(value(&c, &b.order), 0);
    low(call(T + 7 * 86_400_000), json!("used"));
}

fn reserved(c: &Connection, a: &Attempt) -> i64 {
    c.query_row(
        "SELECT trial_reserve_units FROM token_market_orders WHERE id=?1",
        params![a.order],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn five_deliveries_and_one_execution_fill_the_six_unsettled_slots() {
    let c = fresh();
    let call = |ts| buy(&c, Api::Responses, "web", &[willing("a")], ts);
    let mut pending = Vec::new();
    let usage = json!({"input_tokens":10000,"input_tokens_details":{"cached_tokens":8000},"output_tokens":1000});
    for i in 0..5 {
        let a = call(T + i * 10).unwrap();
        deliver_usage(&c, &a, usage.clone(), T + i * 10 + 1);
        assert_eq!(reserved(&c, &a), 51148);
        assert_eq!(value(&c, &a.order), 0);
        pending.push(a);
    }
    let sixth = call(T + 50).unwrap();
    assert_eq!(call(T + 51).unwrap_err().code(), Some(trial::BUSY));
    deliver_usage(&c, &sixth, usage, T + 52);
    assert_eq!(call(T + 53).unwrap_err().code(), Some(trial::BUSY));
    evidence::settle(&c, &pending[0].order, T + 3000).unwrap();
    assert_eq!(value(&c, &pending[0].order), 51148);
    assert!(call(T + 3001).is_ok());
}

fn deliver_usage(c: &Connection, a: &Attempt, usage: Value, ts: i64) {
    let mut obs = delivery::Observer::default();
    let doc = json!({"status":"completed","model":MODEL,
        "output":[{"type":"message","content":[{"text":"ok"}]}],"usage":usage});
    assert!(obs.document(doc.to_string().as_bytes()));
    atomic(c, |c| {
        evidence::create(c, &a.order)?;
        c.execute(
            "UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?2,
            deadline_ms=?2+300000 WHERE id=?1",
            params![a.order, ts],
        )?;
        evidence::deliver(c, a, &obs, ts)
    })
    .unwrap();
}

#[test]
fn terminal_usage_reserves_the_frozen_price_before_the_receipt_arrives() {
    let c = fresh();
    let call = |ts| buy(&c, Api::Responses, "web", &[willing("a")], ts);
    let a = call(T).unwrap();
    assert!(reserved(&c, &a) < trial::LIMIT);
    set_price(&c, MODEL, 1, 2, T + 1000);
    deliver_usage(
        &c,
        &a,
        json!({"input_tokens":0,"input_tokens_details":{"cached_tokens":0},"output_tokens":25000}),
        T + 1100,
    );
    assert_eq!(reserved(&c, &a), trial::LIMIT);
    assert_eq!(value(&c, &a.order), 0);
    assert_eq!(call(T + 1200).unwrap_err().code(), Some(trial::BUSY));
    evidence::settle(&c, &a.order, T + 4000).unwrap();
    assert_eq!(value(&c, &a.order), trial::LIMIT);
    low(call(T + 4100), json!("used"));
}

#[test]
fn missing_or_smaller_observations_keep_the_reservation_and_paid_orders_never_raise_it() {
    for usage in [Value::Null, json!({"input_tokens":1,"output_tokens":1})] {
        let c = fresh();
        let a = buy(&c, Api::Responses, "web", &[willing("a")], T).unwrap();
        let before = reserved(&c, &a);
        assert!(before > 0);
        deliver_usage(&c, &a, usage, T + 100);
        assert_eq!(reserved(&c, &a), before);
    }
    let c = memory(500);
    let a = start(&c, &terms(&c), &[willing("a")], T).unwrap();
    deliver_usage(
        &c,
        &a,
        json!({"input_tokens":0,"input_tokens_details":{"cached_tokens":0},"output_tokens":25000}),
        T + 100,
    );
    assert_eq!(reserved(&c, &a), 0);
    evidence::settle(&c, &a.order, T + 3000).unwrap();
    assert_eq!(billed(&c, &a.order).1, MINIMUM);
}

// The first two calls use MODEL. The queued key calls a different model so
// only a buyer-slot notification can wake it before the ordinary slow check.
pub(super) async fn queued_trial(buyer: &str) -> (crate::ServerState, String) {
    listed_api(buyer, Api::Responses).await
}

pub(super) async fn listed_api(buyer: &str, api: Api) -> (crate::ServerState, String) {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    let state = proxy_test_state(&proxy_test_config("trial-queue"), Default::default());
    let c = fresh();
    let ts = now();
    let at = time(ts).unwrap();
    let market = state.store.market_email.as_ref();
    let (supplier, profile, driver, protocol) = match api {
        Api::Responses | Api::Chat => (
            "codex",
            "codex.openai_api_key",
            "http.openai_responses",
            "open_ai_responses",
        ),
        Api::Messages => (
            "claude",
            "claude.anthropic_api_key",
            "http.anthropic_messages",
            "anthropic_messages",
        ),
        Api::Gemini => (
            "gemini",
            "gemini.google_api_key",
            "http.gemini_native",
            "gemini_native",
        ),
    };
    if api != Api::Responses {
        c.execute(
            "INSERT INTO token_market_api_rules VALUES('',json_object(?1,json_array(?2)))",
            params![supplier, api.id()],
        )
        .unwrap();
    }
    // Isolate buyer wake-ups from concurrent tests using the shared queue.
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES(?1,'queue@example.org',?2,?2,?2)",
        params![buyer, at],
    )
    .unwrap();
    c.execute("INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,client_activated_at)
        VALUES('i','i','linux','1',?1,?1,'fixture',?1)",params![at]).unwrap();
    for (id, trial) in [("free", true), ("paid", false)] {
        let mut share = admission::tests::sample();
        let mut grant = share.user_grants.remove("token@router.test").unwrap();
        grant.email = market.clone();
        grant.effective_operations = Some(vec![]);
        let revision = grant.revision;
        share.user_grants.insert(market.clone(), grant);
        let source = share.market_source.as_mut().unwrap();
        source.profile = profile.into();
        source.driver = driver.into();
        source.protocol = protocol.into();
        source.execution.as_mut().unwrap().apis = vec![api.id().into()];
        let mut provider = share.app_providers.codex.pop().unwrap();
        provider.app = api.app().into();
        provider.provider_type = Some(supplier.into());
        if api == Api::Gemini {
            provider.model_policy = Some(crate::models::ShareProviderModelPolicy::Passthrough {
                request_filter: None,
            });
            let models = ["astra".to_owned()].into();
            let seed = state
                .store
                .catalogs
                .seed_app_catalog(id, "i", 0, api.app(), models);
            seed.await;
        }
        share.bindings.clear();
        share.bindings.insert(api.app().into(), provider.id.clone());
        match api {
            Api::Responses | Api::Chat => share.app_providers.codex.push(provider),
            Api::Messages => share.app_providers.claude.push(provider),
            Api::Gemini => share.app_providers.gemini.push(provider),
        }
        source.listing = Some(id.into());
        let scope = json!([{"api":api,"supplier":supplier,"model":"astra","follow":false,"binding":source.binding}]);
        c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,
            created_ms,applied_ms,grant_revision,consent,allow_trial)
            VALUES(?1,?1,'i','seller@example.org','s',?2,?1,?3,1,2,?4,?5,?6)",
            params![id,market,scope.to_string(),revision,source.consent,trial]).unwrap();
        c.execute("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,app_type,token_limit,parallel_limit,tokens_used,requests_count,share_status,
            created_at,expires_at,updated_at,subdomain,share_access_policy_version,enabled_codex,enabled_claude,enabled_gemini,app_providers_json,bindings_json,user_grants_json,market_source_json)
            VALUES(?1,?1,'i',?1,'seller@example.org',?7,-1,1,0,0,'active',?2,'2099-01-01T00:00:00Z',?2,?1,16,?7='codex',?7='claude',?7='gemini',?3,?4,?5,?6)",
            params![id,at,encode(&share.app_providers).unwrap(),encode(&share.bindings).unwrap(),
                encode(&share.user_grants).unwrap(),encode(&share.market_source).unwrap(),api.app()]).unwrap();
        c.execute(
            "INSERT INTO share_bindings(share_id,app_type,provider_id,gemini_profile_id,gemini_driver_id)
             SELECT ?1,'gemini',?2,?3,?4 WHERE ?5='gemini'",
            params![id, share.bindings[api.app()], profile, driver, api.app()],
        )
        .unwrap();
        let health = crate::store::request_health::evidence_scope_key(&c, id)
            .unwrap()
            .unwrap();
        c.execute("INSERT INTO share_request_health_evidence(share_id,scope_key,last_success_at,last_request_id,last_source,updated_at)
            VALUES(?1,?2,?3,'ok','router_proxy',?3)", params![id,health,ts / 1000]).unwrap();
        // Advertise a route for selection without running an answering backend.
        state
            .proxy
            .set_route(
                id.into(),
                "127.0.0.1:0".into(),
                None,
                Some(id.into()),
                None,
                false,
                1,
                None,
            )
            .await;
    }
    c.execute(
        "INSERT INTO token_market_products VALUES('astra',?1,1,json_object(?2,100000),1)",
        params![MODEL, supplier],
    )
    .unwrap();
    let mut rules = rules(None, "day");
    rules.scope = None;
    let (_, key) = keys::create_tx(&c, &state.store.token_market_keys, buyer, rules, ts).unwrap();
    *state.store.conn.lock().await = c;
    (state, key)
}

pub(super) fn trial_request(key: &str) -> axum::extract::Request {
    axum::extract::Request::builder()
        .uri("/v1/responses")
        .method("POST")
        .header("x-api-key", key)
        .header("accept-language", "zh-CN")
        .body(axum::body::Body::from(r#"{"model":"astra","input":"hi"}"#))
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn third_request_waits_without_the_database_lock_then_gets_a_trial_order() {
    use tokio::time::{Duration, timeout};
    let buyer = "queue-wake";
    let (state, key) = queued_trial(buyer).await;
    let first = {
        let c = state.store.conn.lock().await;
        let a = buy_as(&c, buyer, Api::Responses, "web", &[willing("one")], now()).unwrap();
        buy_as(&c, buyer, Api::Responses, "web", &[willing("two")], now()).unwrap();
        a
    };
    let mut third = inference::handle(state.clone(), trial_request(&key));
    assert!(
        timeout(Duration::from_millis(100), &mut third)
            .await
            .is_err()
    );
    {
        let c = timeout(Duration::from_millis(100), state.store.conn.lock())
            .await
            .unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        deliver_usage(
            &c,
            &first,
            json!({"input_tokens":1,"output_tokens":10}),
            now(),
        );
    }
    // An order ID proves admission independently of the transport outcome.
    let response = third.await;
    let order = response.headers()["x-tokenswitch-order-id"]
        .to_str()
        .unwrap();
    let c = state.store.conn.lock().await;
    assert_eq!(reason(&c, &first.order).0, "awaiting_usage");
    let waited: i64 = c
        .query_row(
            "SELECT a.decision_json->>'waitedMs'
        FROM token_market_orders o JOIN token_market_attempts a ON a.order_id=o.id
        WHERE o.id=?1 AND o.trial_value_units IS NOT NULL AND a.position=1",
            params![order],
            |r| r.get(0),
        )
        .unwrap();
    assert!((100..2000).contains(&waited));
}

#[tokio::test(start_paused = true)]
async fn only_sellers_the_buyer_left_are_refused_without_an_order_until_restored() {
    let buyer = "left-sellers";
    let (state, key) = queued_trial(buyer).await;
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "INSERT INTO token_market_avoided_sellers VALUES(?1,'s',1)",
            params![buyer],
        )
        .unwrap();
    let response = inference::handle(state.clone(), trial_request(&key)).await;
    assert_eq!(response.status(), 503);
    assert!(!response.headers().contains_key("x-tokenswitch-order-id"));
    let bytes = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["details"], json!({"reason":"excluded_sellers"}));
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.starts_with("除了你不再用的卖家，现在没有别人能提供 astra。"));
    assert!(message.contains("?view=usage"));
    {
        let c = state.store.conn.lock().await;
        // The buyer's own choice is not a shortage of sellers.
        assert!(
            c.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM token_market_orders)
                 AND NOT EXISTS(SELECT 1 FROM token_market_refusals)",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        c.execute("DELETE FROM token_market_avoided_sellers", [])
            .unwrap();
    }
    // An order ID proves admission independently of the transport outcome.
    let response = inference::handle(state.clone(), trial_request(&key)).await;
    assert!(response.headers().contains_key("x-tokenswitch-order-id"));
}

#[tokio::test(start_paused = true)]
async fn an_exhausted_admission_budget_distinguishes_buyer_and_seller_capacity() {
    use axum::http::header::RETRY_AFTER;
    use tokio::time::{Duration, Instant};
    for (buyer, status, message) in [
        (
            "queue-limit",
            429,
            "前面的免费试用请求还没结束，请稍等几秒再试。",
        ),
        (
            "queue-cooldown",
            503,
            "能免费试用的卖家都在忙，请稍后重试。",
        ),
        (
            "queue-full",
            503,
            "能免费试用的卖家都在忙，请稍后重试。充值 $0.10 以上可以使用其他卖家。",
        ),
    ] {
        let (state, key) = queued_trial(buyer).await;
        {
            let c = state.store.conn.lock().await;
            match buyer {
                "queue-limit" => {
                    for pool in ["one", "two"] {
                        buy_as(&c, buyer, Api::Responses, "web", &[willing(pool)], now()).unwrap();
                    }
                }
                "queue-cooldown" => {
                    for pool in ["free", "paid"] {
                        rest(&c, pool, now() + 60_000);
                    }
                }
                _ => {
                    // One other buyer occupies the trial seller's only slot.
                    buy(&c, Api::Responses, "web", &[willing("free")], now()).unwrap();
                }
            }
        }
        let start = Instant::now();
        let response = inference::handle(state.clone(), trial_request(&key)).await;
        assert_eq!(start.elapsed(), Duration::from_secs(30));
        assert_eq!(response.status(), status);
        assert!(response.headers().contains_key(RETRY_AFTER));
        let bytes = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["message"], message);
        if status == 429 {
            assert_eq!(body["code"], "token_market_trial_busy");
        } else {
            assert_eq!(body["code"], "model_temporarily_unavailable");
            assert_eq!(body["details"]["trial"], "busy");
        }
    }
}

#[test]
fn seller_limit_spans_listings_and_replacements_and_resets_at_utc_midnight() {
    let c = fresh();
    let mut alt = willing("alt");
    alt.seller = "s2".into();
    let mut own = willing("own");
    own.seller = "b".into();
    let call = |offers: &[Offer], ts| buy(&c, Api::Chat, "web", offers, ts);
    low(call(&[own, offer("no", "no")], T), json!("none_available"));
    c.execute("UPDATE token_market_settings SET trials_enabled=0", [])
        .unwrap();
    low(call(&[willing("a")], T), json!("none_available"));
    c.execute("UPDATE token_market_settings SET trials_enabled=1", [])
        .unwrap();
    for i in 0..10 {
        let buyer = format!("buyer{i}");
        c.execute("INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at) VALUES(?1,?2,?3,?3,?3)",params![buyer,format!("{buyer}@example.org"),time(T).unwrap()]).unwrap();
        let a = buy_as(&c, &buyer, Api::Chat, "web", &[willing("a")], T).unwrap();
        settle_tx(&c, &a.order, complete(25000), T + 1).unwrap();
        assert_eq!(value(&c, &a.order), MINIMUM);
    }
    assert_eq!(
        trial::given(&c, "s", T, None).unwrap(),
        (trial::DAY_LIMIT, 0)
    );
    let next = (T / 86_400_000 + 1) * 86_400_000;
    low(call(&[willing("b")], next - 1), json!("none_available"));
    let a = call(&[willing("b"), alt], next - 1).unwrap();
    assert_eq!(a.offer.seller, "s2");
    settle_tx(&c, &a.order, Outcome::Failed("upstream_error"), next - 1).unwrap();
    assert_eq!(value(&c, &a.order), 0);
    wallet::credit_verified_topup_tx(&c, "buyer0", "topup", 100, "proof", &time(T).unwrap())
        .unwrap();
    let paid = buy_as(&c, "buyer0", Api::Chat, "web", &[willing("a")], next - 1).unwrap();
    settle_tx(&c, &paid.order, complete(100), next - 1).unwrap();
    assert!(billed(&c, &paid.order).1 > 0);
    assert_eq!(call(&[willing("b")], next).unwrap().offer.seller, "s");
}

#[test]
fn stop_uses_the_same_ceiling_and_failure_or_missing_usage_costs_nothing() {
    let c = fresh();
    let call = || buy(&c, Api::Responses, "web", &[willing("a")], T).unwrap();
    let a = call();
    evidence::create(&c, &a.order).unwrap();
    c.execute(
        "UPDATE token_market_attempts SET output_ms=?2 WHERE id=?1",
        params![a.id, T + 1],
    )
    .unwrap();
    assert!(cancel_tx(&c, "b", None, &a.order, T + 2).unwrap());
    assert!(value(&c, &a.order) > 0);
    assert_eq!(billed(&c, &a.order), (0, 0, 0));
    for why in ["missing_usage", "downstream_closed", "stream_error"] {
        let a = call();
        settle_tx(&c, &a.order, Outcome::Interrupted(why), T + 3).unwrap();
        assert_eq!(value(&c, &a.order), 0);
    }
}

#[test]
fn all_three_protocols_settle_streams_and_documents_at_zero_and_keep_measured_usage() {
    for api in [Api::Responses, Api::Chat, Api::Messages] {
        for stream in [false, true] {
            let c = fresh();
            let a = buy(&c, api, "web", &[willing("a")], T).unwrap();
            evidence::create(&c, &a.order).unwrap();
            let mut obs = delivery::Observer::new(api);
            let response = json!({"model":MODEL,"status":"completed","output":[{"type":"message","content":[{"text":"hi"}]}],"usage":{"input_tokens":10000,"input_tokens_details":{"cached_tokens":8000},"output_tokens":1000}});
            let chat = json!({"prompt_tokens":10000,"prompt_tokens_details":{"cached_tokens":8000},"completion_tokens":1000});
            let messages =
                json!({"input_tokens":2000,"cache_read_input_tokens":8000,"output_tokens":1000});
            if stream {
                let frames = match api {
                    Api::Responses => {
                        vec![json!({"type":"response.completed","response":response})]
                    }
                    Api::Chat => vec![
                        json!({"model":MODEL,"choices":[{"delta":{"content":"hi"},"finish_reason":"stop"}]}),
                        json!({"choices":[],"usage":chat}),
                    ],
                    Api::Messages => vec![
                        json!({"type":"message_start","message":{"model":MODEL,"usage":messages}}),
                        json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"hi"}}),
                        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1000}}),
                        json!({"type":"message_stop"}),
                    ],
                    _ => unreachable!(),
                };
                for f in frames {
                    obs.push(format!("data: {f}\n\n").as_bytes());
                }
                if api == Api::Chat {
                    obs.push(b"data: [DONE]\n\n");
                }
            } else {
                let doc = match api {
                    Api::Responses => response,
                    Api::Chat => {
                        json!({"model":MODEL,"choices":[{"message":{"content":"hi"},"finish_reason":"stop"}],"usage":chat})
                    }
                    Api::Messages => {
                        json!({"model":MODEL,"type":"message","content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn","usage":messages})
                    }
                    _ => unreachable!(),
                };
                assert!(obs.document(doc.to_string().as_bytes()));
            }
            assert_eq!(obs.evidence().unwrap().unwrap().output, 1000);
            c.execute("UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?1,deadline_ms=?1+300000",params![T+100]).unwrap();
            evidence::deliver(&c, &a, &obs, T + 100).unwrap();
            assert_eq!(reserved(&c, &a), 51148);
            receipt(&c, &a, 1, 1000, T + 200);
            evidence::settle(&c, &a.order, T + 300101).unwrap();
            assert_eq!(value(&c, &a.order), 51148);
            assert_eq!(billed(&c, &a.order), (0, 0, 0));
            assert_eq!(reason(&c, &a.order).0, "success");
        }
    }
}

#[test]
fn a_held_trial_is_hidden_and_returns_balance_low_without_an_order() {
    for code in ["wallet_projection_mismatch", "token_order_orphan_journal"] {
        let c = fresh();
        assert!(trial::summary(&c, "b", T).unwrap().is_object());
        crate::market_reconcile::case_tx(&c, code, "test", "b", &time(T).unwrap()).unwrap();
        assert!(trial::summary(&c, "b", T).unwrap().is_null());
        low(
            buy(&c, Api::Responses, "web", &[willing("a")], T),
            Value::Null,
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn reviewed_sellers_can_sell_but_cannot_give_new_trials() {
    for code in ["wallet_projection_mismatch", "provider_liability_mismatch"] {
        let c = fresh();
        crate::market_reconcile::case_tx(&c, code, "test", "s", &time(T).unwrap()).unwrap();
        let call = || buy(&c, Api::Responses, "web", &[willing("a")], T);
        low(call(), json!("none_available"));
        assert!(trial::can_give(&c, "other", T, None).unwrap());
        wallet::credit_verified_topup_tx(&c, "b", "topup", 100, "proof", &time(T).unwrap())
            .unwrap();
        let paid = call().unwrap();
        assert_eq!(paid.offer.seller, "s");
        assert!(supply::confirm_seller(&c, &paid.offer, T).unwrap());
    }
}

#[test]
fn a_review_starting_after_trial_admission_blocks_replacement() {
    let c = fresh();
    let a = buy(&c, Api::Responses, "web", &[willing("one")], T).unwrap();
    crate::market_reconcile::case_tx(&c, "journal_unsealed", "journal", "j", &time(T).unwrap())
        .unwrap();
    finish_tx(&c, &a.id, Effect::Neutral, "capacity", Some(429), 0, T + 1).unwrap();
    low(
        allocate_tx(&c, &a.order, &[willing("two")], None, T + 2, &any),
        Value::Null,
    );
}

#[test]
fn a_rental_pause_allows_paid_calls_and_trials() {
    let paid = memory(100);
    let trial = fresh();
    for c in [&paid, &trial] {
        c.execute("UPDATE market_finance_control SET new_orders_paused=1", [])
            .unwrap();
    }
    start(&paid, &terms(&paid), &[willing("a")], T).unwrap();
    buy(&trial, Api::Responses, "web", &[willing("a")], T).unwrap();
}

#[test]
fn paid_calls_still_obey_market_and_buyer_switches() {
    let c = memory(100);
    let t = terms(&c);
    for sql in [
        "UPDATE token_market_settings SET enabled=0",
        "INSERT INTO token_market_blocks VALUES('buyer','b','test')",
    ] {
        c.execute(sql, []).unwrap();
        assert_eq!(
            start(&c, &t, &[willing("a")], T).unwrap_err().code(),
            Some("model_temporarily_unavailable")
        );
        c.execute_batch(
            "UPDATE token_market_settings SET enabled=1;
            UPDATE market_finance_control SET new_orders_paused=0; DELETE FROM token_market_blocks",
        )
        .unwrap();
    }
    start(&c, &t, &[willing("a")], T).unwrap();
}

#[test]
fn disabled_unverified_blocked_and_search_only_cannot_start_a_trial() {
    let c = fresh();
    let t = terms(&c);
    let call = || buy_tx(&c, "b", Api::Responses, "web", &[willing("a")], T, &t);
    for sql in [
        "UPDATE users SET email_verified_at=NULL WHERE id='b'",
        "UPDATE users SET status='disabled' WHERE id='b'",
        "INSERT INTO token_market_blocks VALUES('buyer','b','test')",
    ] {
        c.execute_batch("SAVEPOINT pause").unwrap();
        c.execute(sql, []).unwrap();
        assert!(call().is_err());
        c.execute_batch("ROLLBACK TO pause; RELEASE pause").unwrap();
    }
    let mut offers = vec![willing("a")];
    offers[0].search = Some(10);
    let mut funding = |required_search| {
        trial::funding(
            &c,
            "b",
            T,
            false,
            trial::Supply::Evaluated {
                offers: &mut offers,
                required_search,
            },
        )
    };
    assert!(funding(true).is_err());
    funding(false).unwrap();
    assert!(offers[0].search.is_none());
    assert_eq!(
        c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn trial_retry_cannot_move_to_a_paid_only_listing() {
    let c = fresh();
    let a = buy(&c, Api::Responses, "web", &[willing("a")], T).unwrap();
    finish_tx(&c, &a.id, Effect::Model, "declined", Some(503), 0, T + 1).unwrap();
    assert!(allocate_tx(&c, &a.order, &[offer("b", "b")], None, T + 2, &any).is_err());
    let next = allocate_tx(
        &c,
        &a.order,
        &[offer("b", "b"), willing("c")],
        None,
        T + 2,
        &any,
    )
    .unwrap();
    assert_eq!(next.offer.share, "c");
}

#[test]
fn placeholder_and_frozen_price_are_both_required_by_reconciliation() {
    let c = fresh();
    let a = buy(&c, Api::Responses, "web", &[willing("a")], T).unwrap();
    // A trial can never predate the delivery evidence contract.
    assert!(!verified_tx(&c, &a.order).unwrap());
    evidence::create(&c, &a.order).unwrap();
    assert!(verified_tx(&c, &a.order).unwrap());
    seal(&c, &a);
    receipt(&c, &a, 1, 1000, T + 500);
    evidence::settle(&c, &a.order, T + 5000).unwrap();
    assert!(verified_tx(&c, &a.order).unwrap());
    assert_eq!(
        crate::market_reconcile::audit_finance_tx(&c, &time(T + 6000).unwrap()).unwrap(),
        0
    );
    assert!(
        c.execute("UPDATE token_market_orders SET trial_value_units=NULL", [])
            .is_err()
    );
    c.execute(
        "UPDATE market_wallet_holds SET amount_units=2 WHERE purpose='trial'",
        [],
    )
    .unwrap();
    assert!(!verified_tx(&c, &a.order).unwrap());
    c.execute_batch(
        "DROP TRIGGER token_market_trial_fixed; UPDATE token_market_orders SET trial_value_units=1",
    )
    .unwrap();
    assert!(!reprice_tx(&c, &a.order).unwrap());
}

#[test]
fn trial_keeps_health_but_is_never_a_sale_or_spend_notice() {
    let c = fresh();
    let call = |ts| buy(&c, Api::Responses, "web", &[willing("a")], ts).unwrap();
    let a = call(T);
    assert!(
        control::summary_tx(&c, "buyer", "b", 0, 0)
            .unwrap()
            .is_empty()
    );
    settle_tx(&c, &a.order, complete(1000), T + 1).unwrap();
    assert!(
        c.query_row(
            "SELECT requests=1 AND tokens=1000 AND paid_units=0 AND active=0
        FROM token_market_conversations WHERE buyer='b'",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    let metrics = control::scheduling_summary(&c, T + 1).unwrap();
    assert_eq!(metrics["successful"], 1);
    assert_eq!(metrics["sales"], 0);
    assert!(!spend::notice_balance_current_tx(&c, "b", "token_balance_out", T + 1).unwrap());
    for table in [
        "token_market_daily",
        "token_market_daily_rebuilt",
        "market_notification_outbox",
    ] {
        assert_eq!(
            c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    wallet::credit_verified_topup_tx(&c, "b", "topup", 100, "proof", &time(T).unwrap()).unwrap();
    let paid = call(T + 2);
    settle_tx(&c, &paid.order, complete(1000), T + 3).unwrap();
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM market_notification_outbox WHERE event_kind='market_sold'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(control::scheduling_summary(&c, T + 3).unwrap()["sales"], 1);
    assert_eq!(
        control::summary_tx(&c, "seller", "s", 0, 0).unwrap()[0]["requests"],
        1
    );
}

#[test]
fn buyer_and_seller_see_original_price_but_no_money_or_claims_and_admin_counts_once() {
    let c = fresh();
    let call = |ts| buy(&c, Api::Responses, "web", &[willing("a")], ts).unwrap();
    let a = call(T);
    settle_tx(&c, &a.order, complete(1000), T + 1).unwrap();
    for (user, role) in [("b", "buyer"), ("s", "seller")] {
        let data = control::inspect_ledger(&c, user, role, json!({}), T + 1).unwrap();
        let row = &data["items"][0];
        assert_eq!(row["trialValueUnits"], "34560");
        assert_eq!(row["paidUnits"], "0");
        assert!(row["payout"].is_null());
        assert!(data["daily"].as_array().unwrap().is_empty());
        if role == "buyer" {
            assert_eq!(row["allowedActions"], json!([]));
        }
    }
    assert_eq!(
        trial::summary(&c, "b", T + 1).unwrap()["remainingUnits"],
        (MINIMUM - 34560).to_string()
    );
    assert_eq!(
        trial::summary(&c, "b", T + 1).unwrap()["expiresMs"],
        T + 7 * 86_400_000
    );
    let b = call(T + 2);
    settle_tx(&c, &b.order, complete(100), T + 3).unwrap();
    wallet::credit_verified_topup_tx(&c, "b", "topup", 100, "proof", &time(T).unwrap()).unwrap();
    let paid = call(T + 4);
    settle_tx(&c, &paid.order, complete(1000), T + 5).unwrap();
    assert_eq!(
        trial::stats(&c, T + 6).unwrap(),
        json!({"buyers":1,"orders":2,"converted":1})
    );
    assert_eq!(trial::stats(&c, T + 8 * 86_400_000).unwrap()["buyers"], 0);
}

#[test]
fn seller_switch_does_not_change_the_client_grant_and_old_operations_cannot_reopen_it() {
    let c = fresh();
    c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms,grant_revision)
      VALUES('l','a','i','owner','s','market','pool','[]',1,2,3)",[]).unwrap();
    let change = |seller, op, allow| listing::set_trial(&c, seller, "a", 3, op, allow, T);
    assert!(change("other", "wrong", true).is_err());
    change("s", "on", true).unwrap();
    assert!(
        c.query_row("SELECT allow_trial FROM token_market_listings", [], |r| {
            r.get::<_, bool>(0)
        })
        .unwrap()
    );
    change("s", "off", false).unwrap();
    change("s", "on", true).unwrap();
    assert!(c.query_row("SELECT NOT allow_trial AND scope='[]' AND grant_revision=3 AND applied_ms=2 FROM token_market_listings",[],|r|r.get::<_,bool>(0)).unwrap());
}

#[tokio::test]
async fn every_account_and_global_review_allows_paid_permits_and_replacement() {
    use crate::market_reconcile::{account_and_global_codes, case_tx, finance_hold_tx};
    let (state, raw) = queued_trial("pay").await;
    let network = supply::Snapshot::new(&state).await;
    let (key, price, seed) = {
        let c = state.store.conn.lock().await;
        let at = time(now()).unwrap();
        wallet::credit_verified_topup_tx(&c, "pay", "topup", 5000, "proof", &at).unwrap();
        crate::market_provider_identity::ensure_market_provider_identity_tx(
            &c,
            Some("b"),
            "buyer@example.org",
            &at,
        )
        .unwrap();
        c.execute_batch("UPDATE shares SET owner_email='buyer@example.org' WHERE share_id='paid';
            UPDATE token_market_listings SET owner='buyer@example.org',seller='b' WHERE share_id='paid'").unwrap();
        let key: String = c
            .query_row(
                "SELECT id FROM token_market_keys WHERE buyer='pay'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let a = buy_as(&c, "pay", Api::Responses, "web", &[willing("seed")], now()).unwrap();
        atomic(&c, |c| settle_tx(c, &a.order, complete(100), now())).unwrap();
        // Only the lookup keys of unrelated markets are synthetic. Both the
        // Token order referenced by a case and the payment ledger are real.
        c.execute_batch("
            CREATE TEMP VIEW market_topup_orders AS SELECT 'pay' id,'pay' user_id;
            CREATE TEMP VIEW market_wallet_transfers AS SELECT 'pay' id,'pay' sender_user_id,'s' recipient_user_id;
            CREATE TEMP VIEW market_wallet_pending_transfers AS SELECT * FROM market_wallet_transfers;
            CREATE TEMP VIEW market_transfer_returns AS SELECT 'pay' id,'pay' transfer_id;
            CREATE TEMP VIEW market_financial_request_proofs AS SELECT 'pay' id,'pay' user_id;
            CREATE TEMP VIEW market_voucher_batches AS SELECT 'pay' id,'pay' issuer;
            CREATE TEMP VIEW market_voucher_cards AS SELECT 'pay' id,'pay' batch_id,'pay' holder,NULL redeemed_by,NULL redeemed_from;
            CREATE TEMP VIEW market_voucher_orders AS SELECT 'pay' id,'pay' buyer,'s' seller;
            CREATE TEMP VIEW market_voucher_exports AS SELECT 'pay' id,'pay' holder;
            CREATE TEMP VIEW market_provider_earning_lots AS SELECT 'pay' id,'pay' provider_user_id;
            CREATE TEMP VIEW market_earning_wallet_conversions AS SELECT 'pay' id,'pay' user_id;
            CREATE TEMP VIEW market_earning_conversion_allocations AS SELECT 'pay' conversion_id,'pay' earning_lot_id;
            CREATE TEMP VIEW share_daily_lots AS SELECT 'pay' id,'pay' buyer_user_id,'pay' provider_user_id;
            CREATE TEMP VIEW share_daily_pool_members AS SELECT 'pool' id,'pool' pool_id,'pay' buyer_user_id;
            CREATE TEMP VIEW share_daily_pools AS SELECT 'pool' id,'s' provider_user_id;
            CREATE TEMP VIEW market_platform_contracts AS SELECT *,'share' product_kind,'pay' product_ref,'active' status,'automatic' renewal_policy,0 current_period_sequence FROM share_daily_lots;
            CREATE TEMP VIEW market_platform_service_evidence AS SELECT 'pay' id,'pay' contract_id;
            CREATE TEMP VIEW share_addon_orders AS SELECT 'pay' id,'pay' contract_id;
            CREATE TEMP VIEW client_market_terminations AS SELECT * FROM share_daily_lots;
            CREATE TEMP VIEW share_market_terminations AS SELECT * FROM share_daily_lots;").unwrap();
        (key, terms(&c), a.order)
    };
    let mut pool = false;
    for code in account_and_global_codes() {
        let mut c = state.store.conn.lock().await;
        let ts = now();
        let deadline = ts + 600_000;
        let object = match code {
            "token_order_mismatch" => &seed,
            "share_daily_mismatch" if std::mem::replace(&mut pool, true) => "pool",
            _ => "pay",
        };
        case_tx(&c, code, "test", object, &time(ts).unwrap()).unwrap();
        assert!(finance_hold_tx(&c, "pay").unwrap().is_some(), "{code}");
        let before = wallet::wallet_snapshot_tx(&c, "pay")
            .unwrap()
            .available_units;
        let p = supply::products(&c)
            .unwrap()
            .into_iter()
            .find(|p| p.model == "astra")
            .unwrap()
            .variant(Api::Responses)
            .unwrap();
        let shares =
            crate::store::matching_shares(&c, None, Some(&state.store.market_email)).unwrap();
        let offers = supply::evaluate(
            &c,
            &state.store,
            &network,
            &shares,
            &p,
            ts,
            supply::View::Dispatch,
        )
        .unwrap()
        .offers;
        assert_eq!(offers.len(), 2, "{code}");
        let choose = |c: &Connection, order: &str| {
            require_buyer_tx(c, "pay")?;
            allocate_tx(c, order, &offers, None, ts, &|o| {
                supply::confirm_seller(c, o, ts)
            })
        };
        let first = atomic(&c, |c| {
            let order = begin_tx(
                c,
                &Purchase {
                    api: Api::Responses,
                    buyer: "pay",
                    key: &key,
                    idem: &Uuid::new_v4().to_string(),
                    hash: "test",
                    model: "astra",
                    terms: &price,
                    deadline,
                    bounds: BOUNDS,
                },
                ts,
            )?;
            evidence::create(c, &order)?;
            let a = choose(c, &order)?;
            c.execute(
                "UPDATE token_market_attempts SET initial_sources='[\"codex\"]' WHERE id=?1",
                params![a.id],
            )?;
            Ok(a)
        })
        .unwrap();
        let dispatch = inference::tests::paid_dispatch(&state, &c, &raw, &first, deadline);
        drop(c);
        authority::permit(&state, &dispatch).await.unwrap();
        c = state.store.conn.lock().await;
        let next = atomic(&c, |c| {
            finish_tx(c, &first.id, Effect::Neutral, "capacity", Some(429), 0, ts)?;
            choose(c, &first.order)
        })
        .unwrap();
        assert_ne!(next.offer.seller, first.offer.seller);
        let dispatch = inference::tests::paid_dispatch(&state, &c, &raw, &next, deadline);
        drop(c);
        authority::permit(&state, &dispatch).await.unwrap();
        c = state.store.conn.lock().await;
        atomic(&c, |c| {
            c.execute(
                "UPDATE token_market_attempts SET dispatched_ms=permit_ms WHERE id=?1",
                params![next.id],
            )?;
            let delivered = now();
            seal_output_at(c, &next, 1000, delivered);
            receipt(c, &next, 1, 1000, delivered + 1);
            evidence::settle(c, &next.order, delivered + 3000)
        })
        .unwrap();
        assert!(verified_tx(&c, &next.order).unwrap(), "{code}");
        let (due, paid, _) = billed(&c, &next.order);
        assert!(paid > 0 && paid == due, "{code}");
        assert_eq!(
            wallet::wallet_snapshot_tx(&c, "pay")
                .unwrap()
                .available_units,
            before - paid
        );
        assert!(!c.query_row("SELECT EXISTS(SELECT 1 FROM market_journal_postings GROUP BY journal_id HAVING sum(signed_units)<>0)", [], |r| r.get::<_,bool>(0)).unwrap());
        assert_eq!(c.execute("UPDATE market_finance_reconciliation_cases SET status='resolved' WHERE status='open'", []).unwrap(), 1);
    }
}

#[tokio::test]
async fn seller_review_keeps_live_supply_but_manual_suspension_stops_it() {
    let (state, _) = queued_trial("seller-review").await;
    let network = supply::Snapshot::new(&state).await;
    let c = state.store.conn.lock().await;
    let product = supply::products(&c)
        .unwrap()
        .into_iter()
        .find(|p| p.model == "astra")
        .unwrap()
        .variant(Api::Responses)
        .unwrap();
    let shares = crate::store::matching_shares(&c, None, Some(&state.store.market_email)).unwrap();
    let offered = || {
        supply::evaluate(
            &c,
            &state.store,
            &network,
            &shares,
            &product,
            now(),
            supply::View::Dispatch,
        )
        .unwrap()
        .offers
        .len()
    };
    assert_eq!(offered(), 2);
    crate::market_reconcile::case_tx(
        &c,
        "provider_liability_mismatch",
        "provider",
        "s",
        &time(now()).unwrap(),
    )
    .unwrap();
    assert_eq!(offered(), 2);
    c.execute(
        "INSERT INTO token_market_blocks VALUES('seller','s','test')",
        [],
    )
    .unwrap();
    assert_eq!(offered(), 0);
}

#[test]
fn an_unsettled_trial_uses_no_paid_budget_after_topup() {
    let c = fresh();
    let free = buy(&c, Api::Responses, "web", &[willing("free")], T).unwrap();
    assert_eq!(running_tx(&c, "b").unwrap().count, 0);
    wallet::credit_verified_topup_tx(&c, "b", "paid", 10, "proof", &time(T).unwrap()).unwrap();
    buy(&c, Api::Responses, "web", &[willing("paid")], T + 1).unwrap();
    let paid = running_tx(&c, "b").unwrap();
    assert_eq!((paid.count, paid.held), (1, MINIMUM));
    settle_tx(&c, &free.order, complete(100_000), T + 2).unwrap();
    assert_eq!(credit_tx(&c, "b", T + 3).unwrap(), 10 * MINIMUM);
}

#[tokio::test(start_paused = true)]
async fn every_paid_settlement_wakes_just_its_buyer() {
    use futures_util::FutureExt;
    let drain = crate::shutdown::Drain::default();
    let wait = |buyer: &str| {
        queue::QUEUE
            .join(
                &drain.stop,
                buyer,
                queue::Capacity::Buyer(buyer.into()),
                90_000,
            )
            .unwrap()
    };
    let other = wait("other-paid-waiter");
    let buyer = "paid-wake";
    for path in ["success", "failure", "stop", "timeout", "restart"] {
        let c = fresh();
        let ts = now();
        wallet::credit_verified_topup_tx(&c, buyer, "paid", 100, "proof", &time(ts).unwrap())
            .unwrap();
        let a = buy_as(&c, buyer, Api::Responses, "web", &[offer("p", "s")], ts).unwrap();
        let ticket = wait(buyer);
        assert_eq!(ticket.wait().now_or_never(), None);
        if path == "restart" {
            worker::release(&c, ts + 1).unwrap();
        } else {
            atomic(&c, |c| {
                match path {
                    "success" => settle_tx(c, &a.order, complete(500), ts + 1)?,
                    "failure" => settle_tx(c, &a.order, Outcome::Failed("failed"), ts + 1)?,
                    "stop" => {
                        evidence::create(c, &a.order)?;
                        assert!(cancel_tx(c, buyer, None, &a.order, ts + 1)?);
                    }
                    _ => assert!(expire_tx(c, &a.order, ts + 600_000)?),
                }
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(ticket.wait().now_or_never(), Some(true), "{path}");
        assert_eq!(other.wait().now_or_never(), None);
        assert_eq!(running_tx(&c, buyer).unwrap().count, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn paid_wait_times_out_without_creating_an_order_or_taking_a_seller_slot() {
    use tokio::time::{Duration, Instant};
    for (buyer, cents) in [("queue-held", 10), ("queue-coverage", 100)] {
        let (state, key) = queued_trial(buyer).await;
        {
            let c = state.store.conn.lock().await;
            wallet::credit_verified_topup_tx(
                &c,
                buyer,
                "topup",
                cents,
                "proof",
                &time(now()).unwrap(),
            )
            .unwrap();
            set_price(&c, MODEL, 10, 200, T);
            buy_as(
                &c,
                buyer,
                Api::Responses,
                "web",
                &[offer("one", "one")],
                now(),
            )
            .unwrap();
        }
        let start = Instant::now();
        let response = inference::handle(state.clone(), trial_request(&key)).await;
        assert_eq!(start.elapsed(), Duration::from_secs(20));
        assert_eq!(response.status(), 429);
        let bytes = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], "token_market_balance_busy");
        assert_eq!(body["details"]["runningOrders"], 1);
        let c = state.store.conn.lock().await;
        assert_eq!(
            c.query_row("SELECT count(*) FROM token_market_attempts", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            wallet::wallet_snapshot_tx(&c, buyer).unwrap().held_units,
            MINIMUM
        );
    }
}

#[tokio::test(start_paused = true)]
async fn the_sixty_fifth_request_enters_as_soon_as_another_key_settles() {
    use tokio::time::{Duration, timeout};
    let buyer = "parallel-64";
    let (state, key) = queued_trial(buyer).await;
    let first = {
        let c = state.store.conn.lock().await;
        let ts = now();
        wallet::credit_verified_topup_tx(&c, buyer, "paid", 100_000, "proof", &time(ts).unwrap())
            .unwrap();
        let terms = terms(&c);
        atomic(&c, |c| {
            let begin = |i: i64| {
                begin_tx(
                    c,
                    &Purchase {
                        api: Api::Responses,
                        buyer,
                        key: "web",
                        idem: &i.to_string(),
                        hash: "hash",
                        model: MODEL,
                        terms: &terms,
                        deadline: ts + 600_000,
                        bounds: Bounds {
                            output_cap: 1,
                            ..BOUNDS
                        },
                    },
                    ts,
                )
            };
            let first = begin(0)?;
            for i in 1..64 {
                begin(i)?;
            }
            Ok(first)
        })
        .unwrap()
    };
    let mut pending = inference::handle(state.clone(), trial_request(&key));
    assert!(
        timeout(Duration::from_millis(100), &mut pending)
            .await
            .is_err()
    );
    {
        let c = state.store.conn.lock().await;
        assert_eq!(running_tx(&c, buyer).unwrap().count, 64);
        atomic(&c, |c| {
            settle_tx(c, &first, Outcome::Failed("failed"), now())
        })
        .unwrap();
    }
    let response = pending.await;
    let id = response.headers()["x-tokenswitch-order-id"]
        .to_str()
        .unwrap();
    let c = state.store.conn.lock().await;
    let waited: i64 = c.query_row(
        "SELECT decision_json->>'waitedMs' FROM token_market_attempts WHERE order_id=?1 AND position=1",
        params![id], |r| r.get(0)
    ).unwrap();
    assert!((100..2000).contains(&waited));
}

#[test]
fn only_a_new_unpaid_disconnect_with_output_invalidates_the_account_check() {
    let c = fresh();
    let buyer = "drop-invalidation";
    wallet::credit_verified_topup_tx(&c, buyer, "paid", 500, "proof", &time(T).unwrap()).unwrap();
    let start = || buy_as(&c, buyer, Api::Responses, "web", &[offer("p", "s")], T).unwrap();
    let output = || {
        let a = start();
        c.execute(
            "UPDATE token_market_attempts SET output_ms=?2 WHERE id=?1",
            params![a.id, T + 1],
        )
        .unwrap();
        a
    };
    for _ in 0..9 {
        settle_tx(
            &c,
            &output().order,
            Outcome::Interrupted("downstream_closed"),
            T + 2,
        )
        .unwrap();
    }
    settle_tx(
        &c,
        &start().order,
        Outcome::Interrupted("downstream_closed"),
        T + 2,
    )
    .unwrap();
    let explicit = output();
    evidence::create(&c, &explicit.order).unwrap();
    assert!(cancel_tx(&c, buyer, None, &explicit.order, T + 2).unwrap());
    assert!(billed(&c, &explicit.order).1 > 0);
    assert_eq!(limits::restriction_tx(&c, buyer, T + 3).unwrap(), None);
    settle_tx(
        &c,
        &output().order,
        Outcome::Interrupted("downstream_stalled"),
        T + 4,
    )
    .unwrap();
    assert_eq!(limits::restriction_tx(&c, buyer, T + 4).unwrap(), Some(10));
}

#[tokio::test(start_paused = true)]
async fn half_dollar_key_waits_only_for_reservations_including_daily_continuation() {
    use crate::share_daily::usage::{Reason, overflow_tx};
    use axum::{
        body::{Bytes, to_bytes},
        response::IntoResponse,
    };
    use tokio::time::{Duration, Instant, timeout};

    for (buyer, daily) in [("key-wait", false), ("key-wait-sub", true)] {
        let (state, secret) = queued_trial(buyer).await;
        let (grant, orders) = {
            let c = state.store.conn.lock().await;
            let ts = now();
            wallet::credit_verified_topup_tx(
                &c,
                buyer,
                "paid",
                100_000,
                "proof",
                &time(ts).unwrap(),
            )
            .unwrap();
            let id: String = c
                .query_row(
                    "UPDATE token_market_keys SET limit_units=?1 WHERE buyer=?2 RETURNING id",
                    params![5 * MINIMUM, buyer],
                    |r| r.get(0),
                )
                .unwrap();
            let grant = daily.then(|| {
                c.execute_batch("INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
                    app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
                    VALUES('o','daily','i','s','seller@example.org','codex','codex_oauth',10,10,50,'active',1,1)").unwrap();
                c.execute("INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,
                    buyer_email,provider_user_id,entitlement_id,status,current_daily_usd,period_first_day,created_ms,updated_ms,overflow_key_id)
                    VALUES('sub','paid','o','daily','i',?1,'queue@example.org','s','e','active',10,?2,1,1,?3)",
                    params![buyer,ts/86_400_000,id]).unwrap();
                audit(&c,buyer,"share_daily_overflow",&id,json!({"subscriptionId":"sub"}),ts).unwrap();
                overflow_tx(&c, "daily", buyer, "queue@example.org", Reason::Quota, ts).unwrap().grant.unwrap()
            });
            let orders: Vec<_> = (0..5)
                .map(|n| {
                    let pool = format!("held-{n}");
                    buy_as(&c, buyer, Api::Responses, &id, &[offer(&pool, &pool)], ts)
                        .unwrap()
                        .order
                })
                .collect();
            (grant, orders)
        };
        let call = || async {
            let req = trial_request(&secret);
            if let Some(grant) = &grant {
                inference::continue_share(
                    &state,
                    grant.clone(),
                    "127.0.0.1:1234".parse().unwrap(),
                    req.uri(),
                    req.headers(),
                    Bytes::from_static(br#"{"model":"astra","input":"hi"}"#),
                )
                .await
                .unwrap_or_else(IntoResponse::into_response)
            } else {
                inference::handle(state.clone(), req).await
            }
        };
        let start = Instant::now();
        let refused = call().await;
        assert_eq!(start.elapsed(), Duration::from_secs(20));
        assert_eq!(refused.status(), 429);
        assert_eq!(refused.headers()["retry-after"], "1");
        let body: Value =
            serde_json::from_slice(&to_bytes(refused.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(body["code"], keys::BUSY);
        assert_eq!(body["details"]["runningOrders"], 5);
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("5 个进行中的请求")
        );

        let mut waiting = Box::pin(call());
        assert!(
            timeout(Duration::from_millis(100), &mut waiting)
                .await
                .is_err()
        );
        {
            let c = state.store.conn.lock().await;
            assert_eq!(running_tx(&c, buyer).unwrap().held, 5 * MINIMUM);
            atomic(&c, |c| {
                settle_tx(c, &orders[0], Outcome::Failed("failed"), now())
            })
            .unwrap();
        }
        let admitted = timeout(Duration::from_secs(1), waiting).await.unwrap();
        assert!(admitted.headers().contains_key("x-tokenswitch-order-id"));
        {
            let c = state.store.conn.lock().await;
            for order in &orders[1..] {
                atomic(&c, |c| settle_tx(c, order, complete(100_000), now())).unwrap();
            }
            // The four settled requests alone now use up the whole limit.
            let spent: i64 = c
                .query_row(
                    "SELECT sum(gross) FROM token_market_daily WHERE audience='key'",
                    params![],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(spent > 0);
            c.execute(
                "UPDATE token_market_keys SET limit_units=?1 WHERE buyer=?2",
                params![spent, buyer],
            )
            .unwrap();
        }
        let exhausted = timeout(Duration::from_secs(1), call()).await.unwrap();
        // 402, or 429 with the reset time for Codex: its own test covers both.
        let status = exhausted.status();
        let body: Value =
            serde_json::from_slice(&to_bytes(exhausted.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(body["code"], "token_market_key_limit", "{status} {body}");
    }
}
