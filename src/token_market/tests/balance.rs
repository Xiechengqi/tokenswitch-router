use super::*;
use crate::market_common::MONEY_UNITS_PER_MINOR as CENT;

const USD: i64 = 100 * CENT;

#[test]
fn buyer_pause_follows_the_dispatch_switches_market_first() {
    let c = memory(100);
    c.execute_batch(
        "INSERT INTO token_market_blocks VALUES('seller','b','seller note'),
         ('buyer','other','private note')",
    )
    .unwrap();
    assert_eq!(buyer_pause_tx(&c, "b").unwrap(), None);
    assert!(buyer_open_tx(&c, "b").unwrap());
    assert_eq!(buyer_pause_tx(&c, "other").unwrap(), Some("buyer_paused"));
    assert!(!buyer_open_tx(&c, "other").unwrap());
    c.execute("UPDATE token_market_settings SET enabled=0", [])
        .unwrap();
    for buyer in ["b", "other"] {
        assert_eq!(buyer_pause_tx(&c, buyer).unwrap(), Some("market_closed"));
        assert!(!buyer_open_tx(&c, buyer).unwrap());
    }
}

/// A $2 maximum with the ordinary $0.10 wallet hold, ended without a charge.
pub(crate) fn running_paid_request<'a>(c: &'a Connection, buyer: &str) -> impl FnOnce() + 'a {
    c.execute("UPDATE token_market_settings SET enabled=1", [])
        .unwrap();
    let t = priced(c, 200);
    let id = atomic(c, |c| {
        begin_tx(
            c,
            &Purchase {
                api: Api::Responses,
                buyer,
                key: "web",
                idem: "running",
                hash: "hash",
                model: MODEL,
                terms: &t,
                deadline: T + 600_000,
                bounds: Bounds {
                    input_estimate: 0,
                    output_cap: 100_000,
                    ..BOUNDS
                },
            },
            T,
        )
    })
    .unwrap();
    move || atomic(c, |c| settle_tx(c, &id, Outcome::Failed("failed"), T + 1)).unwrap()
}

fn priced(c: &Connection, output: i64) -> pricing::Terms {
    set_price(c, MODEL, 10, output, T);
    terms(c)
}

fn run(c: &Connection, t: &pricing::Terms, output_cap: u64) -> Result<Attempt> {
    start_bounded(
        c,
        "web",
        t,
        &[offer("p", "a")],
        T,
        Bounds {
            input_estimate: 0,
            output_cap,
            ..BOUNDS
        },
    )
}

