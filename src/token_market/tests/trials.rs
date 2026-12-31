use super::*;

fn fresh() -> Connection {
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

fn willing(pool: &str) -> Offer {
    let mut o = offer(pool, pool);
    o.allow_trial = true;
    o
}

fn buy(c: &Connection, api: Api, key: &str, offers: &[Offer], ts: i64) -> Result<Attempt> {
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
        assert_eq!(body["message"], format!("目前没有卖家能提供 {MODEL}。"));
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
    assert!(matches!(
        check(false),
        Err(AppError::RateLimited {
            retry_after_secs: 1,
            ..
        })
    ));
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
        Err(AppError::RateLimited { .. })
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
    assert!(matches!(
        call(&key, T + 1),
        Err(AppError::RateLimited { .. })
    ));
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
fn parallel_admissions_share_two_slots_and_awaiting_usage_counts_until_recovery() {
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
            .filter(|r| matches!(r, Err(AppError::RateLimited { .. })))
            .count(),
        8
    );
    let orders = orders.into_inner().unwrap();
    let a = &orders[0];
    evidence::create(&c, &a.order).unwrap();
    seal(&c, a);
    let call = |ts| buy(&c, Api::Responses, "web", &[willing("a")], ts);
    assert!(call(T + 150).is_err());
    worker::release(&c, T + 200).unwrap();
    assert_eq!(value(&c, &orders[1].order), 0);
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
            receipt(&c, &a, 1, 1000, T + 200);
            evidence::settle(&c, &a.order, T + 300101).unwrap();
            assert_eq!(value(&c, &a.order), 51148);
            assert_eq!(billed(&c, &a.order), (0, 0, 0));
            assert_eq!(reason(&c, &a.order).0, "success");
        }
    }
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
        "UPDATE market_finance_control SET new_orders_paused=1",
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
