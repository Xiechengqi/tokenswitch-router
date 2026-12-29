use super::*;

const RATE: i64 = 30_000_000_000;

#[test]
fn only_search_must_have_supply_and_busy_is_still_retryable() {
    let c = memory(500);
    for api in [Api::Messages, Api::Responses] {
        let body = if api == Api::Messages {
            json!({"model":"m","max_tokens":32,"messages":[{"role":"user","content":"hi"}],"tools":[{"type":"web_search_20250305","name":"web_search"}]})
        } else {
            json!({"model":"m","input":"hi","tools":[{"type":"web_search"}]})
        };
        let req = request::Endpoint { api, gemini: None }
            .parse(&serde_json::to_vec(&body).unwrap())
            .unwrap();
        let plain = offer("a", "a");
        let mut busy = offer("b", "b");
        busy.search = Some(RATE);
        busy.router_active = busy.share_limit;
        for (enabled, mut offers) in [
            (true, vec![]),
            (true, vec![plain.clone()]),
            (false, vec![busy.clone()]),
        ] {
            assert_eq!(
                search::prepare(&mut offers, req.search.as_ref(), enabled, "m", true)
                    .unwrap_err()
                    .code(),
                Some("token_market_search_unavailable")
            );
        }
        let mut list = vec![plain, busy];
        search::prepare(&mut list, req.search.as_ref(), true, "m", true).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(
            inference::refusal_reason(&start(&c, &terms(&c), &list, T).unwrap_err()),
            "market_busy"
        );
    }
    for sql in [
        "SELECT count(*) FROM token_market_orders",
        "SELECT count(*) FROM market_wallet_holds WHERE user_id='b'",
        "SELECT count(*) FROM token_market_refusals",
    ] {
        assert_eq!(c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
}

#[test]
fn search_only_breaks_a_price_tie() {
    for (ppm, chosen) in [(100_000, "z"), (200_000, "a")] {
        let c = memory(500);
        let mut search = offer("z", "z");
        search.coefficient_ppm = ppm;
        search.search = Some(RATE);
        let a = start(&c, &terms(&c), &[offer("a", "a"), search], T).unwrap();
        assert_eq!(a.offer.share, chosen);
    }
}

#[test]
fn old_key_and_old_listing_are_closed_and_no_price_notification_is_generated() {
    let c = memory(500);
    catalog(&c);
    let (id, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", rules(None, "day"), T).unwrap();
    assert_eq!(
        keys::usable_tx(&c, &id, T).unwrap().allow_web_search,
        Some(true)
    );
    c.execute("INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms) SELECT 'old',buyer,'old',label,suffix,auth_version,created_ms FROM token_market_keys WHERE id=?1",params![id]).unwrap();
    assert_eq!(
        keys::usable_tx(&c, "old", T).unwrap().allow_web_search,
        Some(false)
    );
    assert!(!listing::Listing::default().allow_web_search);
    let mut t = terms(&c);
    for i in 0..2 {
        let a = start(&c, &t, &[offer("a", "a")], T + i).unwrap();
        atomic(&c, |c| settle_tx(c, &a.order, complete(10), T + i)).unwrap();
        t.price
            .resources
            .insert("tool.web_search".into(), RATE.to_string());
    }
    let mut summaries = [json!({"model":MODEL})];
    price_notices::annotate(&c, "b", T + 2, &mut summaries).unwrap();
    assert!(summaries[0].get("priceChange").is_none());
}

#[test]
fn counts_share_token_rounding_fee_and_settlement_bounds() {
    let usage = ValueTokens {
        fresh_input: 100,
        output: 50,
        ..Default::default()
    };
    for n in [0, 1, 5] {
        let c = memory(1000);
        let mut t = terms(&c);
        let ordinary = t.units(&usage, 0).unwrap();
        t.price
            .resources
            .insert("tool.web_search".into(), RATE.to_string());
        let mut o = offer("p", "s");
        o.search = Some(RATE);
        let a = start(&c, &t, &[o], T).unwrap();
        c.execute(
            "UPDATE token_market_orders SET search_state=3 WHERE id=?1",
            params![a.order],
        )
        .unwrap();
        let mut obs = delivery::Observer::new(Api::Responses);
        let output:Vec<_>=(0..n).map(|i|json!({"type":"web_search_call","id":i.to_string(),"action":{"type":"search"},"status":"completed"})).collect();
        assert!(
            obs.document(
                &serde_json::to_vec(&json!({"model":MODEL,"status":"completed","output":output}))
                    .unwrap()
            )
        );
        obs.search.record(&c, &a).unwrap();
        usage_check::Input::for_order(&json!({"input":"hi"}), None)
            .record_order(&c, &a, &obs, T)
            .unwrap();
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM usage_observations WHERE request_id=?1",
                params![a.order],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            i64::from(n == 0)
        );
        let bounds = bounds_tx(&c, &a.order).unwrap();
        assert_eq!(bounds.input_cap, BOUNDS.input_cap * (n + 1) + 32768 * n);
        assert_eq!(
            bounds.admit(&ValueTokens {
                fresh_input: BOUNDS.input_cap + 1,
                ..usage
            }),
            n > 0
        );
        assert!(!bounds.admit(&ValueTokens {
            fresh_input: bounds.input_cap + 1,
            ..usage
        }));
        atomic(&c, |c| settle_tx(c, &a.order, Outcome::Complete(usage), T)).unwrap();
        let (due, paid, fee) = billed(&c, &a.order);
        assert_eq!(due, ordinary.0 + 25_920 * n as i64);
        assert_eq!(due, paid);
        assert!(verified_tx(&c, &a.order).unwrap());
        atomic(&c, |c| {
            payout_tx(
                c,
                &a.order,
                "router",
                "credited",
                "matured",
                T + MATURITY_MS,
            )
        })
        .unwrap();
        assert_eq!(
            wallet::wallet_snapshot_tx(&c, "s").unwrap().available_units + fee,
            paid
        );
    }
}

#[test]
fn searched_orders_cap_output_but_still_reject_impossible_usage_without_a_block() {
    let c = memory(1000);
    let mut t = terms(&c);
    t.price
        .resources
        .insert("tool.web_search".into(), RATE.to_string());
    let bounds = request_bounds(Some(16));
    let cap = search::input_cap(bounds.input_cap, 1);
    for (input, output, success) in [
        (cap + 1, 900, false),
        (0, request::MAX_OUTPUT + 1, false),
        (cap, 900, true),
    ] {
        let a = start_bounded(&c, "web", &t, &[offer("p", "s")], T, bounds).unwrap();
        c.execute(
            "UPDATE token_market_orders SET search_state=3,search_count=1 WHERE id=?1",
            params![a.order],
        )
        .unwrap();
        let usage = ValueTokens {
            fresh_input: input,
            output,
            ..Default::default()
        };
        atomic(&c, |c| {
            settle_tx(c, &a.order, Outcome::Complete(usage), T + 1)
        })
        .unwrap();
        if success {
            let due = t
                .with_search(
                    &ValueTokens {
                        output: 81,
                        ..usage
                    },
                    0,
                    1,
                )
                .unwrap()
                .0;
            assert_eq!(reason(&c, &a.order).0, "success");
            assert_eq!(billed(&c, &a.order).1, due);
        } else {
            assert_eq!(reason(&c, &a.order).1, "usage_out_of_range");
            assert_eq!(billed(&c, &a.order), (0, 0, 0));
        }
        assert!(verified_tx(&c, &a.order).unwrap());
        assert_no_rejection(&c);
    }
}

#[test]
fn a_stop_includes_observed_searches_and_a_failed_order_does_not() {
    for stop in [false, true] {
        let c = memory(1000);
        let mut t = terms(&c);
        t.price
            .resources
            .insert("tool.web_search".into(), "1000000000000".into());
        let a = start(&c, &t, &[offer("p", "s")], T).unwrap();
        evidence::create(&c, &a.order).unwrap();
        c.execute(
            "UPDATE token_market_orders SET search_state=3,search_count=2 WHERE id=?1",
            params![a.order],
        )
        .unwrap();
        if stop {
            c.execute(
                "UPDATE token_market_attempts SET output_ms=?2 WHERE id=?1",
                params![a.id, T],
            )
            .unwrap();
            assert!(cancel_tx(&c, "b", None, &a.order, T).unwrap());
            assert_eq!(billed(&c, &a.order).0, evidence::STOP_LIMIT);
        } else {
            atomic(&c, |c| {
                settle_tx(c, &a.order, Outcome::Failed("upstream_error"), T)
            })
            .unwrap();
            assert_eq!(billed(&c, &a.order), (0, 0, 0));
            assert_eq!(search::count(&c, &a.order).unwrap(), 0);
        }
        assert!(verified_tx(&c, &a.order).unwrap());
    }
}