#[test]
fn running_prices_only_unsettled_paid_orders_at_their_own_terms() {
    let c = memory(500);
    let t = priced(&c, 50);
    let a = start_bounded(
        &c,
        "web",
        &t,
        &[offer("p", "a")],
        T,
        Bounds {
            input_estimate: 10_000,
            output_cap: 130_000,
            ..BOUNDS
        },
    )
    .unwrap();
    let b = run(&c, &t, 1).unwrap();
    c.execute(
        "UPDATE token_market_orders SET status='awaiting_usage' WHERE id=?1",
        params![a.order],
    )
    .unwrap();
    let r = running_tx(&c, "b").unwrap();
    assert_eq!(
        (r.count, r.maximum, r.held),
        (2, i128::from(76 * CENT), 2 * MINIMUM)
    );
    assert_eq!(running_tx(&c, "other").unwrap().count, 0);
    atomic(&c, |c| {
        settle_tx(c, &b.order, Outcome::Failed("rejected"), T + 1)
    })
    .unwrap();
    assert_eq!(running_tx(&c, "b").unwrap().count, 1);
    for raw in [
        "{}",
        &encode(&pricing::Terms {
            coefficient_ppm: 0,
            ..t.clone()
        })
        .unwrap(),
    ] {
        let hold = wallet::reserve_wallet_tx(
            &c,
            "b",
            "token_order",
            raw,
            "generation",
            MINIMUM,
            None,
            &time(T).unwrap(),
        )
        .unwrap();
        c.execute("INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,deadline_ms,input_estimate,input_cap,output_cap,reserve_units,status)
            VALUES(?1,'b','web',?1,'hash',?2,?3,?1,?4,?4+60000,0,100,130000,?5,'active')", params![hold,MODEL,raw,T,MINIMUM]).unwrap();
    }
    assert_eq!(running_tx(&c, "b").unwrap().maximum, i128::from(86 * CENT));
    run(&c, &t, 130_000).unwrap();
}

#[test]
fn credit_uses_thirty_utc_settlement_days_net_of_refunds_and_shortfalls() {
    let c = memory(300);
    let t = priced(&c, 200);
    assert_eq!(credit_tx(&c, "b", T).unwrap(), USD);
    let a = run(&c, &t, 100_000).unwrap();
    atomic(&c, |c| settle_tx(c, &a.order, complete(100_000), T + 1)).unwrap();
    let credit = |day: i64| credit_tx(&c, "b", T + day * demand::DAY_MS).unwrap();
    assert_eq!(credit(0), 2 * USD);
    assert_eq!(credit(29), 2 * USD);
    assert_eq!(credit(30), USD);
    assert_eq!(credit(31), USD);
    assert_eq!(credit_tx(&c, "s", T).unwrap(), USD);
    atomic(&c, |c| {
        payout_tx(c, &a.order, "owner", "refunded", "refund", T + 2)
    })
    .unwrap();
    assert_eq!(credit(0), USD);
    let b = run(&c, &t, 100_000).unwrap();
    atomic(&c, |c| settle_tx(c, &b.order, complete(100_000), T + 3)).unwrap();
    assert_eq!(credit(0), 2 * USD);
    let d = run(&c, &t, 100_000).unwrap();
    atomic(&c, |c| settle_tx(c, &d.order, complete(100_000), T + 4)).unwrap();
    // The $1 shortfall costs $10 of credit against $3 paid after refunds.
    assert_eq!(credit(0), 0);
    assert_eq!(credit(29), 0);
    assert_eq!(credit(30), USD);
    assert_eq!(credit(31), USD);
}

#[test]
fn credit_deducts_ten_times_the_shortfall_from_actual_payments() {
    let c = memory(5_000);
    let t = priced(&c, 5_050);
    let a = run(&c, &t, 100_000).unwrap();
    atomic(&c, |c| settle_tx(c, &a.order, complete(100_000), T + 1)).unwrap();
    let (due, paid, _) = billed(&c, &a.order);
    assert_eq!((paid, due - paid), (50 * USD, 50 * CENT));
    assert_eq!(credit_tx(&c, "b", T + 1).unwrap(), 45 * USD);
}

#[test]
fn credit_offsets_totals_larger_than_sqlite_integers() {
    let c = memory(100);
    let day = T / demand::DAY_MS;
    let large = i64::MAX / 10;
    for (model, paid, short, expected) in [
        ("a", 10 * large, 0, 10 * large),
        ("b", 10 * large, 0, i64::MAX),
        ("c", 2 * USD, 2 * large, 2 * USD),
        ("d", i64::MAX, i64::MAX, 0),
    ] {
        c.execute(
            "INSERT INTO token_market_daily VALUES('buyer','b','',?1,?2,?2,1,1,1,0,0,NULL,0,0,?3,?4,0,0,0,0)",
            params![model, day, short, paid],
        ).unwrap();
        assert_eq!(credit_tx(&c, "b", T).unwrap(), expected, "{model}");
    }
}

#[test]
fn balance_queries_search_the_active_index_and_settlement_window() {
    let c = memory(100);
    let plan = |sql: &str, args: crate::db::ParamsList| {
        c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(args, |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap()
            .join("\n")
    };
    let active = plan(RUNNING_SQL, params!["b"]);
    assert!(
        active.contains(
            "SEARCH token_market_orders USING INDEX token_market_orders_active (buyer=?)"
        ),
        "{active}"
    );
    let daily = plan(CREDIT_SQL, params!["b", 0, 29]);
    assert!(
        daily.contains("token_market_daily_window (audience=? AND subject=? AND settlement_day>? AND settlement_day<?)"),
        "{daily}"
    );
    assert!(!daily.contains("token_market_orders"));
}

#[test]
fn one_request_can_exceed_the_balance_and_still_settles_normally() {
    let c = memory(10);
    let t = priced(&c, 500);
    let a = run(&c, &t, 100_000).unwrap();
    atomic(&c, |c| settle_tx(c, &a.order, complete(100_000), T + 1)).unwrap();
    assert_eq!(billed(&c, &a.order), (5 * USD, MINIMUM, MINIMUM / 10));
    assert_eq!(credit_tx(&c, "b", T + 1).unwrap(), 0);
    wallet::reconcile_wallet_tx(&c, "b").unwrap();
}

#[test]
fn concurrent_paid_orders_share_balance_and_credit_until_settlement() {
    let c = memory(100);
    let t = priced(&c, 50);
    let purchase = || run(&c, &t, 130_000);
    let a = purchase().unwrap();
    purchase().unwrap();
    purchase().unwrap();
    assert!(matches!(purchase(), Err(AppError::Coded {
        status: axum::http::StatusCode::TOO_MANY_REQUESTS, code: "token_market_balance_busy", details, ..
    }) if details["runningOrders"] == 3 && details["availableUnits"] == 70 * CENT));
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units,
        3 * MINIMUM
    );
    atomic(&c, |c| settle_tx(c, &a.order, complete(1000), T + 1)).unwrap();
    purchase().unwrap();
}

#[test]
fn wallet_check_allows_exact_coverage_and_many_orders_with_ample_funds() {
    for (cents, n) in [(160, 4), (10_000, 50)] {
        let c = memory(cents);
        let t = priced(&c, 50);
        for _ in 0..n {
            run(&c, &t, 130_000).unwrap();
        }
        assert_eq!(running_tx(&c, "b").unwrap().count, n);
    }
}

#[test]
fn repeated_small_topups_exhaust_credit_then_require_the_smaller_of_price_and_one_dollar() {
    let c = memory(11);
    let t = priced(&c, 40);
    let mut short = 0;
    for i in 0..10 {
        if wallet::wallet_snapshot_tx(&c, "b").unwrap().available_units == 0 {
            wallet::credit_verified_topup_tx(
                &c,
                "b",
                &format!("refill-{i}"),
                11,
                "proof",
                &time(T).unwrap(),
            )
            .unwrap();
        }
        let result = run(&c, &t, 120_000);
        if i > 0 {
            assert!(matches!(result, Err(AppError::Coded {
                status: axum::http::StatusCode::PAYMENT_REQUIRED, code: "token_market_balance_low", details, ..
            }) if details["availableUnits"] == 11 * CENT && details["neededUnits"] == 48 * CENT));
            continue;
        }
        let a = result.unwrap();
        atomic(&c, |c| settle_tx(c, &a.order, complete(120_000), T + 1)).unwrap();
        let (due, paid, _) = billed(&c, &a.order);
        short += due - paid;
    }
    assert_eq!(short, 37 * CENT);
    assert!(short <= USD + 48 * CENT);
    assert_eq!(credit_tx(&c, "b", T).unwrap(), 0);
    wallet::credit_verified_topup_tx(&c, "b", "exact", 37, "proof", &time(T).unwrap()).unwrap();
    let a = run(&c, &t, 120_000).unwrap();
    atomic(&c, |c| {
        settle_tx(c, &a.order, Outcome::Failed("failed"), T + 1)
    })
    .unwrap();
    let mut expensive = t.clone();
    expensive.coefficient_ppm = 1_000_000;
    assert!(
        matches!(run(&c, &expensive, 120_000), Err(AppError::Coded { details, .. }) if details["neededUnits"] == USD)
    );
    wallet::credit_verified_topup_tx(&c, "b", "full", 52, "proof", &time(T).unwrap()).unwrap();
    run(&c, &expensive, 120_000).unwrap();
}

#[test]
fn refilling_to_one_dollar_between_bursts_does_not_repeat_the_shortfall() {
    let c = memory(100);
    let t = priced(&c, 40);
    let bounds = request_bounds(Some(60_000));
    let maximum = t.units(&bounds.estimate(bounds.output_cap), 0).unwrap().0;
    let balance = || wallet::wallet_snapshot_tx(&c, "b").unwrap().available_units;
    let mut short = 0;
    for round in 1..=4 {
        if round > 1 {
            wallet::credit_verified_topup_tx(
                &c,
                "b",
                &format!("refill-{round}"),
                (USD - balance()) / CENT,
                "proof",
                &time(T).unwrap(),
            )
            .unwrap();
        }
        assert_eq!(balance(), USD);
        let mut orders = Vec::new();
        loop {
            match start_bounded(&c, "web", &t, &[offer("p", "a")], T, bounds) {
                Ok(a) => orders.push(a.order),
                Err(AppError::Coded {
                    status: axum::http::StatusCode::TOO_MANY_REQUESTS,
                    code: "token_market_balance_busy",
                    ..
                }) => break,
                Err(e) => panic!("round {round}: {e:?}"),
            }
        }
        assert!(!orders.is_empty(), "round {round}");
        for id in orders {
            atomic(&c, |c| settle_tx(c, &id, complete(60_000), T + 1)).unwrap();
            assert_eq!(reason(&c, &id).0, "success");
            let (due, paid, _) = billed(&c, &id);
            assert_eq!(due, 24 * CENT);
            short += due - paid;
        }
        // Seven $0.24 orders in round one. Later rounds must add nothing.
        assert_eq!(short, 68 * CENT, "after round {round}");
    }
    assert!(short <= USD + maximum);
}

#[test]
fn a_more_expensive_replacement_keeps_the_existing_order_and_hold() {
    let c = memory(20);
    let t = priced(&c, 50);
    let a = run(&c, &t, 100_000).unwrap();
    run(&c, &t, 100_000).unwrap();
    let mut dear = offer("next", "next");
    dear.binding.provider_type = "codex".into();
    dear.coefficient_ppm = 1_000_000;
    let next = atomic(&c, |c| {
        finish_tx(c, &a.id, Effect::Neutral, "capacity", Some(429), 0, T + 1)?;
        allocate_tx(c, &a.order, &[dear], None, T + 2, &any)
    })
    .unwrap();
    assert_eq!(next.order, a.order);
    let r = running_tx(&c, "b").unwrap();
    assert_eq!((r.maximum, r.held), (i128::from(550 * CENT), 2 * MINIMUM));
}

#[test]
fn web_and_subscription_continuations_share_the_same_buyer_budget() {
    let c = memory(50);
    let t = priced(&c, 100);
    run(&c, &t, 130_000).unwrap();
    for overflow in [false, true] {
        let result = atomic(&c, |c| {
            let funding = trial::funding(
                c,
                "b",
                T,
                overflow,
                trial::Supply::Evaluated {
                    offers: &mut Vec::new(),
                    required_search: false,
                },
            )?;
            begin_with_ceiling_tx(
                c,
                &Purchase {
                    api: Api::Responses,
                    buyer: "b",
                    key: if overflow { "subscription" } else { "web" },
                    idem: "second",
                    hash: "hash",
                    model: MODEL,
                    terms: &t,
                    deadline: T + 60000,
                    bounds: BOUNDS,
                },
                T,
                None,
                &funding,
                None,
                None,
            )
        });
        assert_eq!(
            result.unwrap_err().code(),
            Some("token_market_balance_busy")
        );
    }
}
