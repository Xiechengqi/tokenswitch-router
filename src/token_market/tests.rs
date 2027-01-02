mod balance;
pub(crate) use balance::running_paid_request;
mod conversation_usage;
mod fallback;
mod hot_queries;
mod restart;
mod trials;
use super::*;
use crate::{market_wallet as wallet, share_value_pricing::ValueTokens};
use billing::*;
use scheduler::*;
use std::collections::BTreeSet;

const T: i64 = 1_800_000_000_000;
const MODEL: &str = "gpt-6.3-astra";
pub(super) fn memory(cents: i64) -> Connection {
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
    wallet::credit_verified_topup_tx(&c, "b", "topup", cents, "proof", &at).unwrap();
    c
}
pub(super) fn terms(c: &Connection) -> pricing::Terms {
    let catalog = crate::model_price_catalog::load(c, T / 1000).unwrap();
    pricing::freeze(
        &catalog,
        MODEL,
        "standard",
        T,
        100_000,
        1,
        &crate::market_commission::Terms {
            rate_bps: 1000,
            policy_version: 1,
            effective_at: time(T).unwrap(),
        },
    )
    .unwrap()
}

pub(super) fn set_price(c: &Connection, key: &str, input: i64, output: i64, at: i64) {
    crate::model_price_catalog::upsert_admin_price(
        c,
        &crate::model_price_catalog::AdminModelPriceInput {
            price_key: key.into(),
            display_name: key.into(),
            input: input * 1_000_000,
            output: output * 1_000_000,
            cache_read: 500000,
            cache_write_5m: 0,
            cache_write_1h: None,
            expected_effective_from: None,
            expect_unpriced: false,
        },
        at / 1000,
    )
    .unwrap();
}

#[test]
fn a_catalog_reload_cannot_reprice_an_inflight_order() {
    let c = memory(200);
    set_price(&c, MODEL, 4, 20, T);
    let old = terms(&c);
    let a = start(&c, &old, &[offer("1", "a")], T).unwrap();
    set_price(&c, MODEL, 5, 30, T + 1000);
    let catalog = crate::model_price_catalog::load(&c, T / 1000 + 1).unwrap();
    assert_ne!(
        old.price,
        pricing::tariff(
            &catalog,
            MODEL,
            crate::model_pricing::ServiceTier::Standard,
            T + 1000
        )
        .unwrap()
    );
    atomic(&c, |c| settle_tx(c, &a.order, complete(5000), T + 2000)).unwrap();
    assert_eq!(
        billed(&c, &a.order).1,
        old.units(
            &ValueTokens {
                output: 5000,
                ..Default::default()
            },
            0
        )
        .unwrap()
        .0
    );
}
pub(super) fn offer(pool: &str, share: &str) -> Offer {
    Offer {
        allow_trial: false,
        quote: None,
        search: None,
        window: Default::default(),
        pool: pool.into(),
        share: share.into(),
        seller: "s".into(),
        coefficient_ppm: 100_000,
        binding: Binding {
            api: Api::Responses,
            admission: None,
            installation: "i".into(),
            provider: "p".into(),
            provider_type: "codex_oauth".into(),
            app: "codex".into(),
            revision: 1,
            grant_revision: 1,
            email: "token@test.net".into(),
            subdomain: "sample".into(),
        },
        concurrency: 100,
        share_limit: 100,
        router_active: 0,
        unconfirmed: false,
        confirmed_at_ms: None,
    }
}
const BOUNDS: Bounds = Bounds {
    input_estimate: 1000,
    input_cap: 400_000,
    output_cap: 131_072,
};
fn any(_: &Offer) -> Result<bool> {
    Ok(true)
}
pub(super) fn start(
    c: &Connection,
    t: &pricing::Terms,
    offers: &[Offer],
    now: i64,
) -> Result<Attempt> {
    start_as(c, "web", t, offers, now)
}
/// The account rests until `until`; 0 ends it without a trace.
fn rest(c: &Connection, pool: &str, until: i64) {
    let scope = format!("account/{pool}");
    c.execute(
        "DELETE FROM token_market_circuits WHERE scope=?1",
        params![scope],
    )
    .unwrap();
    if until > 0 {
        c.execute(
            "INSERT INTO token_market_circuits(scope,failures,until_ms,touched_ms,reason) VALUES(?1,1,?2,?3,'rate_limited')",
            params![scope, until, T],
        )
        .unwrap();
    }
}
fn start_as(
    c: &Connection,
    key: &str,
    t: &pricing::Terms,
    offers: &[Offer],
    now: i64,
) -> Result<Attempt> {
    start_bounded(c, key, t, offers, now, BOUNDS)
}
fn start_bounded(
    c: &Connection,
    key: &str,
    t: &pricing::Terms,
    offers: &[Offer],
    now: i64,
    bounds: Bounds,
) -> Result<Attempt> {
    atomic(c, |c| {
        let id = begin_tx(
            c,
            &Purchase {
                api: Api::Responses,
                buyer: "b",
                key,
                idem: &Uuid::new_v4().to_string(),
                hash: "hash",
                model: MODEL,
                terms: t,
                deadline: now + 600000,
                bounds,
            },
            now,
        )?;
        let a = allocate_tx(c, &id, offers, None, now, &any)?;
        c.execute(
            "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
            params![a.id, now],
        )?;
        Ok(a)
    })
}
fn billed(c: &Connection, id: &str) -> (i64, i64, i64) {
    c.query_row(
        "SELECT due_units,paid_units,fee_units FROM token_market_orders WHERE id=?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}
fn complete(n: u64) -> Outcome<'static> {
    Outcome::Complete(ValueTokens {
        output: n,
        ..Default::default()
    })
}

/// One synthetic supplier, with the real buyer, subscription Key, wallet and settlement.
pub(crate) fn continue_with_test_offer(
    c: &Connection,
    grant: &crate::share_daily::usage::Overflow,
    idem: &str,
) -> Result<()> {
    let ts = now();
    // Reading the catalog opens a transaction of its own.
    let terms = terms(c);
    atomic(c, |c| {
        grant.verify(c, ts)?;
        let id = begin_tx(
            c,
            &Purchase {
                api: Api::Responses,
                buyer: &grant.buyer,
                key: &grant.key,
                idem,
                hash: "fixture",
                model: MODEL,
                terms: &terms,
                deadline: ts + 60_000,
                bounds: BOUNDS,
            },
            ts,
        )?;
        let a = allocate_tx(c, &id, &[offer("pool", "source")], None, ts, &any)?;
        c.execute(
            "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
            params![a.id, ts],
        )?;
        settle_tx(c, &id, complete(100), ts + 1)
    })
}
#[test]
fn incomplete_cache_tariff_cannot_be_published_even_for_short_input() {
    let c = memory(100);
    c.execute(
        "INSERT INTO model_price_catalog(price_key,effective_from,display_name,source,updated_at)
        VALUES ('partial-test',100,'Partial','admin',100)",
        [],
    )
    .unwrap();
    c.execute("INSERT INTO model_price_rates(price_key,effective_from,service_tier,context_tier,
        input_micros_per_1m,output_micros_per_1m,cache_read_micros_per_1m,cache_write_5m_micros_per_1m)
        VALUES ('partial-test',100,'standard','base',1000000,2000000,0,0)", []).unwrap();
    let freeze = || {
        let catalog = crate::model_price_catalog::load(&c, T / 1000).unwrap();
        assert!(catalog.price_at("partial-test", T / 1000).is_some());
        pricing::freeze(
            &catalog,
            "partial-test",
            "standard",
            T,
            100_000,
            1,
            &crate::market_commission::Terms {
                rate_bps: 1000,
                policy_version: 1,
                effective_at: time(T).unwrap(),
            },
        )
    };
    assert_eq!(
        freeze().unwrap_err().code(),
        Some("market_price_unavailable")
    );
    c.execute("UPDATE model_price_rates SET cache_read_micros_per_1m=100000 WHERE price_key='partial-test'", []).unwrap();
    freeze().unwrap();
}

#[test]
fn a_seller_review_allows_orders_but_defers_credit_until_resolved() {
    use crate::market_reconcile::{case_tx, is_finance_hold};
    for code in [
        "provider_liability_mismatch",
        "wallet_projection_mismatch",
        "journal_unsealed",
    ] {
        let c = memory(100);
        case_tx(&c, code, "provider", "s", &time(T).unwrap()).unwrap();
        let a = start(&c, &terms(&c), &[offer("p", "a")], T).unwrap();
        assert!(supply::confirm_seller(&c, &a.offer, T).unwrap());
        atomic(&c, |c| settle_tx(c, &a.order, complete(1000), T)).unwrap();
        let (_, paid, fee) = billed(&c, &a.order);
        assert!(paid > fee);
        if code != "wallet_projection_mismatch" {
            let refund = atomic(&c, |c| {
                payout_tx(c, &a.order, "owner", "refunded", "refund", T + 1)
            });
            assert!(is_finance_hold(&refund.unwrap_err()));
        }
        let due = T + MATURITY_MS;
        let balance = || wallet::wallet_snapshot_tx(&c, "s").unwrap().available_units;
        assert!(is_finance_hold(
            &worker::mature_one_batch(&c, due).unwrap_err()
        ));
        assert_eq!(balance(), 0);
        c.execute(
            "UPDATE market_finance_reconciliation_cases SET status='resolved' WHERE status='open'",
            [],
        )
        .unwrap();
        assert_eq!(worker::mature_one_batch(&c, due + 300_000).unwrap(), 1);
        assert_eq!(worker::mature_one_batch(&c, due + 600_000).unwrap(), 0);
        assert_eq!(balance(), paid - fee);
        assert!(verified_tx(&c, &a.order).unwrap());
    }
}

#[test]
fn a_buyer_review_still_blocks_refunds() {
    let c = memory(100);
    let a = start(&c, &terms(&c), &[offer("p", "a")], T).unwrap();
    atomic(&c, |c| settle_tx(c, &a.order, complete(1000), T)).unwrap();
    crate::market_reconcile::case_tx(
        &c,
        "wallet_projection_mismatch",
        "wallet",
        "b",
        &time(T).unwrap(),
    )
    .unwrap();
    let refund = atomic(&c, |c| {
        payout_tx(c, &a.order, "owner", "refunded", "refund", T + 1)
    });
    assert!(crate::market_reconcile::is_finance_hold(
        &refund.unwrap_err()
    ));
}

#[test]
fn first_paid_sale_is_per_share_even_across_days_and_opt_out() {
    let c = memory(1000);
    let t = terms(&c);
    let settle = |share: &str, at, outcome| {
        let a = start(&c, &t, &[offer(share, share)], at).unwrap();
        atomic(&c, |c| settle_tx(c, &a.order, outcome, at)).unwrap();
        billed(&c, &a.order)
    };
    let count = || {
        c.query_row(
            "SELECT count(*) FROM market_notification_outbox WHERE event_kind='market_sold'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    for (i, outcome) in [
        Outcome::Interrupted("network"),
        Outcome::Failed("failure"),
        complete(0),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(settle("a", T + i as i64, outcome).1, 0);
        assert_eq!(count(), 0);
    }
    let (_, paid, fee) = settle("a", T + 3, complete(5000));
    assert_eq!(count(), 1);
    let raw: String = c.query_row(
        "SELECT payload_json FROM market_notification_outbox WHERE event_kind='market_sold'
         AND recipient_user_id='s' AND object_kind='token_listing' AND object_id='a' AND mandatory=0",
        [], |r| r.get(0)).unwrap();
    let p: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(p["share"], "a");
    assert_eq!(p["model"], t.price_key);
    assert_eq!(p["netUnits"], (paid - fee).to_string());
    for at in [T + 4, T + 86400000] {
        assert!(settle("a", at, complete(5000)).1 > 0);
        assert_eq!(count(), 1);
    }
    assert!(settle("b", T + 86400001, complete(5000)).1 > 0);
    assert_eq!(count(), 2);
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('s','market_sold',0,'now')",
        [],
    )
    .unwrap();
    settle("c", T + 86400002, complete(5000));
    c.execute("UPDATE market_notification_preferences SET enabled=1", [])
        .unwrap();
    settle("c", T + 2 * 86400000, complete(5000));
    assert_eq!(count(), 2);
}

#[test]
fn exact_price_shortfall_maturity_and_audit() {
    let c = memory(12);
    let t = terms(&c);
    let usage = ValueTokens {
        fresh_input: 2000,
        cache_read: 8000,
        output: 1000,
        ..Default::default()
    };
    let (paid, carry) = t.units(&usage, 0).unwrap();
    assert_eq!(paid, 51_148);
    assert_eq!(t.units(&usage, carry).unwrap().0, 51_149);
    let a = start(&c, &t, &[offer("p", "a")], T).unwrap();
    assert!(start(&c, &t, &[offer("p", "a")], T).is_err());
    atomic(&c, |c| settle_tx(c, &a.order, complete(45000), T)).unwrap();
    atomic(&c, |c| settle_tx(c, &a.order, complete(80000), T)).unwrap();
    assert_eq!(billed(&c, &a.order), (1_555_200, 1_036_800, 103_680));
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().posted_units, 0);
    assert!(verified_tx(&c, &a.order).unwrap());
    let later = T + 7 * 86400000;
    let update = |state, ts| atomic(&c, |c| payout_tx(c, &a.order, "router", state, "test", ts));
    assert!(update("credited", later - 1).is_err());
    update("disputed", T).unwrap();
    assert!(update("credited", later).is_err());
    update("pending", later).unwrap();
    update("credited", later).unwrap();
    update("credited", later).unwrap();
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "s").unwrap().available_units,
        933120
    );
    for id in ["b", "s"] {
        wallet::reconcile_wallet_tx(&c, id).unwrap()
    }
    assert_eq!(
        crate::market_reconcile::audit_finance_tx(&c, &time(later).unwrap()).unwrap(),
        0
    );
}
#[test]
fn threshold_concurrent_holds_and_timeout() {
    let c = memory(25);
    let t = terms(&c);
    let offers = [offer("p", "a")];
    let first = start(&c, &t, &offers, T).unwrap();
    let second = start(&c, &t, &offers, T).unwrap();
    atomic(&c, |c| settle_tx(c, &first.order, complete(45000), T)).unwrap();
    assert_eq!(billed(&c, &first.order).1, 1296000);
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units,
        MINIMUM
    );
    assert!(atomic(&c, |c| expire_tx(c, &second.order, T + 600000)).unwrap());
    assert_eq!(billed(&c, &second.order).1, 0);
    let a = start(&c, &t, &offers, T + 600001).unwrap();
    atomic(&c, |c| settle_tx(c, &a.order, complete(250), T + 600002)).unwrap();
    assert!(matches!(
        start(&c, &t, &offers, T + 600003),
        Err(AppError::Coded {
            status: axum::http::StatusCode::PAYMENT_REQUIRED,
            ..
        })
    ));
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().available_units,
        855360
    );
    wallet::reconcile_wallet_tx(&c, "b").unwrap();
}
#[test]
fn model_faults_need_two_orders_and_longer_rests_need_two_buyers() {
    let c = memory(500);
    wallet::credit_verified_topup_tx(&c, "b2", "topup2", 500, "proof2", &time(T).unwrap()).unwrap();
    let t = terms(&c);
    let offers = [offer("p", "a")];
    let turn = |buyer, effect, at| {
        atomic(&c, |c| {
            let id = pending_for(c, &t, at, buyer, MODEL)?;
            let a = allocate_tx(c, &id, &offers, None, at, &any)?;
            let success = effect == Effect::Success;
            let reason = if success {
                "completed"
            } else {
                "upstream_error"
            };
            c.execute(
                "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
                params![a.id, at],
            )?;
            finish_tx(
                c,
                &a.id,
                effect,
                reason,
                Some(if success { 200 } else { 500 }),
                0,
                at,
            )?;
            settle_tx(
                c,
                &id,
                if success {
                    complete(10)
                } else {
                    Outcome::Failed(reason)
                },
                at,
            )?;
            Ok(load(c, &offers[0], MODEL, at)?.until)
        })
        .unwrap()
    };
    assert_eq!(turn("b2", Effect::Model, T), 0);
    assert_eq!(turn("b", Effect::Success, T + 1), 0);
    assert_eq!(turn("b", Effect::Model, T + 2), 0);
    let mut at = T + 3;
    for _ in 0..3 {
        assert_eq!(turn("b", Effect::Model, at), at + 60_000);
        at += 60_000;
    }
    assert_eq!(turn("b2", Effect::Model, at), at + 600_000);
    at += 600_000;
    assert_eq!(turn("b", Effect::Success, at), 0);
    assert_eq!(turn("b", Effect::Model, at + 1), 0);
    assert_eq!(turn("b", Effect::Model, at + 2), at + 60_002);
    assert_eq!(turn("b", Effect::Model, at + 60_002), at + 120_002);
    at += 120_002;
    assert_eq!(turn("b", Effect::Success, at), 0);
    assert_eq!(turn("b2", Effect::Model, at + 1), 0);
    assert_eq!(turn("b", Effect::Model, at + 2), at + 60_002);
    assert_eq!(turn("b", Effect::Model, at + 60_002), at + 660_002);
}

#[test]
fn model_hints_throttling_and_capacity_still_rest_immediately() {
    let c = memory(500);
    let t = terms(&c);
    for (why, hint, delay) in [
        ("upstream_error", T + 90_000, 90_000),
        ("upstream_timeout", T + 1, 60_000),
        ("model_throttled", 0, 60_000),
        ("model_capacity", 0, 60_000),
    ] {
        let a = start(&c, &t, &[offer(why, why)], T).unwrap();
        finish_tx(&c, &a.id, Effect::Model, why, Some(503), hint, T).unwrap();
        assert_eq!(load(&c, &a.offer, MODEL, T).unwrap().until, T + delay);
    }
}

#[test]
fn independent_pool_fairness_and_probe_generations() {
    let c = memory(500); // Cover the group of 11 simultaneous orders below.
    let t = terms(&c);
    let offers = [
        offer("0", "a"),
        offer("0", "d"),
        offer("1", "b"),
        offer("2", "c"),
    ];
    let mut counts = [0; 3];
    for _ in 0..90 {
        let a = start(&c, &t, &offers, T).unwrap();
        counts[a.offer.pool.parse::<usize>().unwrap()] += 1;
        atomic(&c, |c| {
            settle_tx(c, &a.order, Outcome::Interrupted("network"), T)
        })
        .unwrap();
    }
    assert_eq!(counts, [30, 30, 30]);
    let os = &offers[..1];
    let group = (0..11)
        .map(|_| start(&c, &t, os, T).unwrap())
        .collect::<Vec<_>>();
    let end = |a: &Attempt, e, at| {
        atomic(&c, |c| {
            finish_tx(c, &a.id, e, "failure", Some(500), 0, at)?;
            settle_tx(c, &a.order, Outcome::Failed("failure"), at)
        })
        .unwrap()
    };
    for a in &group[..10] {
        end(a, Effect::Model, T)
    }
    assert_eq!(load(&c, &os[0], MODEL, T).unwrap().until, T + 60000);
    assert!(start(&c, &t, os, T + 59999).is_err());
    let a = start(&c, &t, os, T + 60000).unwrap();
    assert!(start(&c, &t, os, T + 60000).is_err());
    end(&a, Effect::Model, T + 60001);
    end(&group[10], Effect::Success, T + 60002);
    assert_eq!(
        load(&c, &os[0], MODEL, T + 60003).unwrap().until,
        T + 120001
    );
    assert_eq!(load(&c, &os[0], "other", T + 60003).unwrap().until, 0);
    let b = start(&c, &t, os, T + 660001).unwrap();
    end(&b, Effect::Success, T + 660002);
    let d = start(&c, &t, os, T + 660003).unwrap();
    end(&d, Effect::Account, T + 660004);
    assert_eq!(
        load(&c, &os[0], "other", T + 660005).unwrap().until,
        T + 720004
    );
}

#[test]
fn a_refused_account_is_retried_within_half_an_hour_until_an_order_succeeds() {
    let c = memory(300);
    let t = terms(&c);
    let one = [offer("0", "a")];
    let mut at = T;
    let mut turn = |why: Option<&'static str>, rest: i64| {
        let a = start(&c, &t, &one, at).unwrap();
        atomic(&c, |c| {
            let (effect, reason, http) = match why {
                Some(why) => (Effect::Account, why, 401),
                None => (Effect::Success, "success", 200),
            };
            finish_tx(c, &a.id, effect, reason, Some(http), 0, at)?;
            settle_tx(c, &a.order, Outcome::Failed("failure"), at)
        })
        .unwrap();
        let load = load(&c, &one[0], MODEL, at).unwrap();
        assert_eq!(load.until, if rest > 0 { at + rest * 60_000 } else { 0 });
        at += rest * 60_000 + 1;
        load.refused
    };
    // One refusal may be a glitch.
    assert!(!turn(Some("account_refused"), 1));
    for rest in [10, 30, 30, 30] {
        assert!(turn(Some("account_refused"), rest));
    }
    assert!(!turn(None, 0));
    assert!(!turn(Some("account_unavailable"), 1));
    assert!(!turn(Some("account_unavailable"), 10));
}

#[test]
fn same_binding_exact_model_and_passthrough_filters() {
    use crate::models::{ShareAppProvider, ShareProviderModelPolicy::*};
    use crate::request_model_filter::{FilterMode::*, RequestModelFilter};
    let p = supply::Product {
        model: MODEL.into(),
        price_key: "alias".into(),
        enabled: true,
        revision: 1,
        sources: [("codex_oauth".into(), None)].into(),
        rates: Default::default(),
        api: Default::default(),
        effective: routes::defaults(),
        api_rules: Default::default(),
    };
    let mut v = ShareAppProvider {
        id: "a".into(),
        app: "codex".into(),
        enabled: true,
        provider_type: Some("codex_oauth".into()),
        ..Default::default()
    };
    let allowed =
        |v: &ShareAppProvider| supply::match_policy(&p, "a", v, v.provider_type.as_deref());
    assert!(!allowed(&v));
    for id in [
        MODEL,
        "gpt-6.3-astra-law",
        "gpt-6.3-astra-healthcare",
        "alias",
        "GPT-6.3-ASTRA",
    ] {
        v.model_policy = Some(Single {
            upstream_model: id.into(),
        });
        assert_eq!(allowed(&v), id == MODEL);
    }
    for (mode, id, pass) in [
        (Allowlist, MODEL, true),
        (Allowlist, "other", false),
        (Denylist, MODEL, false),
        (Denylist, "other", true),
    ] {
        v.model_policy = Some(Passthrough {
            request_filter: Some(RequestModelFilter {
                mode,
                models: vec![id.into()],
            }),
        });
        assert_eq!(allowed(&v), pass);
    }
    v.model_policy = Some(Passthrough {
        request_filter: None,
    });
    assert!(allowed(&v));
    assert!(!supply::match_policy(
        &p,
        "b",
        &v,
        v.provider_type.as_deref()
    ));
    for wrong in [
        ShareAppProvider {
            app: "claude".into(),
            ..v.clone()
        },
        ShareAppProvider {
            enabled: false,
            ..v.clone()
        },
        ShareAppProvider {
            provider_type: Some("codex".into()),
            ..v
        },
    ] {
        assert!(!allowed(&wrong));
    }
    assert_eq!(
        email("https://SGPTokenswitch.CC.:4100/path"),
        "token@sgptokenswitch.cc"
    );
}

#[test]
fn retries_keep_one_hold_and_cross_model_limits() {
    let c = memory(100);
    let t = terms(&c);
    let mut offers = [
        offer("1", "a"),
        offer("2", "b"),
        offer("3", "c"),
        offer("4", "d"),
    ];
    offers[0].concurrency = 1;
    let mut a = start(&c, &t, &offers[..1], T).unwrap();
    assert!(load(&c, &offers[0], "other", T).unwrap().busy);
    let mut dupe = offer("1", "another");
    dupe.share_limit = 1;
    assert!(load(&c, &dupe, "other", T).unwrap().busy);
    let mut used = BTreeSet::new();
    for i in 1..=3 {
        assert!(used.insert(a.offer.pool.clone()));
        assert_eq!(
            wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units,
            MINIMUM
        );
        atomic(&c, |c| {
            finish_tx(c, &a.id, Effect::Neutral, "capacity", Some(429), 0, T + i)
        })
        .unwrap();
        let next = atomic(&c, |c| allocate_tx(c, &a.order, &offers, None, T + i, &any));
        if i == 3 {
            assert!(next.is_err());
            break;
        }
        a = next.unwrap();
    }
    atomic(&c, |c| {
        settle_tx(c, &a.order, Outcome::Failed("capacity"), T + 4)
    })
    .unwrap();
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units, 0);
    assert!(verified_tx(&c, &a.order).unwrap());
}

#[test]
fn only_new_model_catalog_can_restore_denial_and_probes_expire() {
    let c = memory(100);
    let t = terms(&c);
    let mut os = [offer("1", "a")];
    os[0].unconfirmed = true;
    let a = start(&c, &t, &os, T).unwrap();
    assert!(start(&c, &t, &os, T).is_err());
    atomic(&c, |c| {
        finish_tx(
            c,
            &a.id,
            Effect::Denied,
            "model_denied",
            Some(404),
            0,
            T + 1,
        )?;
        settle_tx(c, &a.order, Outcome::Failed("model_denied"), T + 1)
    })
    .unwrap();
    for at in [None, Some(T), Some(T + 1), Some(T + 10)] {
        os[0].confirmed_at_ms = at;
        assert!(start(&c, &t, &os, T + 3).is_err());
    }
    os[0].confirmed_at_ms = Some(T + 2);
    os[0].unconfirmed = false;
    let b = start(&c, &t, &os, T + 3).unwrap();
    assert!(start(&c, &t, &os, T + 4).is_err());
    atomic(&c, |c| expire_tx(c, &b.order, T + 600004)).unwrap();
    assert!(verified_tx(&c, &b.order).unwrap());
    os[0].confirmed_at_ms = Some(T + 600005);
    let r = start(&c, &t, &os, T + 600006).unwrap();
    atomic(&c, |c| {
        finish_tx(
            c,
            &r.id,
            Effect::Success,
            "completed",
            Some(200),
            0,
            T + 600007,
        )?;
        settle_tx(c, &r.order, complete(1), T + 600007)
    })
    .unwrap();
    assert_eq!(load(&c, &os[0], MODEL, T + 600008).unwrap().until, 0);
}

#[test]
fn price_snapshot_long_context_tiny_charges_and_restart_boundaries() {
    let c = memory(200);
    let t = terms(&c);
    let tokens = |n| ValueTokens {
        fresh_input: n,
        cache_read: 1,
        ..Default::default()
    };
    let base = t.units(&tokens(271999), 0).unwrap().0;
    let long = t.units(&tokens(272000), 0).unwrap().0;
    assert_eq!((base, long), (1_880_057, 3_760_128));
    let tiny = ValueTokens {
        cache_read: 1,
        ..Default::default()
    };
    let mut fraction = 0;
    let sum: i64 = (0..1000)
        .map(|_| {
            let (charge, left) = t.units(&tiny, fraction).unwrap();
            fraction = left;
            charge
        })
        .sum();
    assert_eq!(sum, 345);
    let os = [offer("1", "a")];
    let pre = atomic(&c, |c| {
        begin_tx(
            c,
            &Purchase {
                api: Api::Responses,
                buyer: "b",
                key: "k",
                idem: "x",
                hash: "h",
                model: MODEL,
                terms: &t,
                deadline: T + 1,
                bounds: BOUNDS,
            },
            T,
        )
    })
    .unwrap();
    assert!(atomic(&c, |c| replay_tx(c, "b", "x", "different")).is_err());
    let a = start(&c, &t, &os, T).unwrap();
    c.execute("UPDATE token_market_settings SET enabled=0", [])
        .unwrap();
    c.execute(
        "UPDATE token_market_suppliers SET coefficient_ppm=200000",
        [],
    )
    .unwrap();
    let rollback = atomic(&c, |c| {
        settle_tx(c, &a.order, complete(5000), T)?;
        Err::<(), _>(inactive())
    });
    assert!(rollback.is_err());
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units,
        2 * MINIMUM
    );
    atomic(&c, |c| settle_tx(c, &a.order, complete(5000), T + 1)).unwrap();
    assert_eq!(billed(&c, &a.order).1, 172800);
    assert!(
        c.execute(
            "UPDATE token_market_orders SET paid_units=0 WHERE id=?1",
            params![a.order]
        )
        .is_err()
    );
    atomic(&c, |c| expire_tx(c, &pre, T + 2)).unwrap();
    assert!(verified_tx(&c, &pre).unwrap());
    assert!(verified_tx(&c, &a.order).unwrap());
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units, 0);
}

#[test]
fn daily_summaries_match_immutable_orders_across_midnight_refunds_and_disputes() {
    let c = memory(500);
    let t = terms(&c);
    let day = T / 86400000 + 1;
    let midnight = day * 86400000;
    let seller = || {
        control::summary_tx(&c, "seller", "s", day, day)
            .unwrap()
            .remove(0)
    };
    let aggregate = || {
        for (lhs, rhs) in [
            ("token_market_daily", "token_market_daily_rebuilt"),
            ("token_market_daily_rebuilt", "token_market_daily"),
        ] {
            let sql =
                format!("SELECT count(*) FROM (SELECT * FROM {lhs} EXCEPT SELECT * FROM {rhs})");
            assert_eq!(c.query_row(&sql, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        }
    };
    let a = start(&c, &t, &[offer("p", "sh")], midnight - 5).unwrap();
    assert_eq!(seller()["heldUnits"], "864000");
    assert!(
        control::summary_tx(&c, "buyer", "other", day, day)
            .unwrap()
            .is_empty()
    );
    let second = start(&c, &t, &[offer("p", "sh")], midnight).unwrap();
    for current in [&a, &second] {
        atomic(&c, |c| {
            settle_tx(c, &current.order, complete(5000), midnight + 1)
        })
        .unwrap();
    }
    let row = seller();
    assert_eq!(row["requests"], 2);
    assert_eq!(row["todayRequests"], 1);
    assert_eq!(row["todayUnits"], "311040");
    assert_eq!(row["pendingUnits"], "311040");
    assert_eq!(row["heldUnits"], "0");
    assert_eq!(
        control::summary_tx(&c, "admin", "owner", day, day).unwrap()[0]["todayUnits"],
        "345600"
    );
    aggregate();
    for action in ["disputed", "pending", "disputed", "refunded"] {
        atomic(&c, |c| {
            payout_tx(c, &a.order, "owner", action, "test", midnight + 2)
        })
        .unwrap();
        let row = seller();
        assert_eq!(
            row["disputedUnits"],
            if action == "disputed" { "155520" } else { "0" }
        );
        aggregate();
    }
    assert_eq!(seller()["todayUnits"], "155520");
    assert_eq!(
        control::summary_tx(&c, "buyer", "b", day, day).unwrap()[0]["monthUnits"],
        "172800"
    );
    atomic(&c, |c| {
        payout_tx(
            c,
            &second.order,
            "router",
            "credited",
            "matured",
            midnight + 7 * 86400000 + 1,
        )
    })
    .unwrap();
    aggregate();
    assert_eq!(seller()["pendingUnits"], "0");
    let (net,credited,fee):(i64,i64,i64)=c.query_row("SELECT sum(net_amount_units-reversed_units),sum(converted_units),
        sum(commission_units-commission_reversed_units) FROM market_provider_display_income WHERE provider_user_id='s'
        AND income_kind='token_order'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!((net, credited, fee), (155520, 155520, 17280));
}

fn reason(c: &Connection, id: &str) -> (String, String) {
    c.query_row(
        "SELECT status,coalesce(reason,'') FROM token_market_orders WHERE id=?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

fn request_bounds(limit: Option<u64>) -> Bounds {
    let mut body = json!({"model":MODEL,"input":"hi"});
    if let Some(n) = limit {
        body["max_output_tokens"] = json!(n);
    }
    request::parse(&serde_json::to_vec(&body).unwrap())
        .unwrap()
        .bounds
}

fn assert_no_rejection(c: &Connection) {
    for sql in [
        "SELECT count(*) FROM token_market_blocks WHERE kind='share'",
        "SELECT count(*) FROM token_market_audit WHERE action='usage_rejected'",
        "SELECT count(*) FROM operator_alert_signal_outbox WHERE kind='market_token_usage_rejected'",
    ] {
        assert_eq!(
            c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap(),
            0,
            "{sql}"
        );
    }
}

#[test]
fn impossible_usage_costs_nothing_and_stops_the_share() {
    let c = memory(1000);
    let t = terms(&c);
    let small = request_bounds(Some(16));
    let large = request_bounds(Some(request::MAX_OUTPUT));
    assert!(large.output_cap > request::MAX_OUTPUT);
    let over = request::MAX_OUTPUT + 1;
    let cases = [
        (request_bounds(None), 0, 0, over),
        (small, 0, 0, over),
        (large, 0, 0, large.output_cap + 1),
        (small, small.input_cap, 1, 0),
        (small, small.input_cap + 1, 0, 900),
        (small, small.input_cap + 1, 0, over),
        (small, u64::MAX, 1, 900),
    ];
    for (i, (bounds, fresh_input, cache_read, output)) in cases.into_iter().enumerate() {
        let usage = ValueTokens {
            fresh_input,
            cache_read,
            output,
            ..Default::default()
        };
        let share = format!("share-{i}");
        let a = start_bounded(&c, "web", &t, &[offer("p", &share)], T, bounds).unwrap();
        atomic(&c, |c| {
            settle_tx(c, &a.order, Outcome::Complete(usage), T + 1)
        })
        .unwrap();
        assert_eq!(billed(&c, &a.order), (0, 0, 0));
        assert_eq!(
            reason(&c, &a.order),
            ("interrupted".into(), "usage_out_of_range".into())
        );
        assert!(verified_tx(&c, &a.order).unwrap());
        let block = supply::pause(&c, "s", &share).unwrap().unwrap();
        assert_eq!(block.reason(), "usage_rejected");
        assert_eq!(
            block.evidence(&c, &share, "s").unwrap(),
            Some(json!({
                "atMs": T + 1, "model": MODEL, "output": usage.output.to_string(),
                "outputCap": bounds.output_cap.to_string()
            }))
        );
        assert!(block.evidence(&c, &share, "other").unwrap().is_none());
        for sql in [
            "SELECT count(*) FROM token_market_blocks WHERE kind='share' AND subject=?1",
            "SELECT count(*) FROM token_market_audit WHERE action='usage_rejected'
                AND json_extract(details_json,'$.shareId')=?1",
            "SELECT count(*) FROM operator_alert_signal_outbox WHERE kind='market_token_usage_rejected'
                AND json_extract(details_json,'$.shareId')=?1",
        ] {
            assert_eq!(
                c.query_row(sql, params![share], |r| r.get::<_, i64>(0))
                    .unwrap(),
                1
            );
        }
    }
    // The exact bound is still a normal order.
    let a = start(&c, &t, &[offer("p", "a")], T).unwrap();
    atomic(&c, |c| {
        settle_tx(c, &a.order, complete(BOUNDS.output_cap), T + 1)
    })
    .unwrap();
    assert_eq!(reason(&c, &a.order).0, "success");
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units, 0);
    wallet::reconcile_wallet_tx(&c, "b").unwrap();
}

#[test]
fn historical_settlements_keep_their_original_bounds_and_outcomes() {
    let c = memory(1000);
    let t = terms(&c);
    let large = request_bounds(Some(request::MAX_OUTPUT));
    let a = start_bounded(&c, "web", &t, &[offer("p", "a")], T, large).unwrap();
    atomic(&c, |c| {
        settle_tx(c, &a.order, complete(large.output_cap), T + 1)
    })
    .unwrap();
    assert_eq!(reason(&c, &a.order).0, "success");
    assert!(verified_tx(&c, &a.order).unwrap());

    let a = start_bounded(
        &c,
        "web",
        &t,
        &[offer("p", "a")],
        T,
        request_bounds(Some(16)),
    )
    .unwrap();
    atomic(&c, |c| {
        settle_tx(
            c,
            &a.order,
            Outcome::Interrupted("usage_out_of_range"),
            T + 1,
        )
    })
    .unwrap();
    assert!(verified_tx(&c, &a.order).unwrap());
    assert_eq!(billed(&c, &a.order), (0, 0, 0));
}

#[test]
fn a_claim_holds_payout_without_moving_money() {
    let c = memory(100);
    let t = terms(&c);
    let paid = |ts| {
        let a = start(&c, &t, &[offer("p", "a")], ts).unwrap();
        atomic(&c, |c| settle_tx(c, &a.order, complete(100), ts)).unwrap();
        a.order
    };
    let claim = |buyer: &str, id: &str, ts| {
        atomic(&c, |c| {
            claim_tx(c, buyer, id, "unavailable", "wrong answer", ts)
        })
    };
    let payout = |id: &str| {
        c.query_row(
            "SELECT payout FROM token_market_orders WHERE id=?1",
            params![id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let id = paid(T);
    assert!(claim("other", &id, T).is_err());
    claim("b", &id, T).unwrap();
    claim("b", &id, T).unwrap();
    assert_eq!(payout(&id), "disputed");
    assert!(verified_tx(&c, &id).unwrap());
    atomic(&c, |c| payout_tx(c, &id, "owner", "disputed", "look", T)).unwrap();
    let resolution = || {
        c.query_row(
            "SELECT resolution FROM token_market_claims WHERE order_id=?1",
            params![id],
            |r| r.get::<_, Option<String>>(0),
        )
        .unwrap()
    };
    assert_eq!(resolution(), None);
    atomic(&c, |c| payout_tx(c, &id, "owner", "refunded", "agreed", T)).unwrap();
    assert_eq!(resolution().as_deref(), Some("refunded"));
    let late = paid(T);
    assert!(claim("b", &late, T + 7 * 86_400_000).is_err());
    for _ in 0..5 {
        claim("b", &paid(T), T).unwrap();
    }
    assert!(claim("b", &late, T).is_err());
    let open: String = c
        .query_row(
            "SELECT order_id FROM token_market_claims WHERE resolved_ms IS NULL LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(atomic(&c, |c| resolve_claim_tx(c, &open, "dismissed", T)).unwrap());
    assert!(!atomic(&c, |c| resolve_claim_tx(c, &open, "dismissed", T)).unwrap());
    claim("b", &late, T).unwrap();
}

#[test]
fn unexplained_outcomes_cool_down_only_as_a_run() {
    let c = memory(300);
    let t = terms(&c);
    let os = [offer("p", "a")];
    let end = |effect, ts| {
        let a = start(&c, &t, &os, ts).unwrap();
        atomic(&c, |c| {
            finish_tx(c, &a.id, effect, "outcome_unknown", Some(503), 0, ts)?;
            settle_tx(c, &a.order, Outcome::Failed("outcome_unknown"), ts)
        })
        .unwrap();
        load(&c, &os[0], MODEL, ts).unwrap().until
    };
    assert_eq!(end(Effect::Suspect, T), 0);
    assert_eq!(end(Effect::Suspect, T), 0);
    assert_eq!(end(Effect::Success, T), 0);
    assert_eq!(end(Effect::Suspect, T), 0);
    assert_eq!(end(Effect::Suspect, T), 0);
    assert_eq!(end(Effect::Suspect, T), T + 60_000);
    // A failed probe needs no further proof.
    assert_eq!(end(Effect::Suspect, T + 60_000), T + 660_000);
    // Capacity rests the pool without a strike or a probe.
    let later = T + 660_000;
    assert_eq!(end(Effect::Success, later), 0);
    assert_eq!(end(Effect::Busy, later), later + 15_000);
    start(&c, &t, &os, later + 15_000).unwrap();
    start(&c, &t, &os, later + 15_000).unwrap();
}

#[test]
fn a_refused_seller_is_skipped_and_a_session_stays_on_its_account() {
    let c = memory(300);
    let t = terms(&c);
    let mut bad = offer("0", "bad");
    bad.seller = "conflicted".into();
    let offers = [bad, offer("1", "b"), offer("2", "c")];
    let turn = |items: usize, os: &[Offer]| {
        atomic(&c, |c| {
            let id = begin_tx(
                c,
                &Purchase {
                    api: Api::Responses,
                    buyer: "b",
                    key: "web",
                    idem: &Uuid::new_v4().to_string(),
                    hash: "hash",
                    model: MODEL,
                    terms: &t,
                    deadline: T + 600000,
                    bounds: BOUNDS,
                },
                T,
            )?;
            let input = vec![String::from("same"); items];
            let session = Session {
                key: "chat",
                input: &input,
                home: "chat",
            };
            let a = allocate_tx(c, &id, os, Some(session), T, &|o| {
                Ok(o.seller != "conflicted")
            })?;
            c.execute(
                "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
                params![a.id, T],
            )?;
            finish_tx(c, &a.id, Effect::Success, "completed", Some(200), 0, T)?;
            settle_tx(c, &a.order, complete(100), T)?;
            confirm_session_tx(c, &a, T)?;
            Ok(a)
        })
    };
    let first = turn(1, &offers).unwrap();
    assert_ne!(first.offer.share, "bad");
    // Everything before the first turn came from somewhere else.
    assert_eq!(first.foreign_items, 1);
    let second = turn(5, &offers).unwrap();
    assert_eq!(second.offer.share, first.offer.share);
    assert_eq!(second.foreign_items, 1);
    let others = offers
        .iter()
        .filter(|o| o.share != first.offer.share)
        .cloned()
        .collect::<Vec<_>>();
    let moved = turn(7, &others).unwrap();
    assert_ne!(moved.offer.share, first.offer.share);
    assert_eq!(moved.foreign_items, 7);
    assert_eq!(turn(9, &others).unwrap().foreign_items, 7);
    // A compacted history is shorter and entirely of unknown origin.
    assert_eq!(turn(3, &others).unwrap().foreign_items, 3);
    assert!(turn(3, &offers[..1]).is_err());
    let mut cheaper = offer("4", "discount");
    cheaper.binding.provider_type = "codex".into();
    cheaper.coefficient_ppm = 50_000;
    // A better price does not interrupt a running conversation.
    let kept = turn(12, &[moved.offer.clone(), cheaper.clone()]).unwrap();
    assert_eq!(kept.offer.share, moved.offer.share);
    let moved = turn(12, &[cheaper]).unwrap();
    assert_eq!(moved.offer.share, "discount");
    assert_eq!(moved.foreign_items, 12);
}

#[test]
fn a_conversation_keeps_its_share_until_it_is_gone() {
    let c = memory(1000); // Earlier turns stay open across the 90% supplier quote.
    let t = terms(&c);
    let input = [hash("1")];
    let ask = |home: &str, key: &str, offers: &[Offer], at: i64, may_wait: bool| {
        atomic(&c, |c| {
            let order = pending(c, &t, at)?;
            let session = Session {
                key,
                input: &input,
                home,
            };
            let options = Options {
                may_wait,
                ..Default::default()
            };
            select_tx(c, &order, offers, Some(session), at, options, &any)
        })
    };
    let share = |r: Result<Attempt>| r.unwrap().offer.share;
    let (mut a, mut b) = (offer("a", "a"), offer("b", "b"));
    let both = [a.clone(), b.clone()];
    let first = share(ask("chat", "k1", &both, T, false));
    assert_eq!(first, "a");
    // At once, before anything was delivered, and under another Key.
    assert_eq!(share(ask("chat", "k2", &both, T, false)), "a");
    // A changed listing, and a new cheaper supplier.
    a.binding.revision += 1;
    b.coefficient_ppm = 1_000;
    let offers = [a.clone(), b.clone()];
    assert_eq!(share(ask("chat", "k1", &offers, T, false)), "a");
    assert_eq!(share(ask("new", "k1", &offers, T, false)), "b");

    // Full: wait once, then borrow, then come back.
    let mut full = a.clone();
    full.router_active = full.share_limit;
    let crowded = [full, b.clone()];
    let wait = ask("chat", "k1", &crowded, T, true).unwrap_err();
    assert_eq!(wait.code(), Some(scheduler::WAIT));
    assert_eq!(share(ask("chat", "k1", &crowded, T, false)), "b");
    assert_eq!(share(ask("chat", "k1", &offers, T, true)), "a");

    // Another Share of the same account before anyone else.
    let twin = offer("a", "twin");
    let mut c1 = a.clone();
    c1.router_active = c1.share_limit;
    assert_eq!(
        share(ask("chat", "k1", &[c1, b.clone(), twin], T, false)),
        "twin"
    );

    // Resting: it moves, and stays where it went.
    rest(&c, "a", T + 60_000);
    assert_eq!(
        share(ask("chat", "k1", &[a.clone(), b.clone()], T, true)),
        "b"
    );
    rest(&c, "a", 0);
    b.coefficient_ppm = 900_000;
    let offers = [a, b];
    assert_eq!(share(ask("chat", "k1", &offers, T, false)), "b");
    // After an hour of silence it starts over.
    let later = T + 3_600_001;
    assert_eq!(share(ask("chat", "k1", &offers, later, false)), "a");
}

/// A seller the buyer stopped using is simply absent from the offers.
#[test]
fn leaving_a_seller_moves_the_conversation_but_opens_no_extra_account() {
    let c = memory(1000);
    let t = terms(&c);
    let input = [hash("1")];
    let ask = |offers: &[Offer]| {
        atomic(&c, |c| {
            let order = pending(c, &t, T)?;
            let session = Session {
                key: "k",
                input: &input,
                home: "chat",
            };
            select_tx(
                c,
                &order,
                offers,
                Some(session),
                T,
                Options::default(),
                &any,
            )
        })
    };
    let mut second = offer("b", "b");
    second.seller = "s2".into();
    let both = [offer("a", "a"), second];
    let left = ask(&both).unwrap().offer.seller;
    assert_eq!(ask(&both).unwrap().offer.seller, left);
    let rest = both
        .iter()
        .filter(|o| o.seller != left)
        .cloned()
        .collect::<Vec<_>>();
    let moved = ask(&rest).unwrap().offer.seller;
    assert_ne!(moved, left);
    // The new Share is the conversation's own from now on.
    assert_eq!(ask(&both).unwrap().offer.seller, moved);

    // The accounts of a seller left behind still count towards today's five.
    for pool in ["a", "b", "x", "y", "z"] {
        c.execute(
            "INSERT OR REPLACE INTO token_market_sessions(session_key,share_id,binding,expires_ms)
             VALUES('reach/b/'||?1,'codex_oauth',?1,?2)",
            params![pool, T + 1],
        )
        .unwrap();
    }
    assert_eq!(
        ask(&[offer("new", "new")]).unwrap_err().code(),
        Some("model_temporarily_unavailable")
    );
    assert_eq!(ask(&rest).unwrap().offer.seller, moved);
}

#[test]
fn a_refused_home_is_left_only_when_the_account_is_in_trouble() {
    let c = memory(500);
    let t = terms(&c);
    let offers = [offer("a", "a"), offer("b", "b")];
    let input = [hash("1")];
    let session = |home| {
        Some(Session {
            key: "k",
            input: &input,
            home,
        })
    };
    for (home, effect, next) in [
        ("full", Effect::Share, "a"),
        ("banned", Effect::Account, "b"),
    ] {
        let at = T + if next == "b" { 3_600_001 } else { 0 };
        let ask = |ts| {
            atomic(&c, |c| {
                let id = pending(c, &t, ts)?;
                allocate_tx(c, &id, &offers, session(home), ts, &any)
            })
            .unwrap()
        };
        c.execute("DELETE FROM token_market_turns", []).unwrap();
        c.execute("UPDATE token_market_attempts SET finished_ms=started_ms,effect='neutral' WHERE finished_ms IS NULL", []).unwrap();
        c.execute("DELETE FROM token_market_circuits", []).unwrap();
        let only_a = [offers[0].clone()];
        let first = atomic(&c, |c| {
            let id = pending(c, &t, at)?;
            allocate_tx(c, &id, &only_a, session(home), at, &any)
        })
        .unwrap();
        finish_tx(&c, &first.id, effect, "x", Some(409), 0, at).unwrap();
        let second = allocate_tx(&c, &first.order, &offers, session(home), at, &any).unwrap();
        assert_eq!(second.offer.share, "b", "{home}");
        // Long enough for either rest to end.
        assert_eq!(ask(at + 120_000).offer.share, next, "{home}");
    }
}

fn rules(limit: Option<i64>, period: &str) -> keys::Rules {
    serde_json::from_value(
        json!({"label":" CI ","scope":{"codex_oauth":[MODEL]},"limitUnits":limit,
        "limitPeriod":period,"expiresMs":null}),
    )
    .unwrap()
}
fn refusal(result: Result<()>) -> String {
    result.unwrap_err().code().unwrap_or("other").into()
}
/// A published model, and a buyer who may create keys for it.
fn catalog(c: &Connection) {
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES('b','buyer@example.org',?1,?1,?1)",
        params![time(T).unwrap()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO token_market_products VALUES(?1,?1,1,'{\"codex_oauth\":null}',1)",
        params![MODEL],
    )
    .unwrap();
}

#[test]
fn subscription_limit_caps_parallel_settlements_and_survives_revoke_and_reenable() {
    let c = memory(1000);
    catalog(&c);
    let vault = KeyVault::for_test();
    let issue = || {
        let mut rules = rules(Some(2 * MINIMUM), "day");
        rules.scope = None;
        let (key, _) = keys::create_tx(&c, &vault, "b", rules, T).unwrap();
        audit(
            &c,
            "b",
            "share_daily_overflow",
            &key,
            json!({"subscriptionId":"sub"}),
            T,
        )
        .unwrap();
        key
    };
    let key = issue();
    assert!(overflow::require_personal(&c, &key).is_err());
    assert!(keys::rotate_tx(&c, &vault, "b", &key, T).is_err());
    let start = || {
        start_as(&c, &key, &terms(&c), &[offer("p", "s")], T)
            .unwrap()
            .order
    };
    let first = start();
    let second = start();
    keys::revoke_tx(&c, "b", &key, T).unwrap();
    let new_key = issue();
    let admit = |ts| {
        keys::admit_tx(
            &c,
            "b",
            &new_key,
            &keys::usable_tx(&c, &new_key, ts)?,
            MINIMUM,
            ts,
            None,
        )
    };
    assert_eq!(refusal(admit(T)), keys::BUSY);
    for id in [&first, &second, &first] {
        atomic(&c, |c| settle_tx(c, id, complete(50_000), T + 1)).unwrap();
    }
    assert_eq!(billed(&c, &first).1 + billed(&c, &second).1, 2 * MINIMUM);
    assert_eq!(
        keys::spent_tx(&c, &new_key, T / 86_400_000).unwrap(),
        2 * MINIMUM
    );
    assert_eq!(refusal(admit(T + 2)), "token_market_key_limit");
    assert_eq!(
        keys::rows(&c, "b", T + 2, &Default::default()).unwrap()[0]["subscriptionId"],
        "sub"
    );
    admit((T / 86_400_000 + 1) * 86_400_000).unwrap();
}

#[test]
fn a_key_spends_only_its_limit_and_only_on_its_models() {
    let c = memory(1000);
    catalog(&c);
    let t = terms(&c);
    let (id, _) = keys::create_tx(
        &c,
        &KeyVault::for_test(),
        "b",
        rules(Some(2 * MINIMUM), "day"),
        T,
    )
    .unwrap();
    let sold = |model: &str| supply::Product {
        model: model.into(),
        ..supply::products(&c).unwrap().remove(0)
    };
    let admit = |model: &str, now| {
        let rules = keys::usable_tx(&c, &id, now)?;
        keys::product(&rules, sold(model))?;
        keys::admit_tx(&c, "b", &id, &rules, MINIMUM, now, None)
    };
    assert_eq!(
        refusal(admit("gpt-other", T)),
        "token_market_model_not_allowed"
    );
    admit(MODEL, T).unwrap();

    // Running requests count before their price is known.
    let a = start_as(&c, &id, &t, &[offer("p", "s")], T).unwrap();
    admit(MODEL, T).unwrap();
    let b = start_as(&c, &id, &t, &[offer("p", "s")], T).unwrap();
    assert_eq!(refusal(admit(MODEL, T)), keys::BUSY);
    for order in [&a.order, &b.order] {
        atomic(&c, |c| settle_tx(c, order, complete(50_000), T + 1)).unwrap();
    }
    let paid = billed(&c, &a.order).1;
    // A request that started is charged in full, past the limit if needed.
    assert!(paid > MINIMUM && billed(&c, &b.order).1 == paid);
    assert_eq!(refusal(admit(MODEL, T + 2)), "token_market_key_limit");
    let row = |now| {
        keys::rows(&c, "b", now, &Default::default())
            .unwrap()
            .remove(0)
    };
    assert_eq!(row(T + 2)["state"], "exhausted");
    assert_eq!(row(T + 2)["spentUnits"], (2 * paid).to_string());
    assert_eq!(row(T + 2)["label"], "CI");

    // Another key of the same buyer is unaffected, and so is the next day.
    let (other, _) =
        keys::create_tx(&c, &KeyVault::for_test(), "b", rules(None, "total"), T).unwrap();
    keys::admit_tx(&c, "b", &other, &rules(None, "total"), MINIMUM, T + 2, None).unwrap();
    admit(MODEL, T + 86_400_000).unwrap();

    // A refund gives the limit back.
    atomic(&c, |c| {
        payout_tx(c, &a.order, "owner", "refunded", "test", T + 3)?;
        payout_tx(c, &b.order, "owner", "refunded", "test", T + 3)
    })
    .unwrap();
    admit(MODEL, T + 4).unwrap();
    let drift: i64 = c
        .query_row(
            "SELECT count(*) FROM (SELECT * FROM token_market_daily EXCEPT SELECT * FROM token_market_daily_rebuilt)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(drift, 0);
}

#[test]
fn limit_periods_follow_utc_days_and_months() {
    let c = memory(1000);
    catalog(&c);
    let t = terms(&c);
    // T is 2027-01-15, so the month started 14 days earlier.
    let day = 86_400_000;
    for (period, later, fits) in [
        ("day", day, true),
        ("month", day, false),
        ("month", 17 * day, true),
        ("total", 400 * day, false),
    ] {
        let (id, _) = keys::create_tx(
            &c,
            &KeyVault::for_test(),
            "b",
            rules(Some(MINIMUM), period),
            T,
        )
        .unwrap();
        let a = start_as(&c, &id, &t, &[offer("p", "s")], T).unwrap();
        atomic(&c, |c| settle_tx(c, &a.order, complete(50_000), T + 1)).unwrap();
        let rules = keys::usable_tx(&c, &id, T).unwrap();
        let next = keys::admit_tx(&c, "b", &id, &rules, MINIMUM, T + later, None);
        assert_eq!(next.is_ok(), fits, "{period} after {later}");
    }
}

#[test]
fn key_list_reports_the_current_billing_window_even_for_new_keys() {
    let c = memory(1000);
    catalog(&c);
    let vault = KeyVault::for_test();
    let utc = |date: &str| {
        DateTime::parse_from_rfc3339(&format!("{date}T00:00:00Z"))
            .unwrap()
            .timestamp_millis()
    };
    let day = 86_400_000;
    let dec = utc("2027-12-01");
    let jan = utc("2028-01-01");
    let feb = utc("2028-02-01");
    let mar = utc("2028-03-01");
    let noon = jan - day / 2;
    for period in ["day", "month", "total"] {
        keys::create_tx(&c, &vault, "b", rules(Some(MINIMUM), period), noon).unwrap();
    }
    for (at, today, month, next_month) in [
        (noon, jan - day, dec, jan),
        (jan, jan, jan, feb),
        (mar - day, mar - day, feb, mar),
    ] {
        let rows = keys::rows(&c, "b", at, &Default::default()).unwrap();
        assert_eq!(rows.len(), 3);
        for row in rows {
            let expected = match row["limitPeriod"].as_str().unwrap() {
                "day" => json!([today, today + day]),
                "month" => json!([month, next_month]),
                "total" => json!([null, null]),
                _ => unreachable!(),
            };
            assert_eq!(json!([row["periodStartMs"], row["resetsMs"]]), expected);
        }
    }
}

#[test]
fn keys_of_one_buyer_cannot_touch_each_others_orders() {
    let c = memory(1000);
    let t = terms(&c);
    catalog(&c);
    let (k1, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", rules(None, "total"), T).unwrap();
    let (k2, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", rules(None, "total"), T).unwrap();
    let large = start_as(&c, &k1, &t, &[offer("p", "s")], T).unwrap();
    atomic(&c, |c| settle_tx(c, &large.order, complete(50_000), T + 1)).unwrap();
    let small = start_as(&c, &k2, &t, &[offer("p", "s")], T + 2).unwrap();
    evidence::create(&c, &small.order).unwrap();
    assert!(cancel_tx(&c, "b", Some(&k1), &small.order, T + 3).is_err());
    assert!(cancel_tx(&c, "b", Some(&k2), &small.order, T + 3).unwrap());
    assert!(billed(&c, &small.order).1 < billed(&c, &large.order).1);
}

#[test]
fn editing_pausing_and_replacing_a_key() {
    let c = memory(1000);
    catalog(&c);
    let (id, first) =
        keys::create_tx(&c, &KeyVault::for_test(), "b", rules(None, "month"), T).unwrap();
    let edit = |limit, paused, revision| keys::Edit {
        rules: rules(limit, "month"),
        paused,
        revision,
    };
    let state = |now| keys::rows(&c, "b", now, &Default::default()).unwrap()[0]["state"].clone();
    keys::update_tx(&c, "b", &id, edit(None, true, 1), T).unwrap();
    assert_eq!(state(T), "paused");
    assert_eq!(
        refusal(keys::usable_tx(&c, &id, T).map(|_| ())),
        "token_market_key_paused"
    );
    // A stale form, another buyer and invalid values change nothing.
    assert!(keys::update_tx(&c, "b", &id, edit(None, false, 1), T).is_err());
    assert!(keys::update_tx(&c, "s", &id, edit(None, false, 2), T).is_err());
    assert!(keys::update_tx(&c, "b", &id, edit(Some(1), false, 2), T).is_err());
    let mut unknown = edit(None, false, 2);
    unknown.rules.scope = serde_json::from_value(json!({"codex_oauth":["gpt-other"]})).unwrap();
    assert!(keys::update_tx(&c, "b", &id, unknown, T).is_err());
    let mut dated = edit(None, false, 2);
    dated.rules.expires_ms = Some(T + 10);
    keys::update_tx(&c, "b", &id, dated, T).unwrap();
    keys::usable_tx(&c, &id, T).unwrap();
    assert_eq!(state(T + 10), "expired");

    // A password change stops the key until its secret is replaced.
    c.execute(
        "UPDATE users SET auth_version=auth_version+1 WHERE id='b'",
        [],
    )
    .unwrap();
    assert_eq!(state(T), "invalid");
    let second = keys::rotate_tx(&c, &KeyVault::for_test(), "b", &id, T).unwrap();
    assert_eq!(state(T), "active");
    let stored: String = c
        .query_row(
            "SELECT key_hash FROM token_market_keys WHERE id=?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(first != second && stored == hash(&second));
    assert!(keys::rotate_tx(&c, &KeyVault::for_test(), "s", &id, T).is_err());
}

#[test]
fn only_the_owner_can_reveal_the_current_key_and_audits_stay_redacted() {
    let c = memory(1000);
    catalog(&c);
    let vault = KeyVault::for_test();
    let (id, first) = keys::create_tx(&c, &vault, "b", rules(None, "month"), T).unwrap();
    let get = |user| vault.reveal_tx(&c, user, &id, T);
    assert!(matches!(get("s"), Err(AppError::NotFound(_))));
    assert!(get("b").unwrap().unwrap().as_str() == first);
    assert!(
        !encode(&keys::rows(&c, "b", T, &Default::default()).unwrap())
            .unwrap()
            .contains("tm_live_")
    );
    let encrypted: String = c
        .query_row(
            "SELECT ciphertext FROM token_market_key_secrets WHERE key_id=?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!encrypted.contains(&first));
    c.execute(
        "UPDATE users SET auth_version=auth_version+1 WHERE id='b'",
        [],
    )
    .unwrap();
    assert!(get("b").is_err());
    let rotated = keys::rotate_tx(&c, &vault, "b", &id, T + 1).unwrap();
    assert!(rotated != first && get("b").unwrap().unwrap().as_str() == rotated);
    assert!(vault.save(&c, "b", &id, &first).is_err());
    let leaked: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM token_market_audit WHERE details_json LIKE '%tm_live_%')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!leaked);
    c.execute(
        "UPDATE token_market_key_secrets SET ciphertext=?2 WHERE key_id=?1",
        params![id, encrypted],
    )
    .unwrap();
    assert!(get("b").is_err());
    c.execute(
        "UPDATE token_market_keys SET revoked_ms=?2 WHERE id=?1",
        params![id, T + 2],
    )
    .unwrap();
    assert!(get("b").is_err());
    assert!(vault.save(&c, "b", &id, &rotated).is_err());
    assert!(
        !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM token_market_key_secrets)",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
}

#[test]
fn a_scoped_key_waits_for_its_own_supplier_without_holding_funds() {
    let c = memory(500);
    catalog(&c);
    c.execute(
        "UPDATE token_market_products SET sources_json=json_set(sources_json,'$.codex',50000)",
        [],
    )
    .unwrap();
    let (key, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", rules(None, "day"), T).unwrap();
    let selected = || {
        let p = supply::products(&c)
            .unwrap()
            .remove(0)
            .variant(Api::Responses)
            .unwrap();
        keys::product(&keys::usable_tx(&c, &key, T).unwrap(), p).unwrap()
    };
    let mut other = offer("other", "private");
    other.binding.provider_type = "codex".into();
    let allowed = offer("own", "a");
    let before = wallet::wallet_snapshot_tx(&c, "b").unwrap().available_units;
    let t = terms(&c);
    let admit = |offers: &[Offer]| {
        let p = selected();
        let offers = offers
            .iter()
            .filter(|o| p.sources.contains_key(o.binding.supplier()))
            .cloned()
            .collect::<Vec<_>>();
        start_as(&c, &key, &t, &offers, T)
    };
    let err = admit(std::slice::from_ref(&other)).unwrap_err();
    assert_eq!(
        inference::refusal_reason(&err),
        "model_temporarily_unavailable"
    );
    let mut busy = allowed.clone();
    busy.router_active = busy.share_limit;
    assert_eq!(
        inference::refusal_reason(&admit(&[busy, other.clone()]).unwrap_err()),
        "market_busy"
    );
    let available =
        scheduler::available_suppliers(&c, std::slice::from_ref(&other), MODEL, "b", false, T)
            .unwrap();
    let AppError::Coded { details, .. } = err else {
        unreachable!()
    };
    let err = supplier_scope_error(
        MODEL,
        details,
        &selected().sources.into_keys().collect::<Vec<_>>(),
        &available.into_iter().collect::<Vec<_>>(),
        Some("link"),
        true,
    );
    assert_eq!(
        inference::refusal_reason(&err),
        "token_market_supplier_scope"
    );
    assert_eq!(
        c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().available_units,
        before
    );
    assert_eq!(
        admit(&[allowed, other]).unwrap().offer.binding.supplier(),
        "codex_oauth"
    );
}

#[test]
fn supplier_scope_counts_full_but_not_resting_or_unreachable_pools() {
    let c = memory(500);
    let mut other = offer("other", "private");
    other.binding.provider_type = "codex".into();
    other.router_active = other.share_limit;
    let suppliers = || {
        scheduler::available_suppliers(&c, &[other.clone(), other.clone()], MODEL, "b", true, T)
            .unwrap()
    };
    assert!(load(&c, &other, MODEL, T).unwrap().busy);
    assert_eq!(suppliers(), ["codex".to_string()].into());
    c.execute(
        "INSERT INTO token_market_circuits(scope,until_ms,touched_ms) VALUES('account/other',?1,?2)",
        params![T + 1, T],
    ).unwrap();
    assert!(suppliers().is_empty());
    c.execute("UPDATE token_market_circuits SET until_ms=?1", params![T])
        .unwrap();
    assert_eq!(suppliers().len(), 1);
    c.execute(
        "INSERT INTO token_market_sessions(session_key,share_id,binding,expires_ms)
        VALUES('reach/b/used','codex','used',?1)",
        params![T + 1],
    )
    .unwrap();
    assert!(suppliers().is_empty());
}

#[test]
fn a_model_follows_its_supplier_unless_it_has_its_own_price() {
    let c = memory(100);
    c.execute_batch(
        "INSERT INTO token_market_suppliers VALUES('codex',300000);
         INSERT INTO token_market_products VALUES('a','a',1,'{\"codex\":null,\"codex_oauth\":50000}',1),
            ('b','b',1,'{\"codex_oauth\":null}',1),('c','c',1,'{\"unpriced\":null}',1)",
    )
    .unwrap();
    let all = supply::products(&c).unwrap();
    let price = |i: usize, id: &str| all[i].coefficient(id);
    assert_eq!(price(0, "codex"), Some(300_000));
    assert_eq!(price(0, "codex_oauth"), Some(50_000));
    assert_eq!(price(1, "codex_oauth"), Some(100_000));
    assert_eq!(price(1, "codex"), None);
    assert_eq!(price(2, "unpriced"), None);
    let split = all[0].by_supplier().collect::<Vec<_>>();
    assert_eq!(split.len(), 2);
    assert!(
        split
            .iter()
            .all(|(id, p)| p.sources.len() == 1 && p.coefficient(id) == all[0].coefficient(id))
    );
}

#[test]
fn the_cheapest_supplier_goes_first_and_the_serving_one_sets_the_price() {
    let c = memory(1000);
    let t = terms(&c);
    let mut cheap = offer("1", "a");
    let mut dear = offer("2", "b");
    dear.coefficient_ppm = 300_000;
    dear.binding.provider_type = "codex".into();
    // The dearer supplier would win on every other criterion.
    cheap.pool = "9".into();
    let offers = [dear.clone(), cheap.clone()];
    let row = |id: &str| -> (String, i64, i64) {
        c.query_row(
            "SELECT supplier,json_extract(terms_json,'$.coefficientPpm'),reserve_units FROM token_market_orders WHERE id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    };
    for i in 0..3 {
        let a = start(&c, &t, &offers, T + i).unwrap();
        assert_eq!(a.offer.pool, "9");
        assert_eq!(row(&a.order).0, "codex_oauth");
        atomic(&c, |c| settle_tx(c, &a.order, complete(5000), T + i)).unwrap();
        assert_eq!(billed(&c, &a.order).1, 172_800);
    }
    let a = start(&c, &t, &offers, T + 10).unwrap();
    let before = row(&a.order);
    atomic(&c, |c| {
        finish_tx(c, &a.id, Effect::Neutral, "capacity", Some(429), 0, T + 11)
    })
    .unwrap();
    let b = atomic(&c, |c| {
        allocate_tx(c, &a.order, &offers, None, T + 11, &any)
    })
    .unwrap();
    assert_eq!(b.offer.pool, "2");
    let after = row(&a.order);
    assert_eq!((after.0.as_str(), after.1), ("codex", 300_000));
    assert!(after.2 >= before.2);
    // The tariff may move only with the supplier. Commission and model stay frozen.
    for change in [
        "terms_json=json_set(terms_json,'$.coefficientPpm',1)",
        "supplier='x',terms_json=json_set(terms_json,'$.commissionBps',1)",
        "model='other'",
    ] {
        let sql = format!("UPDATE token_market_orders SET {change} WHERE id=?1");
        assert!(c.execute(&sql, params![a.order]).is_err(), "{change}");
    }
    c.execute(
        "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
        params![b.id, T + 11],
    )
    .unwrap();
    atomic(&c, |c| settle_tx(c, &a.order, complete(5000), T + 12)).unwrap();
    assert_eq!(billed(&c, &a.order).1, 3 * 172_800);
    assert!(verified_tx(&c, &a.order).unwrap());
    assert!(
        c.execute(
            "UPDATE token_market_orders SET supplier='x' WHERE id=?1",
            params![a.order]
        )
        .is_err()
    );
}

#[test]
fn a_key_buys_only_from_its_suppliers() {
    let c = memory(1000);
    catalog(&c);
    c.execute_batch(
        "INSERT INTO token_market_suppliers VALUES('codex',300000);
         UPDATE token_market_products SET sources_json='{\"codex\":null,\"codex_oauth\":null}';
         INSERT INTO token_market_products VALUES('later','later',1,'{\"codex\":null}',1)",
    )
    .unwrap();
    let make = |scope: Value| {
        let mut r = rules(None, "month");
        r.scope = serde_json::from_value(scope).unwrap();
        keys::create_tx(&c, &KeyVault::for_test(), "b", r, T)
            .map(|(id, _)| keys::usable_tx(&c, &id, T).unwrap())
    };
    let all = supply::products(&c).unwrap();
    // Every (model, supplier) the key reaches, with the price it starts at.
    let reach = |rules: &keys::Rules| {
        all.iter()
            .filter_map(|p| keys::product(rules, p.clone()).ok())
            .map(|p| {
                let ids = p.sources.keys().cloned().collect::<Vec<_>>().join("+");
                (p.model == MODEL, ids)
            })
            .collect::<Vec<_>>()
    };
    let both = || "codex+codex_oauth".to_string();
    let one = || "codex".to_string();
    assert_eq!(
        reach(&make(Value::Null).unwrap()),
        [(true, both()), (false, one())]
    );
    // A whole supplier includes models it adds later.
    let rules = make(json!({"codex":null})).unwrap();
    assert_eq!(reach(&rules), [(true, one()), (false, one())]);
    let rules = make(json!({"codex":[MODEL]})).unwrap();
    assert_eq!(reach(&rules), [(true, one())]);
    assert_eq!(
        refusal(keys::product(&rules, all[1].clone()).map(|_| ())),
        "token_market_model_not_allowed"
    );
    let rules = make(json!({"codex":["later"],"codex_oauth":null})).unwrap();
    assert_eq!(
        reach(&rules),
        [(true, "codex_oauth".to_string()), (false, one())]
    );
    for bad in [
        json!({}),
        json!({"codex":[]}),
        json!({"nobody":null}),
        json!({"codex_oauth":["later"]}),
    ] {
        assert!(make(bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn actual_supplier_reservation_replaces_only_this_orders_hold() {
    let c = memory(1000);
    catalog(&c);
    let t = terms(&c);
    let cheap = offer("a", "a");
    let mut dear = offer("b", "b");
    dear.coefficient_ppm = 300_000;
    dear.binding.provider_type = "codex".into();
    let bounds = Bounds {
        input_estimate: 125_000,
        ..BOUNDS
    };
    assert_eq!(reserve(&t, &bounds).unwrap(), MINIMUM);
    let create = |limit| {
        let mut r = rules(Some(limit), "total");
        r.scope = None;
        keys::create_tx(&c, &KeyVault::for_test(), "b", r, T)
            .unwrap()
            .0
    };
    let start_with = |key: &str, offers: &[Offer]| {
        atomic(&c, |c| {
            let id = begin_tx(
                c,
                &Purchase {
                    api: Api::Responses,
                    buyer: "b",
                    key,
                    idem: &Uuid::new_v4().to_string(),
                    hash: "input",
                    model: MODEL,
                    terms: &t,
                    deadline: T + 60000,
                    bounds,
                },
                T,
            )?;
            allocate_tx(c, &id, offers, None, T, &any)
        })
    };
    // Even if the catalog advertised a cheap supply, it may be sold out.
    let low = create(MINIMUM);
    assert_eq!(
        refusal(start_with(&low, std::slice::from_ref(&dear)).map(drop)),
        "token_market_key_limit"
    );
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units, 0);

    let retry = |a: &Attempt| {
        atomic(&c, |c| {
            allocate_tx(c, &a.order, std::slice::from_ref(&dear), None, T + 2, &any)
        })
    };
    for (limit, expected) in [
        (MINIMUM, Some("token_market_key_limit")),
        (3 * MINIMUM, Some(keys::BUSY)),
        (4 * MINIMUM, None),
    ] {
        let key = create(limit);
        let a = start_with(&key, std::slice::from_ref(&cheap)).unwrap();
        let other =
            (limit > MINIMUM).then(|| start_with(&key, std::slice::from_ref(&cheap)).unwrap());
        atomic(&c, |c| {
            finish_tx(c, &a.id, Effect::Neutral, "capacity", Some(429), 0, T + 1)
        })
        .unwrap();
        let result = retry(&a);
        if let Some(code) = expected {
            assert_eq!(refusal(result.map(drop)), code);
        } else {
            assert_eq!(result.unwrap().offer.pool, "b");
        }
        let (held, attempts):(i64,i64)=c.query_row(
            "SELECT reserve_units,(SELECT count(*) FROM token_market_attempts WHERE order_id=?1) FROM token_market_orders WHERE id=?1",
            params![a.order],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(
            (held, attempts),
            if expected.is_some() {
                (MINIMUM, 1)
            } else {
                (3 * MINIMUM, 2)
            }
        );
        for order in std::iter::once(a).chain(other) {
            atomic(&c, |c| {
                settle_tx(c, &order.order, Outcome::Failed("capacity"), T + 3)
            })
            .unwrap();
            assert!(verified_tx(&c, &order.order).unwrap());
        }
    }
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units, 0);
    wallet::reconcile_wallet_tx(&c, "b").unwrap();
}

#[test]
fn a_local_rejection_only_pauses_the_relevant_resource() {
    for effect in [
        Effect::Grant,
        Effect::Share,
        Effect::Client,
        Effect::Binding,
        Effect::Busy,
    ] {
        let c = memory(500);
        let t = terms(&c);
        let first = offer("P", "a");
        let other = offer("P", "b");
        let sibling = offer("Q", "c");
        let a = start(&c, &t, std::slice::from_ref(&first), T).unwrap();
        atomic(&c, |c| {
            finish_tx(c, &a.id, effect, "capacity", Some(409), 0, T)?;
            settle_tx(c, &a.order, Outcome::Failed("capacity"), T)
        })
        .unwrap();
        assert!(load(&c, &first, MODEL, T).unwrap().until > T);
        assert_eq!(
            load(&c, &other, MODEL, T).unwrap().until > T,
            matches!(effect, Effect::Busy | Effect::Client)
        );
        assert_eq!(
            load(&c, &sibling, MODEL, T).unwrap().until > T,
            effect == Effect::Client
        );
        assert_eq!(
            load(&c, &first, "other", T).unwrap().until > T,
            effect != Effect::Binding
        );
        let mut changed = first.clone();
        changed.binding.grant_revision += 1;
        changed.binding.revision += 1;
        assert_eq!(
            load(&c, &changed, MODEL, T).unwrap().until > T,
            !matches!(effect, Effect::Binding | Effect::Grant)
        );
        assert_eq!(load(&c, &first, MODEL, T + 60001).unwrap().until, 0);
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM token_market_circuits WHERE failures>0",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
}

#[test]
fn capacity_samples_expire_and_pressure_only_breaks_price_ties() {
    let c = memory(500);
    let t = terms(&c);
    let mut one = offer("a", "a");
    one.share_limit = 4;
    let two = offer("b", "b");
    observe(&c, &one, 7, 8, T).unwrap();
    let load_a = load(&c, &one, MODEL, T).unwrap();
    assert!(load_a.pressure && !load_a.busy);
    assert_eq!(load_a.capacity, Some(8));
    assert!(!load(&c, &one, MODEL, T + 3001).unwrap().pressure);
    assert_eq!(load(&c, &one, MODEL, T + 60001).unwrap().capacity, Some(4));
    let a = start(&c, &t, &[one.clone(), two.clone()], T).unwrap();
    assert_eq!(a.offer.pool, "b");
    one.coefficient_ppm = 50_000;
    assert_eq!(
        start(&c, &t, &[one.clone(), two], T).unwrap().offer.pool,
        "a"
    );
    one.router_active = 4;
    assert!(load(&c, &one, MODEL, T).unwrap().busy);
    let solo = offer("single", "only");
    observe(&c, &solo, 0, 1, T).unwrap();
    assert!(!load(&c, &solo, MODEL, T).unwrap().pressure);
    observe(&c, &solo, 1, 1, T + 1).unwrap();
    assert!(load(&c, &solo, MODEL, T + 1).unwrap().pressure);
}

#[test]
fn cross_model_occupancy_protects_the_last_slot() {
    let c = memory(500);
    let t = terms(&c);
    let mut one = offer("a", "a");
    let mut two = offer("b", "b");
    one.share_limit = 8;
    two.share_limit = 8;
    for _ in 0..7 {
        let a = start(&c, &t, std::slice::from_ref(&one), T).unwrap();
        c.execute(
            "UPDATE token_market_attempts SET model='other' WHERE id=?1",
            params![a.id],
        )
        .unwrap();
    }
    start(&c, &t, std::slice::from_ref(&two), T).unwrap();
    let a = start(&c, &t, &[one, two], T).unwrap();
    assert_eq!(a.offer.pool, "b");
    let summary = control::scheduling_summary(&c, T).unwrap();
    assert_eq!(summary["different"], 1);
    assert_eq!(summary["attempts"], 9);
}

fn pending(c: &Connection, t: &pricing::Terms, now: i64) -> Result<String> {
    pending_for(c, t, now, "b", MODEL)
}

fn pending_for(
    c: &Connection,
    t: &pricing::Terms,
    now: i64,
    buyer: &str,
    model: &str,
) -> Result<String> {
    begin_tx(
        c,
        &Purchase {
            api: Api::Responses,
            buyer,
            key: "web",
            idem: &Uuid::new_v4().to_string(),
            hash: "hash",
            model,
            terms: t,
            deadline: now + 600000,
            bounds: BOUNDS,
        },
        now,
    )
}

pub(super) fn queue_admit(
    c: &Connection,
    model: &str,
    offers: &[Offer],
    at: i64,
) -> Result<Attempt> {
    let t = terms(c);
    atomic(c, |c| {
        let order = pending_for(c, &t, at, "b", model)?;
        let a = select_tx(
            c,
            &order,
            offers,
            None,
            at,
            Options {
                may_wait: true,
                ..Default::default()
            },
            &any,
        )?;
        c.execute(
            "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
            params![a.id, at],
        )?;
        evidence::create(c, &order)?;
        Ok(a)
    })
}

pub(super) fn recovery_order(c: &Connection, model: &str) -> Attempt {
    let offers = [offer("p", "s")];
    let ts = now() - 60_000;
    let a = queue_admit(c, model, &offers, ts).unwrap();
    assert!(!a.recovering);
    finish_tx(c, &a.id, Effect::Model, "model_capacity", Some(503), 0, ts).unwrap();
    settle_tx(c, &a.order, Outcome::Failed("model_capacity"), ts).unwrap();
    let a = queue_admit(c, model, &offers, ts + 60_000).unwrap();
    assert!(a.recovering);
    a
}

#[tokio::test(start_paused = true)]
async fn first_verification_keeps_one_order_and_wakes_waiters_when_it_finishes() {
    use futures_util::FutureExt;
    let c = memory(500);
    let model = "first-verification-queue";
    let mut offers = [offer("p", "s")];
    offers[0].unconfirmed = true;
    let admit = || queue_admit(&c, model, &offers, T);
    let a = admit().unwrap();
    assert!(!a.recovering);
    let error = admit().unwrap_err();
    assert_eq!(inference::refusal_reason(&error), "market_busy");
    let AppError::Coded { details, .. } = error else {
        panic!()
    };
    assert_eq!(details, json!({"reason":"busy","retryAfterSeconds":5}));
    let stop = Default::default();
    let mut ticket = queue::QUEUE.join(&stop, "b", model, 100_000).unwrap();
    ticket.limit_wait();
    tokio::time::advance(std::time::Duration::from_secs(20)).await;
    assert!(!ticket.wait().await);
    drop(ticket);
    let disconnected = queue::QUEUE.join(&stop, "b", model, 100_000).unwrap();
    assert_eq!(disconnected.wait().now_or_never(), None);
    drop(disconnected);
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units,
        MINIMUM
    );
    assert_eq!(
        c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(load(&c, &offers[0], model, T).unwrap().total, 1);
    release_tx(&c, &a.id, T + 1, "completed", Some("verifying"), Some(200)).unwrap();
    assert_eq!(
        inference::refusal_reason(&admit().unwrap_err()),
        "market_busy"
    );
    let ticket = queue::QUEUE.join(&stop, "b", model, 100_000).unwrap();
    assert_eq!(ticket.wait().now_or_never(), None);
    atomic(&c, |c| {
        finish_tx(c, &a.id, Effect::Success, "completed", Some(200), 0, T + 2)
    })
    .unwrap();
    assert_eq!(ticket.wait().now_or_never(), Some(true));
    admit().unwrap();
}

#[test]
fn an_older_success_keeps_the_rate_limit_a_newer_probe_met() {
    let c = memory(500);
    let model = "limited-probe";
    let first = recovery_order(&c, model);
    let ts = now();
    assert!(yield_probe(&c, &first).unwrap());
    assert!(!yield_probe(&c, &first).unwrap());
    let next = queue_admit(&c, model, std::slice::from_ref(&first.offer), ts).unwrap();
    let until = ts + 300_000;
    for (id, effect, why, http, hint) in [
        (&next.id, Effect::Throttled, "model_throttled", 429, until),
        (&first.id, Effect::Success, "completed", 200, 0),
    ] {
        finish_tx(&c, id, effect, why, Some(http), hint, ts + 1).unwrap();
        let load = load(&c, &first.offer, model, ts + 2).unwrap();
        assert_eq!(
            (load.until, load.reason.as_deref()),
            (until, Some("model_throttled"))
        );
    }
    let third = queue_admit(&c, model, std::slice::from_ref(&first.offer), until).unwrap();
    assert!(!third.recovering, "the success still cleared the failures");
}

#[test]
fn an_answer_waiting_for_its_receipt_already_separates_two_failures() {
    let c = memory(500);
    wallet::credit_verified_topup_tx(&c, "b2", "topup2", 500, "proof2", &time(T).unwrap()).unwrap();
    let t = terms(&c);
    let ready = offer("p", "s");
    let only = std::slice::from_ref(&ready);
    for receipt_first in [true, false] {
        let model = if receipt_first { "receipt" } else { "again" };
        let begin = |buyer, at| {
            atomic(&c, |c| {
                let id = pending_for(c, &t, at, buyer, model)?;
                let a = allocate_tx(c, &id, only, None, at, &any)?;
                c.execute(
                    "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
                    params![a.id, at],
                )?;
                Ok(a)
            })
            .unwrap()
        };
        let fail = |buyer, at| {
            let a = begin(buyer, at);
            finish_tx(&c, &a.id, Effect::Model, "upstream_error", Some(500), 0, at).unwrap();
            settle_tx(&c, &a.order, Outcome::Failed("upstream_error"), at).unwrap();
            load(&c, &ready, model, at).unwrap().until
        };
        let answer = |buyer, at| {
            let a = begin(buyer, at);
            yield_probe(&c, &a).unwrap();
            release_tx(&c, &a.id, at, "completed", Some("verifying"), Some(200)).unwrap();
            a
        };
        assert_eq!(fail("b2", T), 0);
        answer("b", T + 1);
        assert_eq!(fail("b2", T + 2), 0, "not two in a row");
        assert_eq!(fail("b2", T + 3), T + 60_003);
        let at = T + 60_003;
        let a = answer("b", at);
        assert_eq!(fail("b", at + 1), 0, "it had recovered");
        if !receipt_first {
            assert_eq!(fail("b2", at + 2), at + 60_002, "a new first rest");
            continue;
        }
        finish_tx(
            &c,
            &a.id,
            Effect::Success,
            "completed",
            Some(200),
            0,
            at + 2,
        )
        .unwrap();
        settle_tx(&c, &a.order, complete(10), at + 2).unwrap();
        assert_eq!(fail("b2", at + 3), 0);
        assert_eq!(fail("b", at + 4), at + 60_004);
    }
}

#[test]
fn recovery_queues_only_without_a_ready_alternative() {
    let c = memory(500);
    let model = "recovery-queue";
    let first = offer("p", "s");
    let mut other = offer("q", "t");
    other.coefficient_ppm *= 2;
    let only = std::slice::from_ref(&first);
    let a = queue_admit(&c, model, only, T).unwrap();
    finish_tx(&c, &a.id, Effect::Model, "model_capacity", Some(503), 0, T).unwrap();
    let cooling = queue_admit(&c, model, only, T + 1).unwrap_err();
    assert_eq!(
        inference::refusal_reason(&cooling),
        "model_temporarily_unavailable"
    );
    queue_admit(&c, model, only, T + 60_000).unwrap();
    assert_eq!(
        load(&c, &first, model, T + 60_000)
            .unwrap()
            .reason
            .as_deref(),
        Some("probing")
    );
    let busy = queue_admit(&c, model, only, T + 60_000).unwrap_err();
    assert_eq!(inference::refusal_reason(&busy), "market_busy");
    assert_eq!(
        queue_admit(&c, model, &[first, other], T + 60_000)
            .unwrap()
            .offer
            .pool,
        "q"
    );
}

#[tokio::test(start_paused = true)]
async fn a_busy_admission_holds_nothing_and_delivery_releases_capacity_once() {
    use futures_util::FutureExt;
    use tokio::time::{Duration, Instant};

    let c = memory(500);
    let t = terms(&c);
    let mut o = offer("pool", "a");
    o.concurrency = 1;
    // Isolate the process-wide release signal from other fixtures.
    let model = "queue-test";
    let admit = |key: &str, waited_ms| {
        atomic(&c, |c| {
            let ts = T + waited_ms;
            let order = begin_tx(
                c,
                &Purchase {
                    api: Api::Responses,
                    buyer: "b",
                    key: "web",
                    idem: key,
                    hash: "hash",
                    model,
                    terms: &t,
                    deadline: T + 60_000,
                    bounds: BOUNDS,
                },
                ts,
            )?;
            select_tx(
                c,
                &order,
                std::slice::from_ref(&o),
                None,
                ts,
                Options {
                    may_wait: waited_ms == 0,
                    waited_ms,
                    ..Default::default()
                },
                &any,
            )
        })
    };
    let first = admit("first", 0).unwrap();
    let err = admit("next", 0).unwrap_err();
    assert_eq!(inference::refusal_reason(&err), "market_busy");
    let stop = Default::default();
    let ticket = queue::QUEUE.join(&stop, "b", model, 60_000).unwrap();
    let last = queue::QUEUE.join(&stop, "c", model, 60_000).unwrap();
    let start = Instant::now();
    assert_eq!(ticket.wait().now_or_never(), None);
    tokio::time::advance(Duration::from_millis(750)).await;
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units,
        MINIMUM
    );
    assert_eq!(
        c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    atomic(&c, |c| {
        release_tx(
            c,
            &first.id,
            T + 750,
            "completed",
            Some("verifying"),
            Some(200),
        )
    })
    .unwrap();
    assert_eq!(ticket.wait().now_or_never(), Some(true));
    let next = admit("next", start.elapsed().as_millis() as i64).unwrap();
    drop(ticket);
    finish_tx(
        &c,
        &first.id,
        Effect::Success,
        "completed",
        Some(200),
        0,
        T + 800,
    )
    .unwrap();
    assert_eq!(last.wait().now_or_never(), None);
    let wait: i64 = c
        .query_row(
            "SELECT decision_json->>'waitedMs' FROM token_market_attempts WHERE id=?1",
            params![next.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(wait, 750);
}

#[test]
fn only_an_eligible_busy_offer_can_queue() {
    let c = memory(500);
    catalog(&c);
    let t = terms(&c);
    let mut r = rules(None, "total");
    r.scope = None;
    r.max_coefficient_ppm = Some(Some(100_000));
    let (key, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", r, T).unwrap();
    let reject = |offers: &[Offer]| {
        inference::refusal_reason(&start_as(&c, &key, &t, offers, T).unwrap_err())
    };
    let mut o = offer("p", "s");
    o.binding.provider_type = "codex".into();
    assert_eq!(reject(&[]), "model_temporarily_unavailable");
    o.coefficient_ppm = 200_000;
    assert_eq!(reject(std::slice::from_ref(&o)), "token_market_price_limit");
    let mut expensive = offer("premium", "premium");
    expensive.coefficient_ppm = 300_000;
    o.router_active = o.share_limit;
    assert_ne!(reject(std::slice::from_ref(&o)), "market_busy");
    o.coefficient_ppm = 100_000;
    rest(&c, &o.pool, T + 5000);
    assert_eq!(
        reject(std::slice::from_ref(&o)),
        "model_temporarily_unavailable"
    );
    assert_eq!(
        reject(&[o.clone(), expensive.clone()]),
        "model_temporarily_unavailable"
    );
    rest(&c, &o.pool, 0);
    assert_eq!(reject(&[o.clone(), expensive]), "market_busy");
    assert_eq!(reject(std::slice::from_ref(&o)), "market_busy");
    start(&c, &t, &[offer("p", "s")], T).unwrap();
    o.unconfirmed = true;
    assert_eq!(reject(&[o]), "market_busy");
}

#[test]
fn refusal_totals_include_busy_and_sellers_count_each_listed_model_once_per_utc_day() {
    let c = memory(500);
    let midnight = T / 86_400_000 * 86_400_000;
    for (model, reason, ts) in [
        ("a", "market_busy", midnight - 1),
        ("a", "market_busy", midnight),
        ("a", "market_busy", midnight),
        ("b", "market_busy", midnight),
        ("c", "market_busy", midnight),
        ("a", "model_temporarily_unavailable", midnight),
        ("a", "token_market_price_limit", midnight),
    ] {
        inference::count_refusal(&c, model, reason, ts).unwrap();
    }
    let stats = control::scheduling_summary(&c, midnight).unwrap();
    assert_eq!(stats["unavailable"], 6);
    assert_eq!(stats["busy"], 5);
    assert_eq!(stats["capacityRefusals"], 0);
    assert_eq!(stats["capped"], 1);
    let rows = [
        json!({"shareId":"one","model":"a","matched":true,"api":"chat"}),
        json!({"shareId":"one","model":"a","matched":true,"api":"responses"}),
        json!({"shareId":"one","model":"b","matched":true}),
        json!({"shareId":"one","model":"c","matched":false}),
        json!({"shareId":"two","model":"a","matched":true}),
    ];
    let busy = control::busy_today(&c, &rows, midnight).unwrap();
    assert_eq!(busy["one"], 3);
    assert_eq!(busy["two"], 2);
}

#[test]
fn a_wait_rolls_back_the_hold_and_a_requote_ranks_by_the_frozen_rate() {
    let c = memory(500);
    let t = terms(&c);
    let mut one = offer("a", "a");
    let mut two = offer("b", "b");
    two.binding.provider_type = "codex".into();
    two.coefficient_ppm = 300_000;
    one.router_active = one.share_limit;
    let e = atomic(&c, |c| {
        let id = pending(c, &t, T)?;
        select_tx(
            c,
            &id,
            &[one.clone(), two.clone()],
            None,
            T,
            Options {
                may_wait: true,
                ..Default::default()
            },
            &any,
        )
    })
    .unwrap_err();
    assert_eq!(e.code(), Some(WAIT));
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units, 0);
    let count = c
        .query_row("SELECT count(*) FROM token_market_orders", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap();
    assert_eq!(count, 0);
    one.router_active = 0;
    let a = start(&c, &t, &[one], T).unwrap();
    let mut next = offer("c", "c");
    next.coefficient_ppm = 400_000;
    let b = atomic(&c, |c| {
        finish_tx(c, &a.id, Effect::Share, "share_busy", Some(409), 0, T)?;
        allocate_tx(c, &a.order, &[two, next], None, T + 1, &any)
    })
    .unwrap();
    assert_eq!(b.offer.pool, "c");
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units,
        MINIMUM
    );
    let rate:i64=c.query_row("SELECT json_extract(decision_json,'$.coefficientPpm') FROM token_market_attempts WHERE id=?1",params![b.id],|r|r.get(0)).unwrap();
    assert_eq!(rate, 100_000);
}

#[test]
fn ceiling_applies_before_admission_and_cannot_be_relaxed_by_a_retry() {
    let c = memory(500);
    catalog(&c);
    let t = terms(&c);
    let mut r = rules(None, "total");
    r.scope = None;
    r.max_coefficient_ppm = Some(Some(100_000));
    let (key, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", r, T).unwrap();
    assert_eq!(
        keys::rows(&c, "b", T, &Default::default()).unwrap()[0]["maxCoefficientPpm"],
        100_000
    );
    let mut high = offer("b", "b");
    high.coefficient_ppm = 300_000;
    high.binding.provider_type = "codex".into();
    let err = start_as(&c, &key, &t, std::slice::from_ref(&high), T).unwrap_err();
    assert_eq!(err.code(), Some("token_market_price_limit"));
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units, 0);
    let a = start_as(&c, &key, &t, &[offer("a", "a")], T).unwrap();
    c.execute(
        "UPDATE token_market_keys SET max_coefficient_ppm=NULL WHERE id=?1",
        params![key],
    )
    .unwrap();
    finish_tx(&c, &a.id, Effect::Share, "share_busy", Some(409), 0, T).unwrap();
    let err = atomic(&c, |c| allocate_tx(c, &a.order, &[high], None, T + 1, &any)).unwrap_err();
    assert_eq!(err.code(), Some("token_market_price_limit"));
    c.execute(
        "UPDATE token_market_keys SET max_coefficient_ppm=50000 WHERE id=?1",
        params![key],
    )
    .unwrap();
    let err = atomic(&c, |c| {
        allocate_tx(c, &a.order, &[offer("c", "c")], None, T + 2, &any)
    })
    .unwrap_err();
    assert_eq!(err.code(), Some("token_market_price_limit"));
    atomic(&c, |c| {
        settle_tx(c, &a.order, Outcome::Failed("capacity"), T + 3)
    })
    .unwrap();
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units, 0);
}

#[test]
fn declined_and_late_attempts_cannot_claim_a_delivered_session() {
    let c = memory(500);
    let t = terms(&c);
    let dispatch = |pool: &str, turns: &[i64]| {
        let input: Vec<_> = turns.iter().map(|n| hash(n.to_string())).collect();
        atomic(&c, |c| {
            let order = pending(c, &t, T)?;
            allocate_tx(
                c,
                &order,
                &[offer(pool, pool)],
                Some(Session {
                    key: "chat",
                    input: &input,
                    home: "chat",
                }),
                T,
                &any,
            )
        })
        .unwrap()
    };
    let delivered = |a: &Attempt, ts| {
        atomic(&c, |c| {
            c.execute(
                "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
                params![a.id, T],
            )?;
            finish_tx(c, &a.id, Effect::Success, "completed", Some(200), 0, ts)?;
            settle_tx(c, &a.order, complete(100), ts)?;
            confirm_session_tx(c, a, ts)
        })
        .unwrap();
    };
    let first = dispatch("a", &[1]);
    delivered(&first, T);
    let rejected = dispatch("b", &[1, 2]);
    finish_tx(
        &c,
        &rejected.id,
        Effect::Neutral,
        "binding_changed",
        None,
        0,
        T,
    )
    .unwrap();
    confirm_session_tx(&c, &rejected, T).unwrap();
    let later = dispatch("a", &[1, 2, 3]);
    assert_eq!(later.foreign_items, 1);
    let last = dispatch("c", &[1, 2, 3]);
    delivered(&last, T + 1);
    delivered(&later, T + 2);
    let target: String = c
        .query_row(
            "SELECT share_id FROM token_market_sessions WHERE session_key='chat'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(target, "c");
    // Both branches share a prefix and differ in their account. Preserve
    // affinity, but do not assume the next ciphertext belongs to either.
    assert_eq!(dispatch("c", &[1, 2, 3, 4]).foreign_items, 4);
    assert_eq!(dispatch("c", &[5, 2, 3, 4]).foreign_items, 4);
}

#[test]
fn an_older_editor_cannot_accidentally_clear_a_key_price_cap() {
    let c = memory(500);
    catalog(&c);
    let mut r = rules(None, "total");
    r.max_coefficient_ppm = Some(Some(100_000));
    let (key, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", r, T).unwrap();
    let mut edit = json!({"rules":{"label":"rename","scope":{"codex_oauth":[MODEL]},"limitPeriod":"total"},"paused":false,"revision":1});
    keys::update_tx(
        &c,
        "b",
        &key,
        serde_json::from_value(edit.clone()).unwrap(),
        T,
    )
    .unwrap();
    assert_eq!(keys::usable_tx(&c, &key, T).unwrap().cap(), Some(100_000));
    edit["rules"]["maxCoefficientPpm"] = Value::Null;
    edit["revision"] = json!(2);
    keys::update_tx(&c, "b", &key, serde_json::from_value(edit).unwrap(), T).unwrap();
    assert_eq!(keys::usable_tx(&c, &key, T).unwrap().cap(), None);
}

#[test]
fn capacity_is_shared_only_across_matching_installations_and_current_bindings() {
    let c = memory(500);
    let a = offer("same", "a");
    let b = offer("same", "b");
    let mut unrelated = offer("same", "c");
    unrelated.binding.installation = "other".into();
    observe(&c, &a, 7, 8, T).unwrap();
    let mut offers = [a, b, unrelated];
    let status = loads(&c, &offers, MODEL, None, None, T).unwrap();
    assert_eq!(
        status.iter().map(|l| l.pressure).collect::<Vec<_>>(),
        [true, true, false]
    );
    observe(&c, &offers[1], 0, 12, T).unwrap();
    let status = loads(&c, &offers, MODEL, None, None, T).unwrap();
    assert!(status.iter().all(|l| !l.pressure));
    assert_eq!(status[1].capacity, Some(8));
    offers[0].binding.revision += 1;
    let status = loads(&c, &offers, MODEL, None, None, T).unwrap();
    assert_eq!(status[0].capacity, Some(12));
    assert_eq!(status[2].capacity, Some(100));
}

#[test]
fn an_exhausted_window_reports_its_reset_and_never_queues() {
    let c = memory(500);
    let t = terms(&c);
    let o = offer("p", "a");
    rest(&c, "p", T + 7_200_000);
    c.execute(
        "UPDATE token_market_circuits SET reason='account_unavailable'",
        [],
    )
    .unwrap();
    let e = atomic(&c, |c| {
        let id = pending(c, &t, T)?;
        select_tx(
            c,
            &id,
            std::slice::from_ref(&o),
            None,
            T,
            Options {
                may_wait: true,
                ..Default::default()
            },
            &any,
        )
    })
    .unwrap_err();
    assert_eq!(e.code(), Some("model_temporarily_unavailable"));
    let AppError::Coded { details, .. } = e else {
        panic!("expected timed refusal")
    };
    assert_eq!(details["retryAfterSeconds"], 7200);
    assert_eq!(details["limited"], true);
    assert_eq!(load(&c, &o, MODEL, T + 7_200_000).unwrap().until, 0);
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units, 0);
}

/// The Client reported the limit, so the Share is not even offered. The buyer
/// still learns when to come back: the earliest of all limits.
#[test]
fn a_share_left_out_for_an_account_limit_still_tells_when_to_retry() {
    let c = memory(500);
    let t = terms(&c);
    let left_out = |detail, until| Candidate::excluded("x", None, None, "quota", detail, until);
    let mut view = supply::Projection {
        excluded: vec![
            left_out(Some("limit_recheck"), Some(T + 1_000)),
            left_out(Some("upstream_limited"), Some(T - 1)),
            left_out(Some("window_exhausted"), None),
        ],
        ..Default::default()
    };
    assert_eq!(view.resting(T), None);
    view.excluded
        .push(left_out(Some("window_exhausted"), Some(T + 900_000)));
    view.excluded
        .push(left_out(Some("upstream_limited"), Some(T + 300_000)));
    assert_eq!(view.resting(T), Some(T + 300_000));
    let refused = |cooldown: i64| {
        rest(&c, "p", cooldown);
        let e = atomic(&c, |c| {
            let id = pending(c, &t, T)?;
            let options = Options {
                resting: view.resting(T),
                ..Default::default()
            };
            select_tx(c, &id, &[offer("p", "a")], None, T, options, &any)
        })
        .unwrap_err();
        let AppError::Coded { details, .. } = e else {
            panic!("expected timed refusal")
        };
        details
    };
    let later = refused(T + 600_000);
    assert_eq!(later["retryAfterSeconds"], 300);
    assert_eq!(later["limited"], true);
    // Another Share is back sooner.
    assert_eq!(refused(T + 60_000)["retryAfterSeconds"], 60);
}

#[test]
fn quality_requires_recent_comparable_output_and_a_minimum_sample() {
    let c = memory(500);
    let t = terms(&c);
    let offers = [offer("p", "a")];
    let degraded = |class, ts| loads(&c, &offers, MODEL, None, Some(class), ts).unwrap()[0].quality;
    for n in 1..=12 {
        let a = start(&c, &t, &offers, T).unwrap();
        atomic(&c,|c| {
            c.execute("UPDATE token_market_attempts SET output_ms=started_ms+16000,decision_json=json_set(decision_json,'$.class','stream') WHERE id=?1",params![a.id])?;
            finish_tx(c,&a.id,Effect::Success,"completed",Some(200),0,T+17000)?;
            settle_tx(c,&a.order,complete(100),T+17000)
        }).unwrap();
        assert_eq!(degraded("stream", T + 20000), n >= 12);
    }
    assert!(!degraded("reasoning", T + 20000));
    assert!(!degraded("stream", T + 900001));
    let summary = control::scheduling_summary(&c, T + 20000).unwrap();
    assert_eq!(summary["firstOutputP95"], 16000);
    assert_eq!(summary["firstSuccess"], 12);
    assert_eq!(summary["failures"], json!([]));
}

#[test]
fn scheduling_summary_attributes_recovery_to_the_actual_failed_supplier() {
    let c = memory(500);
    let t = terms(&c);
    let a = start(&c, &t, &[offer("first", "one")], T).unwrap();
    let mut other = offer("second", "two");
    other.binding.provider_type = "codex".into();
    other.coefficient_ppm = 300000;
    atomic(&c, |c| {
        finish_tx(c, &a.id, Effect::Share, "share_busy", Some(409), 0, T + 1)?;
        let b = allocate_tx(c, &a.order, &[other], None, T + 2, &any)?;
        c.execute(
            "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
            params![b.id, T + 2],
        )?;
        finish_tx(c, &b.id, Effect::Success, "completed", Some(200), 0, T + 3)?;
        settle_tx(c, &a.order, complete(100), T + 3)
    })
    .unwrap();
    let summary = control::scheduling_summary(&c, T + 4).unwrap();
    assert_eq!(summary["failures"][0]["supplier"], "codex_oauth");
    assert_eq!(summary["firstSuccess"], 0);
    assert_eq!(summary["rescued"], 1);
    assert_eq!(summary["higher"], 1);
}

#[test]
fn batched_load_preserves_candidate_positions_at_scale() {
    let c = memory(500);
    for n in [10, 100, 1000] {
        let offers: Vec<_> = (0..n)
            .map(|i| offer(&format!("p{}", i / 2), &format!("s{i}")))
            .collect();
        let before = std::time::Instant::now();
        let states = loads(&c, &offers, MODEL, Some("b"), Some("stream"), T).unwrap();
        eprintln!(
            "market load projection: {n} offers in {:?}",
            before.elapsed()
        );
        assert_eq!(states.len(), n);
        assert!(states.iter().all(|l| !l.busy
            && l.until == 0
            && !l.pressure
            && !l.quality
            && !l.blocked));
    }
}

#[test]
fn seller_failure_requires_an_ended_unpaid_order_and_a_known_upstream_fault() {
    let c = memory(500);
    let t = terms(&c);
    let failed = |a: &Attempt| {
        let AppError::Coded {
            details, message, ..
        } = inference::with_recovery_tx(&c, a, inactive(), T).unwrap()
        else {
            panic!()
        };
        assert!(!message.contains("token@test.net"));
        assert_eq!(
            message.contains("weren't charged"),
            details["reason"] == "seller_failed"
        );
        details["reason"] == "seller_failed"
    };
    for (effect, reason, expected) in [
        (Effect::Model, "upstream_error", true),
        (Effect::Model, "incomplete_response", true),
        (Effect::Suspect, "outcome_unknown", false),
        (Effect::Neutral, "explicit_stop", false),
        (Effect::Throttled, "model_throttled", false),
    ] {
        let a = start(&c, &t, &[offer(reason, reason)], T).unwrap();
        finish_tx(&c, &a.id, effect, reason, Some(500), 0, T).unwrap();
        assert!(!failed(&a));
        settle_tx(&c, &a.order, Outcome::Failed(reason), T).unwrap();
        assert_eq!(failed(&a), expected);
    }
    let a = start(&c, &t, &[offer("upstream_error", "upstream_error")], T).unwrap();
    settle_tx(&c, &a.order, complete(1000), T).unwrap();
    assert!(billed(&c, &a.order).1 > 0);
    assert!(!failed(&a));
}

#[test]
fn a_declined_order_preserves_an_earlier_pools_known_retry_window() {
    let c = memory(500);
    let t = terms(&c);
    let a = start(&c, &t, &[offer("p", "a")], T).unwrap();
    finish_tx(
        &c,
        &a.id,
        Effect::Throttled,
        "model_throttled",
        Some(429),
        T + 7200000,
        T,
    )
    .unwrap();
    assert_eq!(load(&c, &a.offer, MODEL, T).unwrap().until, T + 7200000);
    assert_eq!(load(&c, &a.offer, "another-model", T).unwrap().until, 0);
    let retry = |err| {
        let AppError::Coded { details, .. } = inference::with_recovery_tx(&c, &a, err, T).unwrap()
        else {
            panic!("missing rejection")
        };
        details["retryAfterSeconds"].as_i64()
    };
    assert_eq!(retry(inactive()), Some(7200));
    assert_eq!(
        retry(unavailable_until(MODEL, Some(T + 2001), T, false)),
        Some(3)
    );
    assert_eq!(retry(billing::require_price(Some(1), 2).unwrap_err()), None);
}

#[test]
fn a_stop_during_replacement_wait_never_reserves_a_probe_or_second_hold() {
    let c = memory(500);
    let t = terms(&c);
    let a = start(&c, &t, &[offer("p", "a")], T).unwrap();
    evidence::create(&c, &a.order).unwrap();
    let mut b = offer("q", "b");
    b.router_active = b.share_limit;
    b.unconfirmed = true;
    finish_tx(&c, &a.id, Effect::Share, "share_busy", Some(409), 0, T).unwrap();
    let e = atomic(&c, |c| {
        select_tx(
            c,
            &a.order,
            std::slice::from_ref(&b),
            None,
            T,
            Options {
                may_wait: true,
                ..Default::default()
            },
            &any,
        )
    })
    .unwrap_err();
    assert_eq!(e.code(), Some(WAIT));
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units,
        MINIMUM
    );
    assert!(cancel_tx(&c, "b", None, &a.order, T + 1).unwrap());
    b.router_active = 0;
    assert!(atomic(&c, |c| allocate_tx(c, &a.order, &[b], None, T + 2, &any)).is_err());
    assert_eq!(wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units, 0);
    assert_eq!(
        c.query_row("SELECT count(*) FROM token_market_attempts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM token_market_circuits WHERE probe IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn maturity_cannot_pay_an_open_claim_even_after_a_retry() {
    let c = memory(100);
    let t = terms(&c);
    let a = start(&c, &t, &[offer("p", "a")], T).unwrap();
    let id = &a.order;
    let due = T + 7 * 86400000;
    atomic(&c, |c| {
        settle_tx(c, id, complete(100), T)?;
        claim_tx(c, "b", id, "unavailable", "review", due - 1)
    })
    .unwrap();
    for _ in 0..2 {
        assert!(
            atomic(&c, |c| payout_tx(
                c, id, "router", "credited", "matured", due
            ))
            .is_err()
        );
    }
    assert!(verified_tx(&c, id).unwrap());
    assert_eq!(review::admin_state(&c, id).unwrap()["claimStatus"], "open");
}

#[test]
fn independent_review_and_dismissal_are_atomic_and_replayable() {
    let c = memory(100);
    let t = terms(&c);
    for independent in [false, true] {
        let a = start(&c, &t, &[offer("p", "a")], T).unwrap();
        let id = &a.order;
        let op = Uuid::new_v4();
        atomic(&c, |c| {
            settle_tx(c, id, complete(100), T)?;
            claim_tx(c, "b", id, "unavailable", "incorrect", T + 1)?;
            payout_tx(c, id, "owner", "disputed", "review", T + 2)?;
            if independent {
                review::act(c, id, "owner", "risk_hold", "manual", None, T + 3)?;
            }
            Ok(())
        })
        .unwrap();
        let ver = review::revision(&c, id).unwrap();
        let decide = |key, action| {
            atomic(&c, |c| {
                review::operate(
                    c,
                    "owner",
                    id,
                    action,
                    "checked",
                    None,
                    Some(key),
                    Some(ver),
                    T + 4,
                )
            })
        };
        decide(op, "dismiss_claim").unwrap();
        assert_eq!(decide(op, "dismiss_claim").unwrap()["replayed"], true);
        assert!(decide(op, "refunded").is_err());
        assert!(decide(Uuid::new_v4(), "refunded").is_err());
        let outcome=c.query_row("SELECT payout,resolution FROM token_market_orders o JOIN token_market_claims k ON k.order_id=o.id WHERE o.id=?1",params![id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).unwrap();
        assert_eq!(outcome.0, if independent { "disputed" } else { "pending" });
        assert_eq!(outcome.1, "dismissed");
        assert!(verified_tx(&c, id).unwrap());
        if independent {
            assert!(
                atomic(&c, |c| payout_tx(
                    c,
                    id,
                    "router",
                    "credited",
                    "matured",
                    T + 8 * 86400000
                ))
                .is_err()
            );
        }
    }
}

pub(super) fn strict_attempt(c: &Connection) -> Attempt {
    strict_attempt_bounded(c, BOUNDS)
}
pub(super) fn live_attempt(c: &Connection) -> Attempt {
    let a = start(c, &terms(c), &[offer("pool", "share")], now()).unwrap();
    evidence::create(c, &a.order).unwrap();
    a
}
fn strict_attempt_bounded(c: &Connection, bounds: Bounds) -> Attempt {
    let a = start_bounded(c, "web", &terms(c), &[offer("pool", "share")], T, bounds).unwrap();
    evidence::create(c, &a.order).unwrap();
    a
}
fn seal(c: &Connection, a: &Attempt) {
    seal_output(c, a, 1000)
}
fn seal_output(c: &Connection, a: &Attempt, output: u64) {
    seal_output_at(c, a, output, T + 100)
}
fn seal_output_at(c: &Connection, a: &Attempt, output: u64, ts: i64) {
    let mut obs = delivery::Observer::default();
    assert!(obs.document(&serde_json::to_vec(&json!({"status":"completed","model":a.model,"output":[{"type":"message","content":[{"text":"ok"}]}],"usage":{"input_tokens":10000,"input_tokens_details":{"cached_tokens":8000},"output_tokens":output}})).unwrap()));
    c.execute("UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?2,deadline_ms=?2+300000 WHERE id=?1",params![a.order,ts]).unwrap();
    evidence::deliver(c, a, &obs, ts).unwrap();
}
pub(super) fn receipt(c: &Connection, a: &Attempt, rev: i64, n: i64, at: i64) {
    let f = json!({"state":"observed","truncated":false,"read":true,"tokens":ValueTokens{fresh_input:2000,cache_read:8000,output:n as u64,..Default::default()}});
    c.execute(
        "INSERT INTO token_market_evidence VALUES(?1,'client',?2,?3,?4) ON CONFLICT DO NOTHING",
        params![a.id, rev, at, f.to_string()],
    )
    .unwrap();
}
fn client_entry(a: &Attempt) -> Value {
    json!({"requestId":a.id,"operation":"responses","shareId":"share","shareName":"A",
        "providerId":"p","providerName":"provider","appType":"codex","model":MODEL,"requestModel":MODEL,"requestAgent":"",
        "requestedModel":MODEL,"actualModel":MODEL,"actualModelSource":"wire","statusCode":200,"latencyMs":5,
        "inputTokens":2000,"outputTokens":1000,"cacheReadTokens":8000,"cacheCreationTokens":0,"marketObserved":7,
        "userEmail":"token@test.net","usageState":"observed","isStreaming":false,"createdAt":T})
}
#[test]
fn adapted_receipts_require_an_exact_model_and_real_counters() {
    let c = memory(500);
    let a = strict_attempt(&c);
    c.execute(
        "UPDATE token_market_attempts SET permit_source=?2 WHERE id=?1",
        params![a.id, r#"{"requireReceipt":true}"#],
    )
    .unwrap();
    let entry = client_entry(&a);
    for (idx, (change, expected)) in [
        (json!({"usageEstimated":true}), "missing"),
        (json!({"actualModel":""}), "missing"),
        (json!({"marketObserved":1}), "missing"),
        // No cached count is not a missing count.
        (json!({"marketObserved":3}), "observed"),
        (json!({"actualModel":"substitute"}), "conflict"),
        (json!({"isStreaming":true}), "missing"),
        (json!({"statusCode":500}), "conflict"),
        (json!({}), "observed"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut raw = entry.clone();
        raw.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        raw["usageRevision"] = json!(idx + 1);
        let log = serde_json::from_value(raw).unwrap();
        evidence::record_receipt(&c, "i", &log).unwrap();
        let state:String=c.query_row("SELECT json_extract(facts,'$.state') FROM token_market_evidence WHERE attempt=?1 AND revision=?2",params![a.id,idx as i64+1],|r|r.get(0)).unwrap();
        assert_eq!(state, expected, "{change}");
    }
}

#[test]
fn adapted_delivery_requires_the_latest_actual_receipt() {
    for scenario in ["absent", "observed", "missing", "superseded", "late"] {
        let c = memory(500);
        let a = strict_attempt(&c);
        c.execute(
            "UPDATE token_market_attempts SET permit_source=?2 WHERE id=?1",
            params![a.id, r#"{"requireReceipt":true}"#],
        )
        .unwrap();
        seal(&c, &a);
        if matches!(scenario, "observed" | "superseded" | "late") {
            receipt(
                &c,
                &a,
                1,
                1000,
                T + if scenario == "late" { 3000 } else { 102 },
            );
        }
        if matches!(scenario, "missing" | "superseded") {
            c.execute(
                "INSERT INTO token_market_evidence VALUES(?1,'client',2,?2,?3)",
                params![
                    a.id,
                    T + 103,
                    r#"{"state":"missing","tokens":null,"truncated":false,"read":true}"#
                ],
            )
            .unwrap();
        }
        evidence::settle(&c, &a.order, T + 2101).unwrap();
        if scenario != "observed" {
            assert_eq!(billed(&c, &a.order).0, 0);
        }
        evidence::settle(&c, &a.order, T + 300101).unwrap();
        let failures:i64=c.query_row("SELECT count(*) FROM token_market_circuits WHERE failures=1 AND reason='missing_usage' AND scope LIKE 'model/%/responses'",[],|r|r.get(0)).unwrap();
        assert_eq!(
            failures,
            i64::from(!matches!(scenario, "observed" | "late")),
            "{scenario}"
        );
        assert_eq!(
            billed(&c, &a.order).0,
            if matches!(scenario, "observed" | "late") {
                51148
            } else {
                0
            },
            "{scenario}"
        );
    }
}

#[test]
fn strict_usage_is_order_independent_and_survives_sweeper_lag() {
    let c = memory(500);
    for (i, expected) in [51148, 51149].into_iter().enumerate() {
        let a = strict_attempt(&c);
        if i == 0 {
            receipt(&c, &a, 1, 1000, T + 90)
        }
        seal(&c, &a);
        receipt(&c, &a, 1, 1000, T + 110);
        evidence::settle(&c, &a.order, T + 2099).unwrap();
        assert_eq!(billed(&c, &a.order).0, 0);
        evidence::settle(&c, &a.order, T + 900000).unwrap();
        assert_eq!(billed(&c, &a.order).0, expected);
        assert!(verified_tx(&c, &a.order).unwrap());
    }
}
#[test]
fn capped_output_preserves_the_receipt_and_pays_the_verified_charge_at_maturity() {
    let bounds = request_bounds(Some(16));
    assert_eq!(bounds.output_cap, 81);
    for output in [81, 900, request::MAX_OUTPUT] {
        let c = memory(500);
        let a = strict_attempt_bounded(&c, bounds);
        seal_output(&c, &a, output);
        receipt(&c, &a, 1, output as i64, T + 101);
        receipt(&c, &a, 1, output as i64, T + 102);
        let ts = T + 2100;
        evidence::settle(&c, &a.order, ts).unwrap();
        assert_eq!(reason(&c, &a.order), ("success".into(), "completed".into()));
        let (usage, reported): (String, u64) = c
            .query_row(
                "SELECT o.usage_json,t.decision_json->>'$.usage.output' FROM token_market_orders o
             JOIN token_market_contracts t ON t.order_id=o.id WHERE o.id=?1",
                params![a.order],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let expected = ValueTokens {
            fresh_input: 2000,
            cache_read: 8000,
            output: 81,
            ..Default::default()
        };
        assert_eq!(decode::<ValueTokens>(&usage).unwrap(), expected);
        assert_eq!(reported, output);
        assert_eq!(
            review::snapshot(&c, &a.order).unwrap()["reported"]["output"],
            output
        );
        let (due, paid, fee) = billed(&c, &a.order);
        assert_eq!(due, terms(&c).units(&expected, 0).unwrap().0);
        assert_eq!(paid, due);
        assert_no_rejection(&c);
        assert!(verified_tx(&c, &a.order).unwrap());
        if output == 900 {
            for rev in [2, 2, 3] {
                let mut entry = client_entry(&a);
                entry["usageRevision"] = json!(rev);
                entry["outputTokens"] = json!(900);
                evidence::record_receipt(&c, "i", &serde_json::from_value(entry).unwrap()).unwrap();
            }
        }
        assert_eq!(
            c.query_row("SELECT count(*) FROM token_market_exceptions", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        atomic(&c, |c| {
            payout_tx(
                c,
                &a.order,
                "router",
                "credited",
                "matured",
                ts + MATURITY_MS,
            )
        })
        .unwrap();
        assert_eq!(
            wallet::wallet_snapshot_tx(&c, "s").unwrap().available_units,
            paid - fee
        );
        assert!(verified_tx(&c, &a.order).unwrap());
    }
}

#[test]
fn capped_output_is_still_checked_against_the_raw_reports() {
    for (at, output, expected) in [
        (2099, 901, "conflicting_receipt"),
        (2100, 80, "late_usage_conflict"),
        (2100, 901, "late_usage_conflict"),
    ] {
        let c = memory(500);
        let a = strict_attempt_bounded(&c, request_bounds(Some(16)));
        seal_output(&c, &a, 900);
        receipt(&c, &a, 1, 900, T + 101);
        receipt(&c, &a, 2, output, T + at);
        evidence::settle(&c, &a.order, T + 3000).unwrap();
        let exception: String = c
            .query_row(
                "SELECT reason FROM token_market_exceptions WHERE order_id=?1",
                params![a.order],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exception, expected);
        assert_eq!(billed(&c, &a.order).1 > 0, at == 2100);
        assert!(verified_tx(&c, &a.order).unwrap());
        if at == 2100 {
            // A different report with the same bill must not pass replay.
            c.execute_batch("DROP TRIGGER token_market_preserve_decision")
                .unwrap();
            c.execute("UPDATE token_market_contracts SET decision_json=json_set(decision_json,'$.usage.output',902) WHERE order_id=?1",params![a.order]).unwrap();
            assert!(!verified_tx(&c, &a.order).unwrap());
        }
    }
}

#[test]
fn strict_revision_conflict_and_late_evidence_never_rebill() {
    let c = memory(500);
    for (at, paid) in [(2099, 0), (2100, 51148)] {
        let a = strict_attempt(&c);
        seal(&c, &a);
        receipt(&c, &a, 2, 1000, T + 100);
        receipt(&c, &a, 2, 1001, T + at);
        evidence::settle(&c, &a.order, T + 450000).unwrap();
        evidence::settle(&c, &a.order, T + 460000).unwrap();
        assert_eq!(billed(&c, &a.order).0, paid);
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM token_market_exceptions WHERE order_id=?1",
                params![a.order],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        if paid > 0 {
            assert!(payout_tx(&c, &a.order, "router", "credited", "", T + 8 * 86400000).is_err());
        }
    }
}
#[test]
fn strict_stop_is_atomic_capped_and_passive_closes_remain_free() {
    let c = memory(500);
    for (n, expected) in [
        (None, 0),
        (Some(0), 0),
        (Some(1000), 34560),
        (Some(100000), 864000),
    ] {
        let a = strict_attempt(&c);
        if let Some(n) = n {
            c.execute(
                "UPDATE token_market_attempts SET output_ms=?2 WHERE id=?1",
                params![a.id, T + 1],
            )
            .unwrap();
            c.execute(
                "UPDATE token_market_contracts SET measured=?2 WHERE order_id=?1",
                params![
                    a.order,
                    encode(&ValueTokens {
                        output: n,
                        ..Default::default()
                    })
                    .unwrap()
                ],
            )
            .unwrap();
        }
        assert!(cancel_tx(&c, "b", None, &a.order, T + 2).unwrap());
        settle_tx(&c, &a.order, complete(2000), T + 3).unwrap();
        assert_eq!(billed(&c, &a.order).0, expected);
        assert!(verified_tx(&c, &a.order).unwrap());
    }
    for _ in 0..12 {
        let a = strict_attempt(&c);
        c.execute(
            "UPDATE token_market_attempts SET output_ms=?2 WHERE id=?1",
            params![a.id, T + 1],
        )
        .unwrap();
        settle_tx(
            &c,
            &a.order,
            Outcome::Interrupted("downstream_closed"),
            T + 2,
        )
        .unwrap();
        assert_eq!(billed(&c, &a.order).0, 0);
    }
}

#[test]
fn hard_cutoff_is_exclusive_even_when_the_worker_runs_late() {
    let c = memory(500);
    for (lag, paid) in [(299999, 51148), (300000, 0)] {
        let a = strict_attempt(&c);
        let mut obs = delivery::Observer::default();
        assert!(obs.document(
            br#"{"status":"completed","output":[{"type":"message","content":[{"text":"ok"}]}]}"#
        ));
        c.execute("UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?2,deadline_ms=?2+300000 WHERE id=?1",params![a.order,T+100]).unwrap();
        evidence::deliver(&c, &a, &obs, T + 100).unwrap();
        receipt(&c, &a, 1, 1000, T + 100 + lag);
        assert!(!expire_tx(&c, &a.order, T + 900000).unwrap());
        evidence::settle(&c, &a.order, T + 900000).unwrap();
        assert_eq!(billed(&c, &a.order).0, paid);
        assert!(verified_tx(&c, &a.order).unwrap());
    }
}
#[test]
fn stop_receipt_is_replayable_and_prevention_is_principal_scoped() {
    let c = memory(100);
    let mut h = axum::http::HeaderMap::new();
    h.insert("idempotency-key", "one-intent".parse().unwrap());
    for (buyer, key, action, status) in [
        ("b", "k", "cancel", "stopped"),
        ("b", "k", "cancel", "stopped"),
        ("b", "web", "lookup", "unknown"),
        ("b", "k2", "lookup", "unknown"),
        ("another", "k", "lookup", "unknown"),
        ("b", "k", "lookup", "stopped"),
    ] {
        let result = inference::intent_tx(&c, &h, buyer, key, action, T).unwrap();
        assert_eq!(result["status"], status)
    }
    let a = strict_attempt(&c);
    for _ in 0..2 {
        let report = inference::cancel_report(&c, "b", Some("web"), &a.order, T + 1).unwrap();
        assert_eq!(report["accepted"], true);
        assert_eq!(report["stopCeilingUnits"], "864000");
        assert_eq!(report["chargeSource"], "no_confirmed_execution");
        assert_eq!(report["paidUnits"], "0");
    }
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM token_market_audit WHERE action='settle'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}
#[test]
fn evidence_after_credit_is_a_separate_case_and_never_a_second_refund() {
    let c = memory(500);
    let a = strict_attempt(&c);
    seal(&c, &a);
    evidence::settle(&c, &a.order, T + 3000).unwrap();
    let ts = T + 8 * 86400000;
    payout_tx(&c, &a.order, "router", "credited", "", ts).unwrap();
    let before = billed(&c, &a.order);
    evidence::exception(&c, &a.order, "late_usage_conflict", ts + 1).unwrap();
    assert!(payout_tx(&c, &a.order, "owner", "refunded", "", ts + 2).is_err());
    let ver = review::revision(&c, &a.order).unwrap();
    review::operate(
        &c,
        "owner",
        &a.order,
        "resolve_exception",
        "verified external remedy",
        None,
        Some(Uuid::new_v4()),
        Some(ver),
        ts + 3,
    )
    .unwrap();
    assert_eq!(before, billed(&c, &a.order));
    assert!(verified_tx(&c, &a.order).unwrap());
    assert_eq!(
        c.query_row("SELECT count(*) FROM token_market_review_queue", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        0
    );
}
#[test]
fn payment_hold_requires_exact_id_and_receipt_failure_rolls_back() {
    let c = memory(500);
    let a = strict_attempt(&c);
    seal(&c, &a);
    evidence::settle(&c, &a.order, T + 3000).unwrap();
    let id = &a.order;
    let ver = review::revision(&c, id).unwrap();
    let op = Uuid::new_v4();
    let apply = || {
        atomic(&c, |c| {
            review::operate(
                c,
                "owner",
                id,
                "risk_hold",
                "audit",
                None,
                Some(op),
                Some(ver),
                T + 4000,
            )
        })
    };
    c.execute_batch("CREATE TEMP TRIGGER fail_receipt BEFORE INSERT ON token_market_action_receipts BEGIN SELECT RAISE(ABORT,'fixture: interrupted'); END;").unwrap();
    assert!(apply().is_err());
    assert_eq!(review::revision(&c, id).unwrap(), ver);
    c.execute_batch("DROP TRIGGER fail_receipt").unwrap();
    let changed = apply().unwrap();
    let ver = changed["revision"].as_i64().unwrap();
    let release = |hold| {
        atomic(&c, |c| {
            review::operate(
                c,
                "owner",
                id,
                "pending",
                "reviewed",
                hold,
                Some(Uuid::new_v4()),
                Some(ver),
                T + 4000,
            )
        })
    };
    let hold: String = c
        .query_row(
            "SELECT id FROM token_market_restrictions WHERE released_ms IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(release(None).is_err());
    assert!(release(Some("unrelated")).is_err());
    release(Some(&hold)).unwrap();
    assert!(verified_tx(&c, id).unwrap());
}
#[test]
fn maturity_drains_more_than_one_batch_and_preserves_claim_capacity() {
    let c = memory(500);
    let t = terms(&c);
    let mut ids = Vec::new();
    let maturity = T + 7 * 86400000;
    for i in 0..58 {
        let a = start(&c, &t, &[offer("p", "s")], T).unwrap();
        let id = &a.order;
        settle_tx(&c, id, complete(100), T).unwrap();
        if i < 5 {
            claim_tx(&c, "b", id, "unavailable", "claim", maturity - 1).unwrap();
            claim_tx(&c, "b", id, "unavailable", "do not overwrite", maturity - 1).unwrap();
        } else if i == 5 {
            assert!(claim_tx(&c, "b", id, "unavailable", "six", maturity - 1).is_err());
            assert!(claim_tx(&c, "b", id, "unavailable", "late", maturity).is_err());
        }
        ids.push(a.order);
    }
    assert_eq!(worker::mature_one_batch(&c, maturity - 1).unwrap(), 0);
    review::reminders(&c, maturity - 1).unwrap();
    review::reminders(&c, maturity - 1).unwrap();
    assert_eq!(worker::mature_one_batch(&c, maturity).unwrap(), 50);
    assert_eq!(worker::mature_one_batch(&c, maturity).unwrap(), 3);
    assert_eq!(worker::mature_one_batch(&c, maturity).unwrap(), 0);
    assert_eq!(c.query_row("SELECT count(*) FROM token_market_claims WHERE reason='claim' AND close_reason IS NULL AND resolved_ms IS NULL",[],|r|r.get::<_,i64>(0)).unwrap(),5);
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM token_market_orders WHERE payout='credited'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        53
    );
    assert_eq!(
        c.query_row("SELECT count(*) FROM token_market_review_queue", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        5
    );
    for id in ids {
        assert!(verified_tx(&c, &id).unwrap());
    }
}

#[test]
fn wrong_model_or_tier_never_confirms_the_dispatch() {
    let c = memory(500);
    for (model, tier) in [("different-model", "default"), (MODEL, "priority")] {
        let a = strict_attempt(&c);
        let mut obs = delivery::Observer::default();
        let doc = json!({"model":model,"service_tier":tier,"status":"completed","output":[{"type":"message","content":[{"text":"x"}]}],
     "usage":{"input_tokens":10000,"input_tokens_details":{"cached_tokens":8000},"output_tokens":1000}});
        assert!(obs.document(&serde_json::to_vec(&doc).unwrap()));
        c.execute(
            "UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?2 WHERE id=?1",
            params![a.order, T + 100],
        )
        .unwrap();
        evidence::deliver(&c, &a, &obs, T + 100).unwrap();
        receipt(&c, &a, 1, 1000, T + 120);
        evidence::settle(&c, &a.order, T + 4000).unwrap();
        assert_eq!(billed(&c, &a.order), (0, 0, 0));
        assert_eq!(reason(&c, &a.order).1, "conflicting_receipt");
        assert!(verified_tx(&c, &a.order).unwrap());
    }
}
#[test]
fn first_terminal_prevents_late_stop_and_pending_receipt_uses_hard_window() {
    let c = memory(500);
    let a = strict_attempt(&c);
    c.execute(
        "UPDATE token_market_contracts SET candidate_ms=?2 WHERE order_id=?1",
        params![a.order, T + 10],
    )
    .unwrap();
    assert!(!cancel_tx(&c, "b", None, &a.order, T + 10).unwrap());
    seal(&c, &a);
    let pending = json!({"state":"pending","truncated":false,"read":false,"tokens":null});
    c.execute(
        "INSERT INTO token_market_evidence VALUES(?1,'client',1,?2,?3)",
        params![a.id, T + 200, pending.to_string()],
    )
    .unwrap();
    evidence::settle(&c, &a.order, T + 2100).unwrap();
    assert_eq!(billed(&c, &a.order).0, 0);
    receipt(&c, &a, 2, 1000, T + 300099);
    evidence::settle(&c, &a.order, T + 400000).unwrap();
    assert_eq!(billed(&c, &a.order).0, 51148);
    assert!(verified_tx(&c, &a.order).unwrap());
}
#[test]
fn strict_billed_receipt_and_price_must_both_verify_before_payout() {
    let c = memory(500);
    let a = strict_attempt(&c);
    seal(&c, &a);
    evidence::settle(&c, &a.order, T + 2500).unwrap();
    assert!(verified_tx(&c, &a.order).unwrap());
    assert!(
        c.execute(
            "DELETE FROM token_market_evidence WHERE attempt=?1",
            params![a.id]
        )
        .is_err()
    );
    // Simulate a restored database with a missing evidence row.
    c.execute_batch("DROP TRIGGER token_market_preserve_fact")
        .unwrap();
    c.execute(
        "DELETE FROM token_market_evidence WHERE attempt=?1",
        params![a.id],
    )
    .unwrap();
    assert!(!verified_tx(&c, &a.order).unwrap());
    assert!(
        atomic(&c, |c| payout_tx(
            c,
            &a.order,
            "router",
            "credited",
            "",
            T + 8 * 86400000
        ))
        .is_err()
    );
    review::restrict(
        &c,
        &a.order,
        "owner",
        "risk",
        "check the missing receipt",
        T + 5000,
    )
    .unwrap();
}

#[test]
fn a_failed_notification_merge_still_freezes_the_order_and_queues_both_sides() {
    let c = memory(500);
    let a = strict_attempt(&c);
    seal(&c, &a);
    evidence::settle(&c, &a.order, T + 3000).unwrap();
    let (_, paid, fee) = billed(&c, &a.order);
    crate::market_notifications::enqueue_user_notification_tx(
        &c,
        "provider",
        "s",
        "token_restricted",
        "token_order",
        "earlier",
        "earlier",
        json!({"orderId":"earlier","role":"provider","model":MODEL,"amountUnits":"123"}),
        &time(T + 3000).unwrap(),
    )
    .unwrap();
    c.execute_batch(
        "CREATE TRIGGER fail_append BEFORE UPDATE OF payload_json ON market_notification_outbox
        WHEN OLD.event_kind='token_restricted'
        BEGIN SELECT RAISE(ABORT,'cannot merge'); END",
    )
    .unwrap();
    atomic(&c, |c| {
        review::restrict(c, &a.order, "owner", "risk", "check the receipt", T + 5000)
    })
    .unwrap();
    assert_eq!(
        c.query_row(
            "SELECT payout FROM token_market_orders WHERE id=?1",
            params![a.order],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "disputed"
    );
    for (user, role) in [("b", "buyer"), ("s", "provider")] {
        let raw: String = c
            .query_row(
                "SELECT payload_json FROM market_notification_outbox
            WHERE recipient_user_id=?1 AND event_kind='token_restricted' AND object_id=?2",
                params![user, a.order],
                |r| r.get(0),
            )
            .unwrap();
        let payload: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(payload["role"], role);
        assert_eq!(payload["restrictionKind"], "risk");
        assert_eq!(payload["amountUnits"], paid.to_string());
        if role == "provider" {
            assert_eq!(payload["earningUnits"], (paid - fee).to_string());
        } else {
            assert!(payload.get("earningUnits").is_none());
        }
    }
}

#[test]
fn the_daily_chart_shows_each_side_its_own_money_for_thirty_days() {
    let c = memory(500);
    let a = strict_attempt(&c);
    seal(&c, &a);
    let ts = T + 3000;
    evidence::settle(&c, &a.order, ts).unwrap();
    let day = ts / 86400000;
    let (model, key): (String, String) = c
        .query_row(
            "SELECT model,key_id FROM token_market_orders WHERE id=?1",
            params![a.order],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let chart = |uid: &str, role: &str, filter: Value, at: i64| {
        control::inspect_ledger(&c, uid, role, filter, at).unwrap()["daily"].clone()
    };
    let point = |units: &str| json!([{"day":day,"model":model,"requests":1,"units":units}]);
    assert_eq!(chart("b", "buyer", json!({}), ts), point("51148"));
    assert_eq!(chart("owner", "admin", json!({}), ts), point("51148"));
    // The seller sees income after the fee, and is never told about keys.
    let seller = chart("s", "seller", json!({}), ts);
    assert_eq!(seller, chart("s", "seller", json!({"key":"other"}), ts));
    let summary =
        control::inspect_ledger(&c, "s", "seller", json!({}), ts).unwrap()["summary"].clone();
    assert_eq!(seller[0]["units"], summary[0]["todayUnits"]);
    // Only the Router owner sees who is behind an id.
    let names = |uid: &str, role: &str| {
        control::inspect_ledger(&c, uid, role, json!({}), ts).unwrap()["names"].clone()
    };
    assert_eq!(names("owner", "admin")["s"], "seller@example.org");
    assert_eq!(names("s", "seller").get("s"), None);
    assert_eq!(names("b", "buyer"), json!({}));
    assert_eq!(chart("b", "buyer", json!({"key":key}), ts), point("51148"));
    assert_eq!(chart("b", "buyer", json!({"key":"other"}), ts), json!([]));
    assert_eq!(chart("s", "buyer", json!({"key":key}), ts), json!([]));
    assert_eq!(
        chart("b", "buyer", json!({}), ts + 29 * 86400000),
        point("51148")
    );
    assert_eq!(
        chart("b", "buyer", json!({}), ts + 30 * 86400000),
        json!([])
    );
    claim_tx(&c, "b", &a.order, "unavailable", "case", ts + 1).unwrap();
    review::act(&c, &a.order, "owner", "refunded", "refund", None, ts + 2).unwrap();
    assert_eq!(chart("b", "buyer", json!({}), ts + 3), point("0"));
    assert_eq!(chart("b", "buyer", json!({"key":key}), ts + 3), point("0"));
}

#[test]
fn buyer_timing_spans_replacements_and_counts_each_wait_once() {
    for (before, during) in [(300, 0), (0, 200)] {
        let c = memory(500);
        let first = start(&c, &terms(&c), &[offer("p1", "a")], T).unwrap();
        atomic(&c, |c| {
            finish_tx(c, &first.id, Effect::Neutral, "capacity", Some(429), 0, T + 100)?;
            let last = allocate_tx(c, &first.order, &[offer("p2", "b")], None, T + 100 + during, &any)?;
            c.execute("UPDATE token_market_attempts SET decision_json=json_object('class','stream','waitedMs',
                CASE WHEN position=1 THEN ?2 ELSE ?2+?3 END) WHERE order_id=?1",
                params![first.order, before, during])?;
            c.execute("UPDATE token_market_attempts SET dispatched_ms=started_ms,output_ms=?2 WHERE id=?1",
                params![last.id,T+900])?;
            finish_tx(c, &last.id, Effect::Success, "completed", Some(200), 0, T+14_300)?;
            settle_tx(c, &first.order, complete(100), T+14_300)
        }).unwrap();
        let item = |uid, role| {
            control::inspect_ledger(&c, uid, role, json!({}), T + 20_000).unwrap()["items"][0]
                .clone()
        };
        let buyer = item("b", "buyer");
        assert_eq!(buyer["attempts"], 2);
        assert_eq!(
            buyer["timing"],
            json!({"firstMs":900+before,"totalMs":14300+before,"waitedMs":before+during})
        );
        for key in ["shareId", "seller", "attemptId", "trace"] {
            assert!(buyer.get(key).is_none());
        }
        assert!(item("s", "seller").get("timing").is_none());
    }
}

#[test]
fn buyer_timing_uses_delivery_not_settlement_and_keeps_unsuccessful_totals() {
    let c = memory(500);
    let a = strict_attempt(&c);
    c.execute("UPDATE token_market_attempts SET decision_json=json_object('class','buffered','waitedMs',200) WHERE id=?1",params![a.id]).unwrap();
    seal(&c, &a);
    evidence::settle(&c, &a.order, T + 3000).unwrap();
    let timing = |id: &str| {
        control::inspect_ledger(&c, "b", "buyer", json!({"id":id}), T + 10_000).unwrap()["items"][0]
            ["timing"]
            .clone()
    };
    assert_eq!(
        timing(&a.order),
        json!({"totalMs":300,"waitedMs":0,"firstMs":null})
    );
    for end in [
        Outcome::Failed("capacity"),
        Outcome::Interrupted("stream_error"),
    ] {
        let b = start(&c, &terms(&c), &[offer("pool", "share")], T + 4000).unwrap();
        atomic(&c, |c| settle_tx(c, &b.order, end, T + 4900)).unwrap();
        assert_eq!(timing(&b.order)["totalMs"], 900);
    }
}

#[test]
fn the_owner_finds_orders_by_id_account_or_failure() {
    let c = memory(500);
    let a = strict_attempt(&c);
    seal(&c, &a);
    let ts = T + 3000;
    evidence::settle(&c, &a.order, ts).unwrap();
    let found = |role: &str, uid: &str, filter: Value| {
        control::inspect_ledger(&c, uid, role, filter, ts).unwrap()["items"]
            .as_array()
            .unwrap()
            .len()
    };
    let owner = |filter: Value| found("admin", "owner", filter);
    for q in [&a.order[..], "s", "b", "Seller@Example", "completed"] {
        assert_eq!(owner(json!({ "q": q })), 1, "{q}");
    }
    assert_eq!(owner(json!({"q":"正常","codes":"truncated,completed"})), 1);
    // Two letters would match almost every address.
    for q in ["se", "nobody@example.org", "%"] {
        assert_eq!(owner(json!({ "q": q })), 0, "{q}");
    }
    // Only the owner can look for people. The others keep their own list.
    assert_eq!(found("buyer", "b", json!({"q":"nobody"})), 1);
    assert_eq!(found("seller", "s", json!({"q":"nobody"})), 1);
}

#[test]
fn review_categories_count_each_liability_once_and_redact_private_fields() {
    let c = memory(500);
    let a = strict_attempt(&c);
    seal(&c, &a);
    let ts = T + 3000;
    evidence::settle(&c, &a.order, ts).unwrap();
    let inspect = |uid: &str, role: &str, kind: &str| {
        control::inspect_ledger(
            &c,
            uid,
            role,
            json!({"review":true,"reviewKind":kind}),
            ts + 50,
        )
        .unwrap()
    };
    let admin = |kind: &str| inspect("owner", "admin", kind);
    assert_eq!(
        inspect("b", "buyer", "all")["items"][0]["allowedActions"],
        json!(["claim"])
    );
    assert_eq!(inspect("s", "buyer", "all")["items"], json!([]));
    assert_eq!(admin("all")["review"]["count"], 0);
    claim_tx(
        &c,
        "b",
        &a.order,
        "unavailable",
        "private claim text",
        ts + 1,
    )
    .unwrap();
    review::act(
        &c,
        &a.order,
        "owner",
        "risk_hold",
        "specific internal note",
        None,
        ts + 2,
    )
    .unwrap();
    evidence::exception(&c, &a.order, "late_usage_conflict", ts + 3).unwrap();
    assert_eq!(admin("claim")["items"], json!([]));
    for k in ["all", "waiting", "evidence", "frozen"] {
        let response = admin(k);
        assert_eq!(response["review"]["count"], 1);
        assert_eq!(response["review"]["units"], "51148");
        let item = &response["items"][0];
        assert_eq!(item["verified"], 1);
        assert_eq!(item["reviewHistory"].as_array().unwrap().len(), 5);
        assert_eq!(item["restrictions"].as_array().unwrap().len(), 3);
        assert!(
            item["allowedActions"]
                .as_array()
                .unwrap()
                .contains(&json!("dismiss_claim"))
        );
    }
    for k in ["finance", "blocked", "resolved"] {
        assert_eq!(admin(k)["items"], json!([]))
    }
    let seller = inspect("s", "seller", "claim");
    let sold = &seller["items"][0];
    assert_eq!(sold["id"], a.order);
    for key in [
        "claim",
        "reviewHistory",
        "buyer",
        "keyId",
        "restrictions",
        "allowedActions",
        "exception",
    ] {
        assert!(sold.get(key).is_none(), "{key}");
    }
    assert!(!seller.to_string().contains("private claim text"));
    let bought = inspect("b", "buyer", "all");
    assert_eq!(bought["claimSlots"], 4);
    assert_eq!(bought["items"][0]["allowedActions"], json!(["withdraw"]));
    assert!(!bought.to_string().contains("specific internal note"));
    review::act(&c, &a.order, "owner", "refunded", "refund", None, ts + 4).unwrap();
    let ver = review::revision(&c, &a.order).unwrap();
    review::operate(
        &c,
        "owner",
        &a.order,
        "resolve_exception",
        "refunded",
        None,
        Some(Uuid::new_v4()),
        Some(ver),
        ts + 5,
    )
    .unwrap();
    assert_eq!(admin("resolved")["items"][0]["id"], a.order);
    assert_eq!(admin("all")["review"]["count"], 0);
    crate::market_reconcile::case_tx(
        &c,
        "token_order_mismatch",
        "token_order",
        &a.order,
        &time(ts + 6).unwrap(),
    )
    .unwrap();
    assert_eq!(admin("finance")["items"][0]["id"], a.order);
    assert_eq!(admin("all")["review"]["count"], 1);
    assert_eq!(admin("resolved")["items"], json!([]));
    assert!(
        control::inspect_ledger(
            &c,
            "owner",
            "admin",
            json!({"review":true,"cursorMs":ts}),
            ts
        )
        .is_err()
    );
}

#[test]
fn a_disabled_seller_blocks_only_its_credit_and_recovers_without_a_second_payment() {
    let c = memory(100);
    let a = strict_attempt(&c);
    seal(&c, &a);
    evidence::settle(&c, &a.order, T + 3000).unwrap();
    let ts = T + 8 * 86400000;
    c.execute("UPDATE users SET status='disabled' WHERE id='s'", [])
        .unwrap();
    assert_eq!(worker::mature_one_batch(&c, ts).unwrap(), 1);
    let blocked = review::admin_state(&c, &a.order).unwrap();
    assert_eq!(blocked["blocked"], "identity");
    assert!(blocked["claimStatus"].is_null());
    assert_eq!(blocked["blockedSince"], ts);
    assert_eq!(worker::mature_one_batch(&c, ts + 59999).unwrap(), 0);
    c.execute("UPDATE users SET status='active' WHERE id='s'", [])
        .unwrap();
    assert_eq!(worker::mature_one_batch(&c, ts + 60000).unwrap(), 1);
    assert_eq!(worker::mature_one_batch(&c, ts + 60001).unwrap(), 0);
    let paid = review::admin_state(&c, &a.order).unwrap();
    assert_eq!(paid["payout"], "credited");
    assert!(paid["closeReason"].is_null());
    assert!(paid["blocked"].is_null());
    assert!(verified_tx(&c, &a.order).unwrap());
}

#[test]
fn incomplete_terminal_cannot_override_a_different_observed_field() {
    let c = memory(500);
    for (n, expected) in [(1000, 51148), (3, 0)] {
        let a = strict_attempt(&c);
        let mut obs = delivery::Observer::default();
        let doc = json!({"status":"completed","output":[{"type":"message","content":[{"text":"ok"}]}],
            "usage":{"output_tokens":n}});
        assert!(obs.document(&serde_json::to_vec(&doc).unwrap()));
        c.execute(
            "UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?2 WHERE id=?1",
            params![a.order, T + 100],
        )
        .unwrap();
        evidence::deliver(&c, &a, &obs, T + 100).unwrap();
        receipt(&c, &a, 1, 1000, T + 200);
        evidence::settle(&c, &a.order, T + 301000).unwrap();
        assert_eq!(billed(&c, &a.order).0, expected);
        if expected == 0 {
            assert_eq!(reason(&c, &a.order).1, "conflicting_receipt");
        }
        assert!(verified_tx(&c, &a.order).unwrap());
    }
}

#[test]
fn a_stop_charges_the_input_and_the_delivered_output_up_to_the_ceiling() {
    let c = memory(1000);
    let t = terms(&c);
    let stop = |output: u64, measured: Option<&str>| {
        let bounds = Bounds {
            input_estimate: 100,
            ..BOUNDS
        };
        let a = start_bounded(&c, "web", &t, &[offer("pool", "share")], T, bounds).unwrap();
        evidence::create(&c, &a.order).unwrap();
        c.execute(
            "UPDATE token_market_attempts SET output_ms=?2 WHERE id=?1",
            params![a.id, T],
        )
        .unwrap();
        c.execute(
            "UPDATE token_market_contracts SET output_estimate=?2,measured=?3 WHERE order_id=?1",
            params![a.order, output, measured],
        )
        .unwrap();
        assert!(cancel_tx(&c, "b", None, &a.order, T).unwrap());
        assert!(verified_tx(&c, &a.order).unwrap());
        (billed(&c, &a.order).0, reason(&c, &a.order).1)
    };
    let price = |fresh_input: u64, cache_read: u64, output: u64| {
        let tokens = ValueTokens {
            fresh_input,
            cache_read,
            output,
            ..Default::default()
        };
        t.units(&tokens, 0).unwrap().0
    };
    // The first purchase of a buyer pays like any other: no comparable
    // order is needed, so stopping early is never a free generation.
    assert_eq!(stop(1, None), (price(100, 0, 1), "stop_estimate".into()));
    assert_eq!(stop(9000, None).0, price(100, 0, 9000));
    assert_eq!(stop(1_000_000, None).0, evidence::STOP_LIMIT);
    let known = encode(&ValueTokens {
        fresh_input: 7,
        cache_read: 900,
        output: 20,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        stop(20, Some(&known)),
        (price(7, 900, 20), "stop_measured".into())
    );
    assert_eq!(stop(9000, Some("null")), (0, "stop_unverified".into()));
}

#[test]
fn a_recorded_usage_without_cached_input_settles_when_the_client_confirms_it() {
    let c = memory(1000);
    let t = terms(&c);
    let deliver = |usage: Value| {
        let a = strict_attempt(&c);
        let mut obs = delivery::Observer::default();
        let doc = json!({"status":"completed","model":MODEL,"usage":usage,
            "output":[{"type":"message","content":[{"text":"ok"}]}]});
        assert!(obs.document(doc.to_string().as_bytes()));
        c.execute("UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?2,deadline_ms=?2+300000 WHERE id=?1",params![a.order,T+100]).unwrap();
        evidence::deliver(&c, &a, &obs, T + 100).unwrap();
        a
    };
    let price = |fresh_input: u64, cache_read: u64| {
        let tokens = ValueTokens {
            fresh_input,
            cache_read,
            output: 1000,
            ..Default::default()
        };
        t.units(&tokens, 0).unwrap().0
    };
    let near = |a: i64, b: i64| (a - b).abs() <= 1;
    // Nobody ever reports a cached count: none was used.
    let a = deliver(json!({"input_tokens":10000,"output_tokens":1000}));
    evidence::settle(&c, &a.order, T + 2100).unwrap();
    assert_eq!(billed(&c, &a.order).0, 0);
    evidence::settle(&c, &a.order, T + 300100).unwrap();
    assert!(near(billed(&c, &a.order).0, price(10000, 0)));
    assert!(verified_tx(&c, &a.order).unwrap());
    // The Client knows better, and is heard as soon as it reports.
    let a = deliver(json!({"input_tokens":10000,"output_tokens":1000}));
    receipt(&c, &a, 1, 1000, T + 150);
    evidence::settle(&c, &a.order, T + 2100).unwrap();
    assert!(near(billed(&c, &a.order).0, price(2000, 8000)));
    assert!(verified_tx(&c, &a.order).unwrap());
}

#[test]
fn a_late_report_ends_the_wait_instead_of_the_full_window() {
    let c = memory(500);
    let a = strict_attempt(&c);
    let mut obs = delivery::Observer::default();
    let doc = json!({"status":"completed","model":MODEL,"output":[{"type":"message","content":[{"text":"ok"}]}]});
    assert!(obs.document(doc.to_string().as_bytes()));
    let at = now();
    c.execute("UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?2,deadline_ms=?2+300000 WHERE id=?1",params![a.order,at]).unwrap();
    evidence::deliver(&c, &a, &obs, at).unwrap();
    let due = || {
        c.query_row(
            "SELECT due_ms FROM token_market_contracts WHERE order_id=?1",
            params![a.order],
            |r| r.get::<_, Option<i64>>(0),
        )
        .unwrap()
    };
    assert_eq!(due(), Some(at + 300_000));
    let log = json!({"requestId":a.id,"operation":"responses","shareId":"share","shareName":"A",
        "providerId":"p","providerName":"provider","appType":"codex","model":MODEL,"requestModel":MODEL,"requestAgent":"",
        "requestedModel":MODEL,"actualModel":MODEL,"actualModelSource":"wire","statusCode":200,"latencyMs":5,
        "inputTokens":2000,"outputTokens":1000,"cacheReadTokens":8000,"cacheCreationTokens":0,"marketObserved":7,
        "userEmail":"token@test.net","usageState":"observed","usageRevision":1,"isStreaming":false,"createdAt":T});
    evidence::record_receipt(&c, "i", &serde_json::from_value(log).unwrap()).unwrap();
    let due = due().unwrap();
    assert!((at + 2_000..at + 10_000).contains(&due));
    evidence::settle(&c, &a.order, due).unwrap();
    assert_eq!(billed(&c, &a.order).0, 51148);
    assert!(verified_tx(&c, &a.order).unwrap());
}

#[test]
fn an_upstream_without_usage_is_billed_by_the_routers_own_count() {
    let c = memory(500);
    let t = terms(&c);
    let a = strict_attempt(&c);
    c.execute(
        "UPDATE token_market_attempts SET permit_source=?2 WHERE id=?1",
        params![a.id, r#"{"requireReceipt":false,"metered":true}"#],
    )
    .unwrap();
    let mut obs = delivery::Observer::new(Api::Chat);
    let text = "word".repeat(500);
    obs.push(format!("data: {}\n\n", json!({"model":MODEL,"choices":[{"index":0,"delta":{"content":text},"finish_reason":"stop"}]})).as_bytes());
    obs.push(b"data: [DONE]\n\n");
    c.execute("UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?2,deadline_ms=?2+300000 WHERE id=?1",params![a.order,T+100]).unwrap();
    evidence::deliver(&c, &a, &obs, T + 100).unwrap();
    // The seller's own figure is not compared, and cannot raise the price.
    let log = json!({"requestId":a.id,"operation":"responses","shareId":"share","shareName":"A",
        "providerId":"p","providerName":"provider","appType":"codex","model":MODEL,"requestModel":MODEL,"requestAgent":"",
        "requestedModel":MODEL,"actualModel":MODEL,"actualModelSource":"wire","statusCode":200,"latencyMs":5,
        "inputTokens":900000,"outputTokens":900000,"cacheReadTokens":0,"cacheCreationTokens":0,"marketObserved":3,
        "userEmail":"token@test.net","usageState":"observed","usageRevision":1,"isStreaming":false,"createdAt":T});
    evidence::record_receipt(&c, "i", &serde_json::from_value(log).unwrap()).unwrap();
    evidence::settle(&c, &a.order, T + 2100).unwrap();
    let expected = t.units(&BOUNDS.estimate(500), 0).unwrap().0;
    assert_eq!(billed(&c, &a.order).0, expected);
    assert!(verified_tx(&c, &a.order).unwrap());
}

fn concurrent_writes<const N: usize, F>(c: &Connection, work: F) -> [Result<()>; N]
where
    F: Fn(&Connection, usize) -> Result<()> + Sync,
{
    use std::sync::Barrier;
    c.pragma_update(None, "journal_mode", "WAL").unwrap();
    let path: String = c
        .query_row(
            "SELECT file FROM pragma_database_list WHERE name='main'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let writers: [Connection; N] = std::array::from_fn(|_| {
        let w = Connection::open(&path).unwrap();
        w.pragma_update(None, "busy_timeout", 10000_i64).unwrap();
        w
    });
    let gate = Barrier::new(N);
    std::thread::scope(|scope| {
        let start = &gate;
        let run = &work;
        let mut i = 0;
        let jobs = writers.map(|w| {
            let slot = i;
            i += 1;
            scope.spawn(move || {
                start.wait();
                atomic(&w, |conn| run(conn, slot))
            })
        });
        jobs.map(|j| j.join().unwrap())
    })
}

#[test]
fn concurrent_claim_and_maturity_decisions_serialize_across_connections() {
    let c = memory(500);
    let t = terms(&c);
    let orders: Vec<_> = (0..6)
        .map(|_| {
            let a = start(&c, &t, &[offer("pool", "share")], T).unwrap();
            atomic(&c, |c| settle_tx(c, &a.order, complete(1000), T)).unwrap();
            a.order
        })
        .collect();
    let now = T + 7 * 86400000;
    for id in &orders[..4] {
        atomic(&c, |c| {
            claim_tx(c, "b", id, "unavailable", "first", now - 1)
        })
        .unwrap();
    }
    let pair = concurrent_writes::<2, _>(&c, |w, i| {
        claim_tx(w, "b", &orders[4 + i], "unavailable", "fifth", now - 1)
    });
    assert_eq!(pair.iter().filter(|r| r.is_ok()).count(), 1, "{pair:?}");
    assert!(pair.iter().any(|x| matches!(
        x,
        Err(AppError::Coded {
            code: "token_claim_limit",
            ..
        })
    )));
    let duplicates = concurrent_writes::<2, _>(&c, |w, _| {
        claim_tx(w, "b", &orders[0], "unavailable", "different", now - 1)
    });
    assert!(duplicates.iter().all(|r| r.is_ok()));
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM token_market_audit WHERE action='claim'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        5
    );
    let id = &orders[0];
    let rev = review::revision(&c, id).unwrap();
    let outcomes = concurrent_writes::<4, _>(&c, |w, i| {
        if i == 3 {
            return payout_tx(w, id, "router", "credited", "matured", now);
        }
        review::operate(
            w,
            "owner",
            id,
            ["refunded", "disputed", "dismiss_claim"][i],
            "checked",
            None,
            Some(Uuid::new_v4()),
            Some(rev),
            now,
        )
        .map(|_| ())
    });
    assert!(outcomes.iter().any(|r| r.is_ok()), "{outcomes:?}");
    assert!(outcomes[..3].iter().filter(|r| r.is_ok()).count() <= 1);
    assert!(!(outcomes[0].is_ok() && outcomes[3].is_ok()));
    let current = review::admin_state(&c, id).unwrap();
    if current["payout"] == "disputed" {
        assert_eq!(current["claimStatus"], "open");
        assert_eq!(current["holdSummary"][0]["kind"], "claim");
    } else {
        assert_ne!(current["claimStatus"], "open");
        assert_eq!(current["holdSummary"], json!([]));
    }
    assert!(verified_tx(&c, id).unwrap());
    for user in ["b", "s"] {
        wallet::reconcile_wallet_tx(&c, user).unwrap();
    }
    assert_eq!(c.query_row("SELECT count(*) FROM (SELECT * FROM token_market_daily EXCEPT SELECT * FROM token_market_daily_rebuilt)",[],|r|r.get::<_,i64>(0)).unwrap(),0);
}

#[test]
fn exact_minimum_and_one_unit_either_side_preserve_other_holds() {
    for delta in [-1i64, 0, 1] {
        let c = memory(20);
        let at = time(T).unwrap();
        wallet::reserve_wallet_tx(
            &c,
            "b",
            "test",
            "other",
            "other",
            MINIMUM - delta,
            None,
            &at,
        )
        .unwrap();
        let first = start(&c, &terms(&c), &[offer("p", "s")], T);
        if delta < 0 {
            assert!(matches!(
                first,
                Err(AppError::Coded {
                    code: "token_market_balance_low",
                    ..
                })
            ));
        } else {
            let a = first.unwrap();
            assert!(matches!(
                start(&c, &terms(&c), &[offer("p", "s")], T),
                Err(AppError::Coded {
                    status: axum::http::StatusCode::TOO_MANY_REQUESTS,
                    code: "token_market_balance_busy",
                    ..
                })
            ));
            atomic(&c, |c| settle_tx(c, &a.order, complete(45000), T)).unwrap();
            assert_eq!(billed(&c, &a.order).1, MINIMUM + delta);
            assert_eq!(
                wallet::wallet_snapshot_tx(&c, "b").unwrap().available_units,
                0
            );
            assert!(verified_tx(&c, &a.order).unwrap());
        }
        assert_eq!(
            wallet::wallet_snapshot_tx(&c, "b").unwrap().held_units,
            MINIMUM - delta
        );
        wallet::reconcile_wallet_tx(&c, "b").unwrap();
    }
}

#[test]
fn zero_and_full_commission_never_require_zero_wallet_postings() {
    let c = memory(500);
    let mut t = terms(&c);
    for bps in [0, 10000] {
        t.commission_bps = bps;
        let a = start(&c, &t, &[offer("p", "s")], T).unwrap();
        let id = &a.order;
        atomic(&c, |c| settle_tx(c, id, complete(1), T)).unwrap();
        let (_, paid, fee) = billed(&c, id);
        assert_eq!(fee, if bps == 0 { 0 } else { paid });
        let prior = wallet::wallet_snapshot_tx(&c, "s").unwrap().available_units;
        atomic(&c, |c| {
            payout_tx(c, id, "router", "credited", "matured", T + 7 * 86400000)
        })
        .unwrap();
        assert_eq!(
            wallet::wallet_snapshot_tx(&c, "s").unwrap().available_units,
            prior + paid - fee
        );
        assert!(verified_tx(&c, id).unwrap());
        assert_eq!(c.query_row("SELECT count(*) FROM market_journal_transactions j JOIN market_journal_postings p ON p.journal_id=j.id WHERE j.source_kind='token_order' AND j.source_id=?1 AND signed_units=0",params![id],|r|r.get::<_,i64>(0)).unwrap(),0);
    }
}

#[test]
fn legacy_final_claims_repair_without_reposting_money_or_inventing_a_ruling() {
    let c = memory(500);
    let t = terms(&c);
    let ts = T + 8 * 86400000;
    for (movement, explanation, actor) in [
        ("credited", "historical_credit", "router"),
        ("refunded", "historical_refund", "owner"),
    ] {
        let id = start(&c, &t, &[offer("pool", "share")], T).unwrap().order;
        atomic(&c, |c| {
            settle_tx(c, &id, complete(1000), T)?;
            c.execute("INSERT INTO token_market_claims(order_id,buyer,reason,created_ms) VALUES(?1,'b','old claim',?2)",params![id,T+1])?;
            post_payout_tx(c, &id, actor, movement, "old flow", ts)
        })
        .unwrap();
        let balances =
            || ["b", "s"].map(|u| wallet::wallet_snapshot_tx(&c, u).unwrap().available_units);
        let before = balances();
        for _ in 0..2 {
            atomic(&c, |c| review::check(c, &id, ts + 100)).unwrap();
        }
        assert_eq!(balances(), before);
        assert_eq!(
            review::admin_state(&c, &id).unwrap()["closeReason"],
            explanation
        );
        assert_eq!(c.query_row("SELECT count(*) FROM token_market_audit WHERE subject=?1 AND action='repair_claim'",params![id],|r|r.get::<_,i64>(0)).unwrap(),1);
        assert!(verified_tx(&c, &id).unwrap());
    }
}

#[test]
fn review_alert_tracks_all_live_causes_and_recovers_once() {
    let c = memory(500);
    let a = strict_attempt(&c);
    let id = &a.order;
    seal(&c, &a);
    evidence::settle(&c, id, T + 3000).unwrap();
    let alerts = || {
        c.prepare(
            "SELECT transition FROM operator_alert_signal_outbox
            WHERE kind='market_token_review_due' AND entity_id=?1 ORDER BY rowid",
        )
        .unwrap()
        .query_map(params![id], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<crate::db::Result<Vec<_>>>()
        .unwrap()
    };
    claim_tx(&c, "b", id, "unavailable", "check", T + 4000).unwrap();
    let ts = T + 8 * 86400000;
    review::act(&c, id, "owner", "dismiss_claim", "seen", None, ts + 1).unwrap();
    review::blocked(&c, id, "identity", ts).unwrap();
    assert_eq!(alerts(), ["firing"]);
    for _ in 0..2 {
        review::reminders(&c, ts + 86400000).unwrap();
    }
    assert_eq!(alerts(), ["firing", "firing"]);
    payout_tx(&c, id, "router", "credited", "matured", ts + 86400001).unwrap();
    assert_eq!(alerts(), ["firing", "firing", "resolved"]);
    assert!(verified_tx(&c, id).unwrap());
}

#[test]
fn changing_an_exception_fences_old_actions_until_the_last_hold_is_released() {
    let c = memory(500);
    let a = strict_attempt(&c);
    let id = &a.order;
    seal(&c, &a);
    evidence::settle(&c, id, T + 3000).unwrap();
    evidence::exception(&c, id, "reconciliation_required", T + 4000).unwrap();
    let old = review::revision(&c, id).unwrap();
    evidence::exception(&c, id, "late_usage_conflict", T + 4000).unwrap();
    let current = review::revision(&c, id).unwrap();
    assert!(current > old);
    let decide = |v| {
        atomic(&c, |c| {
            review::operate(
                c,
                "owner",
                id,
                "resolve_exception",
                "verified",
                None,
                Some(Uuid::new_v4()),
                Some(v),
                T + 5000,
            )
        })
    };
    assert!(decide(old).is_err());
    decide(current).unwrap();
    let cleared = || {
        c.query_row(
            "SELECT count(*) FROM operator_alert_signal_outbox
        WHERE kind='market_token_review_due' AND entity_id=?1 AND transition='resolved'",
            params![id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(cleared(), 0);
    let r = review::admin_state(&c, id).unwrap();
    let hold = r["holdSummary"][0]["id"].as_str().unwrap();
    review::act(&c, id, "owner", "pending", "verified", Some(hold), T + 5001).unwrap();
    assert_eq!(cleared(), 1);
    payout_tx(&c, id, "router", "credited", "matured", T + 8 * 86400000).unwrap();
    assert_eq!(cleared(), 1);
    assert!(verified_tx(&c, id).unwrap());
}

#[test]
fn a_restart_releases_only_the_orders_it_interrupted() {
    let c = memory(1000);
    let old = strict_attempt(&c);
    let sent = strict_attempt(&c);
    seal(&c, &sent);
    let fresh = start(&c, &terms(&c), &[offer("pool", "share")], T + 10).unwrap();
    worker::release(&c, T + 10).unwrap();
    let status = |id: &str| reason(&c, id);
    assert_eq!(
        status(&old.order),
        ("interrupted".into(), "router_restarted".into())
    );
    assert_eq!(billed(&c, &old.order), (0, 0, 0));
    // A delivered answer keeps waiting for its usage.
    assert_eq!(status(&sent.order).0, "awaiting_usage");
    assert_eq!(status(&fresh.order).0, "active");
}
#[test]
fn a_replacement_waits_beside_the_live_listing_until_the_client_answers() {
    let c = memory(500);
    let add = |op: &str, applied: Option<i64>| {
        c.execute(
            "INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms)
             VALUES(?1,'s','i','o','u','m','p','[]',1,?2)",
            params![op, applied],
        )
    };
    let live = || -> Vec<(String, Option<String>)> {
        c.prepare("SELECT operation,reason FROM token_market_listings WHERE retired_ms IS NULL ORDER BY operation")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<crate::db::Result<_>>()
            .unwrap()
    };
    add("live", Some(1)).unwrap();
    add("next", None).unwrap();
    // One of each: a second draft or a second live listing is refused.
    assert!(add("other", None).is_err());
    assert!(add("other", Some(2)).is_err());
    c.execute(
        "INSERT INTO share_edit_requests(id,share_id,installation_id,owner_email,revision,status,patch_json,created_by_email,created_at,updated_at)
         VALUES('next','s','i','o',1,'pending','{}','o','','')",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE share_edit_requests SET status='rejected' WHERE id='next'",
        [],
    )
    .unwrap();
    assert_eq!(live(), [("live".into(), None)]);
}
#[test]
fn a_repeated_mismatched_receipt_is_recorded_once() {
    let c = memory(500);
    let a = strict_attempt(&c);
    let log: crate::models::ShareRequestLogEntry = serde_json::from_value(json!({
        "requestId":a.id,"shareId":"someone-else","shareName":"","userEmail":"token@router.test",
        "providerId":"","providerName":"","appType":"codex","model":MODEL,"requestModel":MODEL,
        "requestAgent":"","requestedModel":MODEL,"actualModel":"","actualModelSource":"",
        "statusCode":200,"latencyMs":1,"inputTokens":0,"outputTokens":0,"cacheReadTokens":0,
        "cacheCreationTokens":0,"isStreaming":false,"createdAt":1
    }))
    .unwrap();
    for _ in 0..3 {
        evidence::record_receipt(&c, "other", &log).unwrap();
    }
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM token_market_audit WHERE action='rejected_receipt'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

/// A decision made with a trace, whether or not it found a Share.
fn traced(
    c: &Connection,
    t: &pricing::Terms,
    offers: &[Offer],
    may_wait: bool,
    confirm: &dyn Fn(&Offer) -> Result<bool>,
) -> (Result<Attempt>, Vec<Candidate>) {
    let trace = Trace::default();
    let result = atomic(c, |c| {
        let id = pending(c, t, T)?;
        let options = Options {
            may_wait,
            trace: Some(&trace),
            ..Default::default()
        };
        select_tx(c, &id, offers, None, T, options, confirm)
    });
    (result, trace.into_inner())
}

#[test]
fn a_decision_names_every_share_and_survives_the_rollback() {
    let c = memory(500);
    let t = terms(&c);
    let mut full = offer("full", "full");
    full.router_active = full.share_limit;
    let resting = offer("resting", "resting");
    rest(&c, "resting", T + 60_000);
    let mut dear = offer("dear", "dear");
    dear.coefficient_ppm = 300_000;
    // The cheapest is asked first.
    let mut gone = offer("gone", "gone");
    gone.coefficient_ppm -= 1;
    let offers = [dear, full.clone(), resting, gone, offer("a", "a")];
    let (result, seen) = traced(&c, &t, &offers, false, &|o| Ok(o.share != "gone"));
    assert_eq!(result.unwrap().offer.share, "a");
    let states: Vec<_> = seen.iter().map(|x| (x.share.as_str(), x.state)).collect();
    assert_eq!(
        states,
        [
            ("dear", "ready"),
            ("full", "busy"),
            ("resting", "cooldown"),
            ("gone", "seller"),
            ("a", "chosen")
        ]
    );
    assert_eq!(seen[1].reason.as_deref(), Some("share_busy"));
    assert_eq!(seen[2].until, Some(T + 60_000));

    // A refused request leaves no order, but still says why.
    let count = |c: &Connection| {
        c.query_row("SELECT count(*) FROM token_market_orders", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    let before = count(&c);
    let (result, seen) = traced(&c, &t, &[full], false, &any);
    assert!(result.is_err());
    assert_eq!((seen.len(), seen[0].state), (1, "busy"));
    assert_eq!(count(&c), before);
}

#[test]
fn the_survey_lists_shares_in_dispatch_order() {
    let c = memory(500);
    let t = terms(&c);
    let mut cheap = offer("cheap", "cheap");
    cheap.coefficient_ppm = 50_000;
    cheap.router_active = cheap.share_limit;
    let mut dear = offer("dear", "dear");
    dear.coefficient_ppm = 300_000;
    let offers = [dear, offer("a", "a"), offer("b", "b"), cheap];
    let order = || {
        survey(&c, &offers, MODEL, T)
            .unwrap()
            .into_iter()
            .map(|(_, x)| (x.share, x.state))
            .collect::<Vec<_>>()
    };
    let named = |v: &[(&str, &'static str)]| {
        v.iter()
            .map(|(s, state)| (s.to_string(), *state))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        order(),
        named(&[
            ("cheap", "busy"),
            ("a", "ready"),
            ("b", "ready"),
            ("dear", "ready")
        ])
    );
    // The next request goes to the Share shown first among those ready.
    assert_eq!(start(&c, &t, &offers, T).unwrap().offer.share, "a");
    assert_eq!(order()[1].0, "b");
}

fn put_order(c: &Connection, owner: &str, shares: &[&str]) {
    c.execute(
        "INSERT INTO token_market_route_orders VALUES(?1,?2,?3,1,?4,'owner')
         ON CONFLICT(model,owner) DO UPDATE SET shares_json=?3",
        params![MODEL, owner, encode(&shares).unwrap(), T],
    )
    .unwrap();
}

#[test]
fn the_owners_order_takes_new_conversations_from_top_to_bottom() {
    let c = memory(5000);
    let t = terms(&c);
    let mut dear = offer("dear", "dear");
    dear.coefficient_ppm = 300_000;
    let (a, b) = (offer("a", "a"), offer("b", "b"));
    // Nobody put it in the list. It still goes by its price.
    let mut fresh = offer("fresh", "fresh");
    fresh.coefficient_ppm = 200_000;
    let names = |offers: &[Offer]| {
        survey(&c, offers, MODEL, T)
            .unwrap()
            .into_iter()
            .map(|(i, x)| {
                assert_eq!(offers[i].share, x.share);
                x.share
            })
            .collect::<Vec<_>>()
    };
    let all = [a.clone(), b.clone(), dear.clone(), fresh.clone()];
    assert_eq!(names(&all), ["a", "b", "fresh", "dear"]);
    put_order(&c, SITE, &["b", "dear", "a"]);
    assert_eq!(names(&all), ["b", "fresh", "dear", "a"]);
    // A seller's order counts for nothing next to it.
    put_order(&c, "s", &["a", "b"]);
    assert_eq!(names(&all), ["b", "fresh", "dear", "a"]);

    let why = |a: &Attempt| {
        c.query_row(
            "SELECT decision_json->>'reason' FROM token_market_attempts WHERE id=?1",
            params![a.id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    // No turns: the first one keeps getting the new conversations.
    for _ in 0..2 {
        let next = start(&c, &t, &all, T).unwrap();
        assert_eq!(next.offer.share, "b");
        assert_eq!(why(&next), "order");
    }
    // A full Share gets a moment, as always when the next one costs more.
    // After that the next in line takes over, even though `a` is cheaper.
    let mut full = b.clone();
    full.router_active = full.share_limit;
    let left = [full, dear.clone(), a.clone()];
    let (result, _) = traced(&c, &t, &left, true, &any);
    assert_eq!(result.unwrap_err().code(), Some(WAIT));
    let (result, _) = traced(&c, &t, &left, false, &any);
    assert_eq!(result.unwrap().offer.share, "dear");
    // Back to automatic.
    put_order(&c, SITE, &[]);
    put_order(&c, "s", &[]);
    assert_ne!(why(&start(&c, &t, &all, T).unwrap()), "order");
}

#[test]
fn a_seller_only_orders_their_own_shares_and_overtakes_nobody() {
    let c = memory(5000);
    let t = terms(&c);
    let (a, b) = (offer("a", "a"), offer("b", "b"));
    let mut other = offer("other", "other");
    other.seller = "s2".into();
    let names = |offers: &[Offer]| {
        survey(&c, offers, MODEL, T)
            .unwrap()
            .into_iter()
            .map(|(_, x)| x.share)
            .collect::<Vec<_>>()
    };
    let all = [a.clone(), b.clone(), other.clone()];
    assert_eq!(names(&all), ["a", "b", "other"]);
    put_order(&c, "s", &["b", "a"]);
    assert_eq!(names(&all), ["b", "a", "other"]);
    // Once it has work, its idle neighbour does not jump the queue for it.
    assert_eq!(start(&c, &t, &all, T).unwrap().offer.share, "b");
    assert_eq!(names(&all), ["other", "b", "a"]);
    // Putting the dear one first does not bring it before a cheaper seller.
    let mut dear = a.clone();
    dear.coefficient_ppm = 300_000;
    put_order(&c, "s", &["a", "b"]);
    assert_eq!(names(&[dear, b, other]), ["other", "a", "b"]);
    // Nobody orders the Shares of someone else.
    put_order(&c, "s", &[]);
    put_order(&c, "s2", &["b", "a", "other"]);
    let before = names(&all);
    put_order(&c, "s2", &[]);
    assert_eq!(names(&all), before);
}

#[test]
fn an_order_leaves_a_running_conversation_where_it_is() {
    let c = memory(5000);
    let t = terms(&c);
    let input = [hash("1")];
    let offers = [offer("a", "a"), offer("b", "b")];
    let ask = || {
        atomic(&c, |c| {
            let order = pending(c, &t, T)?;
            let session = Session {
                key: "k",
                input: &input,
                home: "chat",
            };
            select_tx(
                c,
                &order,
                &offers,
                Some(session),
                T,
                Options::default(),
                &any,
            )
        })
        .unwrap()
        .offer
        .share
    };
    assert_eq!(ask(), "a");
    put_order(&c, SITE, &["b", "a"]);
    assert_eq!(ask(), "a");
}

/// Seller `s2` serves [`MODEL`] with this usage finding.
fn inflated(c: &Connection, burn: Option<f64>) -> Offer {
    usage_check::test_finding(c, "token", "s2", "codex_oauth", MODEL, burn);
    let mut offer = offer("bad", "bad");
    offer.seller = "s2".into();
    offer
}

#[test]
fn a_usage_finding_only_moves_a_seller_down_the_order() {
    let c = memory(5000);
    let t = terms(&c);
    let good = offer("good", "good");
    let names = |offers: &[Offer]| {
        let rows = survey(&c, offers, MODEL, T).unwrap();
        rows.into_iter().map(|(_, x)| x.share).collect::<Vec<_>>()
    };
    let facts = |a: &Attempt| {
        let (decision, terms, reserve) = c
            .query_row(
                "SELECT a.decision_json,o.terms_json,o.reserve_units FROM token_market_attempts a
                 JOIN token_market_orders o ON o.id=a.order_id WHERE a.id=?1",
                params![a.id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .unwrap();
        let decision: Value = decode(&decision).unwrap();
        (decision, terms, reserve)
    };
    // The same price, and the first in name order.
    let bad = inflated(&c, None);
    assert_eq!(names(&[good.clone(), bad.clone()]), ["bad", "good"]);
    let honest = start(&c, &t, &[bad.clone()], T).unwrap();
    let (decision, honest_terms, honest_reserve) = facts(&honest);
    assert!(decision.get("burnMilli").is_none());
    assert_eq!(decision["lowestPpm"], 100_000);
    settle_tx(&c, &honest.order, complete(5000), T).unwrap();

    inflated(&c, Some(2.));
    let both = [bad.clone(), good.clone()];
    assert_eq!(names(&both), ["good", "bad"]);
    // 20% cheaper does not make up for twice the use. 60% does.
    let mut cheap = bad.clone();
    cheap.coefficient_ppm = 80_000;
    assert_eq!(names(&[cheap.clone(), good.clone()]), ["good", "bad"]);
    let first = start(&c, &t, &[cheap.clone(), good.clone()], T).unwrap();
    assert_eq!(first.offer.share, "good");
    let (decision, ..) = facts(&first);
    assert!(decision.get("burnMilli").is_none());
    assert_eq!(
        (&decision["lowestPpm"], &decision["aboveLowest"]),
        (&json!(100_000), &json!(false))
    );
    cheap.coefficient_ppm = 40_000;
    assert_eq!(names(&[cheap, good.clone()]), ["bad", "good"]);

    // Busy: one short wait as for any dearer seller, then the other one serves.
    let mut full = good.clone();
    full.router_active = full.share_limit;
    let (waits, _) = traced(&c, &t, &[bad.clone(), full.clone()], true, &any);
    assert_eq!(waits.unwrap_err().code(), Some(WAIT));
    let (served, seen) = traced(&c, &t, &[bad.clone(), full], false, &any);
    assert_eq!(served.unwrap().offer.share, "bad");
    let burns: Vec<_> = seen
        .iter()
        .map(|x| (x.share.as_str(), x.burn_milli))
        .collect();
    assert_eq!(burns, [("bad", Some(2000)), ("good", None)]);
    // Resting: at once.
    rest(&c, "good", T + 60_000);
    let (served, _) = traced(&c, &t, &both, true, &any);
    let served = served.unwrap();
    assert_eq!(served.offer.share, "bad");
    rest(&c, "good", 0);

    // Terms, reserve and charge are those of the list price.
    let (decision, terms_json, reserve) = facts(&served);
    assert_eq!(decision["burnMilli"], 2000);
    assert_eq!(decision["coefficientPpm"], 100_000);
    assert_eq!((terms_json, reserve), (honest_terms, honest_reserve));
    c.execute(
        "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
        params![served.id, T],
    )
    .unwrap();
    settle_tx(&c, &served.order, complete(5000), T).unwrap();
    assert_eq!(billed(&c, &served.order), billed(&c, &honest.order));
    // The finding ends, and so does its effect.
    inflated(&c, None);
    assert!(
        survey(&c, &both, MODEL, T)
            .unwrap()
            .iter()
            .all(|(_, x)| x.burn_milli.is_none())
    );
}

#[test]
fn a_usage_finding_respects_the_hand_set_order_running_conversations_and_price_caps() {
    let c = memory(5000);
    let t = terms(&c);
    let bad = inflated(&c, None);
    let input = [hash("1")];
    let ask = |offers: &[Offer]| {
        atomic(&c, |c| {
            let order = pending(c, &t, T)?;
            let session = Session {
                key: "k",
                input: &input,
                home: "chat",
            };
            let options = Options {
                may_wait: true,
                ..Default::default()
            };
            select_tx(c, &order, offers, Some(session), T, options, &any)
        })
    };
    let both = [bad.clone(), offer("good", "good")];
    assert_eq!(ask(&[bad.clone()]).unwrap().offer.share, "bad");
    inflated(&c, Some(5.));
    // The conversation stays, without a wait.
    assert_eq!(ask(&both).unwrap().offer.share, "bad");
    assert_eq!(start(&c, &t, &both, T).unwrap().offer.share, "good");
    // A price cap is about the list price.
    catalog(&c);
    let mut r = rules(None, "total");
    r.scope = None;
    r.max_coefficient_ppm = Some(Some(100_000));
    let (key, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", r, T).unwrap();
    let capped = start_as(&c, &key, &t, std::slice::from_ref(&bad), T).unwrap();
    assert_eq!(capped.offer.share, "bad");
    // The site owner put it first. It stays first, and nobody waits for that.
    put_order(&c, SITE, &["bad", "good"]);
    let rows = survey(&c, &both, MODEL, T).unwrap();
    assert_eq!(rows[0].1.share, "bad");
    assert_eq!(rows[0].1.burn_milli, Some(5000));
    let (first, _) = traced(&c, &t, &both, true, &any);
    assert_eq!(first.unwrap().offer.share, "bad");
}

#[test]
fn a_supplier_has_a_factor_only_when_every_open_seller_has_one() {
    let c = memory(500);
    let bad = inflated(&c, Some(3.));
    let mut worse = offer("worse", "worse");
    worse.seller = "s3".into();
    usage_check::test_finding(&c, "token", "s3", "codex_oauth", MODEL, Some(6.));
    let burns = usage_check::Burns::read(&c, "token").unwrap();
    let burn = |offers: Vec<Offer>, open: &[(usize, bool)]| {
        supply::Projection {
            offers,
            open: open.to_vec(),
            ..Default::default()
        }
        .burn(&burns, "codex_oauth", MODEL)
    };
    let all = vec![worse, bad, offer("good", "good")];
    assert_eq!(burn(all.clone(), &[(0, true), (1, true), (2, true)]), None);
    assert_eq!(burn(all.clone(), &[(0, true), (1, true)]), Some(3000));
    // The one without a finding has no free slot, so it cannot help now.
    assert_eq!(burn(all.clone(), &[(0, true), (2, false)]), Some(6000));
    assert_eq!(burn(all, &[]), None);
}

#[test]
fn the_panel_pages_and_filters_requests() {
    let c = memory(500);
    let t = terms(&c);
    let list = |filter: Value| {
        panel::orders(&c, &decode(&filter.to_string()).unwrap(), None, T + 60_000)
            .unwrap()
            .into_iter()
            .map(|v| v["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let (a, b) = (offer("a", "a"), offer("b", "b"));
    let good = start(&c, &t, &[a.clone()], T).unwrap();
    finish_tx(
        &c,
        &good.id,
        Effect::Success,
        "completed",
        Some(200),
        0,
        T + 9,
    )
    .unwrap();
    settle_tx(&c, &good.order, complete(10), T + 9).unwrap();
    // The first Share was full, the second one answered.
    let moved = start(&c, &t, &[a.clone()], T + 1).unwrap();
    finish_tx(
        &c,
        &moved.id,
        Effect::Share,
        "share_busy",
        Some(409),
        0,
        T + 2,
    )
    .unwrap();
    allocate_tx(&c, &moved.order, &[a, b.clone()], None, T + 2, &any).unwrap();
    // Sent a minute ago and silent since.
    let silent = start(&c, &t, &[b], T + 3).unwrap();
    c.execute(
        "UPDATE token_market_attempts SET dispatched_ms=NULL WHERE id=?1",
        params![silent.id],
    )
    .unwrap();
    assert_eq!(
        list(json!({})),
        [&silent.order, &moved.order, &good.order].map(Clone::clone)
    );
    assert_eq!(
        list(json!({"problem":true})),
        [&silent.order, &moved.order].map(Clone::clone)
    );
    assert_eq!(
        list(json!({"share":"a"})),
        [&moved.order, &good.order].map(Clone::clone)
    );
    let page = |id: &str| json!({"before":format!("{}-{id}",T+1)});
    assert_eq!(list(page(&moved.order)), [good.order.clone()]);
    assert_eq!(list(page("r7")), [good.order.clone()]);
    assert!(panel::orders(&c, &decode(r#"{"before":"x"}"#).unwrap(), None, T).is_err());
    assert_eq!(list(json!({"account":"b"})), list(json!({"share":"b"})));
    assert!(list(json!({"buyer":"nobody"})).is_empty());
    let one = panel::orders(
        &c,
        &panel::Filter::default(),
        Some(&[good.order.clone()]),
        T,
    );
    assert_eq!(one.unwrap().len(), 1);

    let (stats, flows) = panel::traffic(&c, T).unwrap();
    assert_eq!(stats["orders"], 3);
    assert_eq!(
        (&stats["succeeded"], &stats["judged"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(
        (&stats["active"], &stats["switched"]),
        (&json!(2), &json!(1))
    );
    let share = |id: &str| flows.iter().find(|f| f["shareId"] == id).unwrap();
    assert_eq!(
        (&share("a")["attempts"], &share("a")["failed"]),
        (&json!(2), &json!(1))
    );
    assert_eq!(
        (&share("b")["attempts"], &share("b")["active"]),
        (&json!(2), &json!(2))
    );
}

#[test]
fn buyers_and_accounts_show_the_same_traffic_from_both_ends() {
    use crate::metrics::market_accounts::{AccountEvent, Affinity, BuyerTotals, Pair};
    let pair = |buyer: &str, pool: &str, share: &str, attempts| Pair {
        buyer: buyer.into(),
        pool: pool.into(),
        share: share.into(),
        supplier: Some("codex".into()),
        attempts,
        first_ms: T,
        last_ms: T + attempts,
    };
    let view = Affinity {
        // One account may back two Shares.
        pairs: vec![
            pair("u", "p", "a", 5),
            pair("u", "p", "b", 2),
            pair("u", "q", "c", 1),
            pair("v", "p", "a", 9),
        ],
        buyers: [
            (
                "u".to_owned(),
                BuyerTotals {
                    requests: 8,
                    peak_day: 2,
                    ..Default::default()
                },
            ),
            (
                "v".to_owned(),
                BuyerTotals {
                    requests: 9,
                    peak_day: 1,
                    ..Default::default()
                },
            ),
        ]
        .into(),
        ..Default::default()
    };
    let event = |pool: &str, dismissed_ms| AccountEvent {
        id: 1,
        pool: pool.into(),
        kind: "banned".into(),
        source: "order".into(),
        first_ms: T,
        last_ms: T,
        signals: 1,
        share: "z".into(),
        supplier: None,
        order_id: None,
        http: None,
        code: None,
        note: None,
        dismissed_ms,
    };
    let events = [event("gone", None), event("q", Some(T))];
    let (buyers, accounts) = panel::people(&view, &events, &[("u".into(), "7".into())].into());
    assert_eq!(
        (
            &buyers[0]["id"],
            &buyers[0]["accounts"],
            &buyers[0]["paidUnits"]
        ),
        (&json!("u"), &json!(2), &json!("7"))
    );
    assert_eq!(
        buyers[0]["partners"][0],
        json!({"id":"p","attempts":7,"lastMs":T+5})
    );
    let seen: Vec<_> = accounts
        .iter()
        .map(|a| {
            (
                a["id"].as_str().unwrap(),
                a["users"].as_i64().unwrap(),
                a["events"].as_i64().unwrap(),
            )
        })
        .collect();
    // Trouble first, even without traffic. A false alarm does not count.
    assert_eq!(seen, [("gone", 0, 1), ("p", 2, 0), ("q", 1, 0)]);
    assert_eq!(accounts[0]["shares"], json!(["z"]));
    assert_eq!(accounts[1]["shares"], json!(["a", "b"]));
    assert_eq!(accounts[1]["partners"][0]["id"], "v");
}

#[test]
fn a_buyer_stays_within_a_few_accounts() {
    let c = memory(500);
    let t = terms(&c);
    let ask = |offers: &[Offer], at: i64, may_wait: bool, closed: bool| {
        atomic(&c, |c| {
            let order = pending(c, &t, at)?;
            let options = Options {
                may_wait,
                closed,
                ..Default::default()
            };
            let a = select_tx(c, &order, offers, None, at, options, &any)?;
            finish_tx(c, &a.id, Effect::Neutral, "x", None, 0, at)?;
            settle_tx(c, &order, Outcome::Failed("x"), at)?;
            Ok(a.offer.pool)
        })
    };
    let all: Vec<_> = (0..9)
        .map(|i| offer(&i.to_string(), &i.to_string()))
        .collect();
    let spread = |offers: &[Offer], at| {
        (0..12)
            .map(|_| ask(offers, at, false, false).unwrap())
            .collect::<BTreeSet<_>>()
    };
    let own = spread(&all[..8], T);
    assert_eq!(own.len(), 3);
    // A new account on the market changes nothing for an active buyer.
    assert_eq!(spread(&all, T), own);
    let without = |gone: &BTreeSet<String>| {
        all.iter()
            .filter(|o| !gone.contains(&o.pool))
            .cloned()
            .collect::<Vec<_>>()
    };
    let crowd = |busy: &BTreeSet<String>| {
        let mut list = all.clone();
        for o in list.iter_mut().filter(|o| busy.contains(&o.pool)) {
            o.router_active = o.share_limit;
        }
        list
    };
    // All full: a moment of patience, then a borrowed one, always the same.
    let wait = ask(&crowd(&own), T, true, false).unwrap_err();
    assert_eq!(wait.code(), Some(scheduler::WAIT));
    let fourth = ask(&crowd(&own), T, false, false).unwrap();
    assert!(!own.contains(&fourth));
    assert_eq!(ask(&crowd(&own), T, false, false).unwrap(), fourth);
    assert_eq!(spread(&all, T), own);
    // Suspects get nobody new for an account they lost.
    let mut met = own.clone();
    met.insert(fourth);
    assert!(ask(&without(&met), T, false, true).is_err());
    met.insert(ask(&without(&met), T, false, false).unwrap());
    assert_eq!(met.len(), 5);
    let trace = Trace::default();
    let refused = atomic(&c, |c| {
        let id = pending(c, &t, T)?;
        let options = Options {
            trace: Some(&trace),
            ..Default::default()
        };
        select_tx(c, &id, &without(&met), None, T, options, &any)
    });
    assert_eq!(
        refused.unwrap_err().code(),
        Some("model_temporarily_unavailable")
    );
    assert!(trace.borrow().iter().all(|x| x.state == "reach"));
    // Another supplier has its own count, and a day later it starts afresh.
    let mut other = offer("other", "other");
    other.binding.provider_type = "codex".into();
    assert_eq!(ask(&[other], T, false, false).unwrap(), "other");
    assert!(ask(&without(&met), T + 86_400_001, false, false).is_ok());
}

fn pdf_request() -> request::Request {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let pages = (1..=10)
        .map(|i| format!("{i} 0 obj <</Type/Page>> endobj\n"))
        .collect::<String>();
    let data = STANDARD.encode(format!("%PDF-1.7\n{pages}%%EOF"));
    request::parse(
        json!({"model":MODEL,"input":[{"role":"user","content":[
            {"type":"input_text","text":"read"},
            {"type":"input_file","file_data":format!("data:application/pdf;base64,{data}")}
        ]}]})
        .to_string()
        .as_bytes(),
    )
    .unwrap()
}

#[test]
fn pdf_preference_respects_capacity_key_prices_and_previous_attempts() {
    let c = memory(1000);
    catalog(&c);
    let t = terms(&c);
    let req = pdf_request();
    let options = Options {
        prefer_pdf: req.needs_pdf(),
        ..Default::default()
    };
    let mut rules = rules(None, "total");
    rules.scope = None;
    rules.max_coefficient_ppm = Some(Some(100_000));
    let (key, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", rules, T).unwrap();
    let cheap = offer("cheap", "a");
    let mut reader = offer("reader", "b");
    reader.binding.provider_type = "codex".into();
    reader.coefficient_ppm = 200_000;
    for (key, busy) in [("web", false), ("web", true), (key.as_str(), false)] {
        reader.router_active = if busy { reader.share_limit } else { 0 };
        let offers = [cheap.clone(), reader.clone()];
        atomic(&c, |c| {
            let id = begin_tx(
                c,
                &Purchase {
                    api: req.api,
                    buyer: "b",
                    key,
                    idem: &Uuid::new_v4().to_string(),
                    hash: "hash",
                    model: MODEL,
                    terms: &t,
                    deadline: T + 60_000,
                    bounds: req.bounds,
                },
                T,
            )?;
            let first = select_tx(c, &id, &offers, None, T, options, &any)?;
            if busy || key != "web" {
                assert_eq!(first.offer.pool, "cheap");
            } else {
                assert_eq!(first.offer.pool, "reader");
                finish_tx(
                    c,
                    &first.id,
                    Effect::Neutral,
                    "capacity",
                    Some(429),
                    0,
                    T + 1,
                )?;
                let next = select_tx(c, &id, &offers, None, T + 1, options, &any)?;
                assert_eq!(next.offer.pool, "cheap");
            }
            settle_tx(c, &id, Outcome::Failed("capacity"), T + 2)
        })
        .unwrap();
    }
}

#[test]
fn pdf_page_usage_settles_and_only_replaced_files_enter_comparisons() {
    let c = memory(1000);
    let req = pdf_request();
    let mut obs = delivery::Observer::default();
    assert!(obs.document(
        br#"{"status":"completed","output":[{"type":"message","content":[{"text":"abcd"}]}]}"#
    ));
    for (supplier, expected) in [("codex", true), ("codex_oauth", false)] {
        let mut o = offer(supplier, supplier);
        o.binding.provider_type = supplier.into();
        let a = start_bounded(&c, "web", &terms(&c), &[o], T, req.bounds).unwrap();
        let mut doc = req.for_account(a.foreign_items);
        let (_, sent) = req.prepare_files(&mut doc, a.offer.binding.supplier());
        assert_eq!(sent, expected);
        let input = usage_check::Input::for_order(&doc, sent.then_some(req.bounds.input_estimate));
        input.record_order(&c, &a, &obs, T).unwrap();
        let observed: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM usage_observations WHERE market='token' AND request_id=?1)",
            params![a.order], |r| r.get(0)).unwrap();
        assert_eq!(observed, !expected);
        let tokens = ValueTokens {
            fresh_input: if sent { 10 * 4_568 + 1 } else { 60 },
            output: 1,
            ..Default::default()
        };
        atomic(&c, |c| {
            settle_tx(c, &a.order, Outcome::Complete(tokens), T + 1)
        })
        .unwrap();
        assert_eq!(reason(&c, &a.order).0, "success");
        let ledger =
            control::inspect_ledger(&c, "b", "buyer", json!({"id":a.order}), T + 2).unwrap();
        let estimate = &ledger["items"][0]["routerEstimate"];
        assert_eq!(estimate["output"], 1);
        if sent {
            assert_eq!(estimate["input"], req.bounds.input_estimate);
        } else {
            assert!(estimate["input"].as_u64().unwrap() < 200);
        }
    }
}

#[test]
fn usage_comparison_and_advisory_review_leave_each_charge_and_refund_unchanged() {
    let run = |compare: bool, refund: bool| {
        let c = memory(100);
        let a = start(&c, &terms(&c), &[offer("p", "a")], T).unwrap();
        let amount = ValueTokens {
            fresh_input: 2_000,
            cache_read: 8_000,
            output: 1000,
            ..Default::default()
        };
        if compare {
            let input = usage_check::Input::new(&json!({"input":"a"}));
            let mut obs = delivery::Observer::default();
            assert!(obs.document(br#"{"status":"completed","output":[{"type":"message","content":[{"text":"abcd"}]}]}"#));
            input.record_order(&c, &a, &obs, T).unwrap();
            assert_eq!(c.query_row("SELECT output_count FROM usage_observations WHERE market='token' AND request_id=?1",params![a.order],|r|r.get::<_,i64>(0)).unwrap(),1);
        }
        atomic(&c, |c| settle_tx(c, &a.order, Outcome::Complete(amount), T)).unwrap();
        if compare {
            atomic(&c, |c| {
                evidence::comparison(c, &a.order, "usage_input_high", &json!({}), T + 1)
            })
            .unwrap();
            let state = review::admin_state(&c, &a.order).unwrap();
            assert_eq!(state["openException"], 1);
            assert_eq!(state["holdSummary"], json!([]));
            assert_eq!(state["payout"], "pending");
        }
        assert!(verified_tx(&c, &a.order).unwrap());
        let paid = billed(&c, &a.order);
        assert_eq!(paid.0, 51_148);
        let buyer = wallet::wallet_snapshot_tx(&c, "b").unwrap().posted_units;
        let apply = |state, at| {
            atomic(&c, |c| {
                payout_tx(
                    c,
                    &a.order,
                    if state == "credited" {
                        "router"
                    } else {
                        "owner"
                    },
                    state,
                    "review",
                    at,
                )
            })
            .unwrap()
        };
        if refund {
            apply("disputed", T + 2);
            apply("refunded", T + 3);
        } else {
            apply("credited", T + MATURITY_MS);
        }
        (
            paid,
            buyer,
            wallet::wallet_snapshot_tx(&c, "b").unwrap().posted_units,
            wallet::wallet_snapshot_tx(&c, "s").unwrap().available_units,
        )
    };
    for refund in [true, false] {
        assert_eq!(run(false, refund), run(true, refund));
    }
}

fn claimed_order(c: &Connection, ts: i64) -> String {
    let a = start(c, &terms(c), &[offer("p", "share")], ts).unwrap();
    atomic(c,|c|{
        c.execute("UPDATE token_market_attempts SET output_ms=?2 WHERE id=?1",params![a.id,ts+15])?;
        settle_tx(c,&a.order,complete(100),ts+100)?;
        c.execute("INSERT INTO usage_observations(market,request_id,share_id,installation,buyer,seller,input_count,output_count,thinking_off,observed_ms)
            VALUES('token',?1,'share','i','b','s',0,95,1,?2)",params![a.order,ts+100])?;
        claim_tx(c,"b",&a.order,"usage","please check",ts+101)
    }).unwrap();
    a.order
}

#[test]
fn owner_order_claim_and_reminders_never_quote_buyer_or_seller_text() {
    for manual in [false, true] {
        let c = memory(500);
        catalog(&c);
        let a = start(&c, &terms(&c), &[offer("p", "share")], T).unwrap();
        let id = &a.order;
        settle_tx(&c, id, complete(100), T + 100).unwrap();
        if manual {
            c.execute("UPDATE users SET status='disabled' WHERE id='s'", [])
                .unwrap();
        }
        claim_tx(
            &c,
            "b",
            id,
            "model",
            "private-claim buyer@example.org",
            T + 101,
        )
        .unwrap();
        if !manual {
            Token
                .respond(
                    &c,
                    id,
                    "s",
                    market_claims::Action::Decline,
                    "private-reply seller@example.org",
                    T + 102,
                )
                .unwrap();
        }
        let paid = spend::units_usd(billed(&c, id).1);
        let copy = crate::notification_compose::check_owner_signal(
            &c,
            "market_token_dispute",
            id,
            &paid,
            "gpt-6.3-astra 订单「回答的模型不对」",
            "gpt-6.3-astra order, citing “Wrong model answered”",
        );
        assert!(copy.summary_zh.contains(if manual {
            "等你裁决。"
        } else {
            "卖家不同意退款。"
        }));
        assert!(copy.summary_en.contains(if manual {
            "Your decision is needed."
        } else {
            "The seller declined the refund."
        }));
        let unlock: i64 = c
            .query_row(
                "SELECT unlock_ms FROM token_market_orders WHERE id=?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        for now in [unlock - 86400000, unlock - 3600000, unlock] {
            review::reminders(&c, now).unwrap();
            crate::notification_compose::check_owner_signal(
                &c,
                "market_token_review_due",
                id,
                &paid,
                "买家的申诉还没处理",
                "The buyer's claim is still open",
            );
        }
    }
}

#[test]
fn owner_review_signals_explain_each_evidence_and_payout_cause() {
    let c = memory(500);
    let a = start(&c, &terms(&c), &[offer("p", "share")], T).unwrap();
    let id = &a.order;
    settle_tx(&c, id, complete(100), T + 100).unwrap();
    let paid = spend::units_usd(billed(&c, id).1);
    let check = |zh, en| {
        let copy = crate::notification_compose::check_owner_signal(
            &c,
            "market_token_review_due",
            id,
            &paid,
            zh,
            en,
        );
        assert!(copy.summary_zh.contains(MODEL) && copy.summary_en.contains(MODEL));
    };
    for (cause, zh, en) in [
        ("identity", "收款身份待确认", "Payee needs verification"),
        (
            "verification",
            "用量核验暂时受阻",
            "Usage verification delayed",
        ),
        ("finance", "资金核验受阻", "Payout check blocked"),
    ] {
        review::blocked(&c, id, cause, T + 200).unwrap();
        check(zh, en);
    }
    for (cause, zh, en) in [
        ("usage_input_high", "输入偏高", "High reported input"),
        ("usage_output_high", "输出偏高", "High reported output"),
        (
            "usage_high",
            "输入和输出偏高",
            "High reported input and output",
        ),
    ] {
        evidence::comparison(&c, id, cause, &json!({}), T + 300).unwrap();
        check(zh, en);
    }
    for (cause, zh, en) in [
        ("conflicting_receipt", "回执冲突", "Conflicting receipt"),
        (
            "reconciliation_required",
            "账务需复核",
            "Accounting review required",
        ),
        ("late_usage_conflict", "迟到用量冲突", "Late usage conflict"),
    ] {
        evidence::exception(&c, id, cause, T + 400).unwrap();
        check(zh, en);
    }
    review::reminders(&c, T + 86400000 + 500).unwrap();
    check("复核逾期", "Review overdue");
}

#[test]
fn token_claim_snapshot_is_scoped_and_only_disagreements_enter_review() {
    use market_claims::Action::*;
    let c = memory(500);
    catalog(&c);
    let id = claimed_order(&c, T);
    let todo = |user, owner, kind| crate::market_todos::find(&c, user, owner, T + 200, kind);
    assert_eq!(todo("s", false, "token_claim")["objectId"], id);
    assert!(todo("b", false, "token_claim").is_null());
    assert!(todo("owner", true, "owner_claims").is_null());
    let inspect = |category: &str| {
        control::inspect_ledger(
            &c,
            "owner",
            "admin",
            json!({"review":true,"reviewKind":category}),
            T + 200,
        )
        .unwrap()
    };
    assert_eq!(inspect("all")["review"]["count"], 0);
    assert_eq!(inspect("waiting")["items"][0]["id"], id);
    assert_eq!(Token.selling(&c, "other").unwrap()["items"], json!([]));
    c.execute("UPDATE usage_observations SET output_count=200", [])
        .unwrap();
    let data = Token.selling(&c, "s").unwrap();
    let item = &data["items"][0];
    for field in ["buyer", "buyerEmail", "keyId", "keyLabel", "referenceId"] {
        assert!(item.get(field).is_none())
    }
    assert!(!data.to_string().contains("web") && !data.to_string().contains("buyer@example.org"));
    assert_eq!(item["reason"], "please check");
    assert_eq!(item["facts"]["reported"]["output"], 100);
    assert_eq!(item["facts"]["router"]["output"], 95);
    assert_eq!(item["facts"]["firstMs"], 15);
    assert_eq!(item["facts"]["totalMs"], 100);
    assert_eq!(item["facts"]["amountUnits"], billed(&c, &id).1.to_string());
    let respond = |user: &str, action, reason: &str| {
        atomic(&c, |c| Token.respond(c, &id, user, action, reason, T + 300))
    };
    assert!(matches!(
        respond("b", Refund, ""),
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        respond("s", Withdraw, ""),
        Err(AppError::NotFound(_))
    ));
    assert!(respond("s", Decline, "短理由").is_err());
    let stale = review::revision(&c, &id).unwrap();
    respond("s", Decline, "usage is correct").unwrap();
    assert!(todo("s", false, "token_claim").is_null());
    assert_eq!(todo("owner", true, "owner_claims")["market"], "token");
    assert!(todo("s", false, "owner_claims").is_null());
    assert!(respond("b", Withdraw, "").is_err());
    assert!(respond("s", Refund, "").is_err());
    assert!(
        atomic(&c, |c| review::operate(
            c,
            "owner",
            &id,
            "refunded",
            "checked",
            None,
            Some(Uuid::new_v4()),
            Some(stale),
            T + 350
        ))
        .is_err()
    );
    let queue = inspect("claim");
    assert_eq!(queue["openClaims"], 1);
    let claim = &queue["items"][0]["claim"];
    assert_eq!(claim["reason"], "please check");
    assert_eq!(claim["reply"], "usage is correct");
    assert_eq!(claim["facts"], item["facts"]);
    let due = T + MATURITY_MS + 100;
    for at in [due, due + 1, due + 86400000] {
        atomic(&c, |c| review::reminders(c, at)).unwrap();
        assert_eq!(worker::mature_one_batch(&c, at).unwrap(), 0);
    }
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM token_market_audit WHERE action='review_alert' AND subject=?1",
            params![id],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    atomic(&c, |c| {
        review::act(
            c,
            &id,
            "owner",
            "refunded",
            "verified",
            None,
            due + 86400001,
        )
    })
    .unwrap();
    assert_eq!(review::admin_state(&c, &id).unwrap()["payout"], "refunded");
    assert!(todo("owner", true, "owner_claims").is_null());
    assert!(verified_tx(&c, &id).unwrap());
}

#[test]
fn token_timeout_on_two_connections_posts_once_and_a_withdrawal_keeps_the_due_date() {
    use market_claims::Action::*;
    let c = memory(500);
    let id = claimed_order(&c, T);
    let due = T + 101 + 3 * 86400000;
    for _ in 0..2 {
        atomic(&c, |c| Token.tick(c, &id, due - 86400000)).unwrap();
    }
    let count = |kind: &str, user: &str| {
        c.query_row("SELECT count(*) FROM market_notification_outbox WHERE event_kind=?1 AND recipient_user_id=?2",params![kind,user],|r|r.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(count("token_claim", "s"), 2);
    assert_eq!(
        crate::market_provider_finance::checked_holds(&c, "s")[0]["claimId"],
        id
    );
    assert_eq!(
        c.query_row(
            "SELECT notified FROM market_claim_feedback WHERE claim_id=?1",
            params![id],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    let before = wallet::wallet_snapshot_tx(&c, "b").unwrap().available_units;
    assert!(
        concurrent_writes::<2, _>(&c, |w, _| Token.tick(w, &id, due))
            .iter()
            .all(Result::is_ok)
    );
    assert!(atomic(&c, |c| Token.respond(c, &id, "s", Refund, "", due)).is_err());
    assert_eq!(count("token_refunded", "b"), 1);
    assert!(crate::market_provider_finance::checked_holds(&c, "s").is_empty());
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().available_units - before,
        billed(&c, &id).1
    );
    assert_eq!(
        c.query_row(
            "SELECT closed_by FROM token_market_claims WHERE order_id=?1",
            params![id],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "timeout"
    );
    let second = claimed_order(&c, T + 1000);
    atomic(&c, |c| {
        Token.respond(c, &second, "b", Withdraw, "", T + 2000)
    })
    .unwrap();
    assert!(atomic(&c, |c| claim_tx(c, "b", &second, "model", "", T + 2001)).is_err());
    let due = T + 1100 + MATURITY_MS;
    assert_eq!(worker::mature_one_batch(&c, due - 1).unwrap(), 0);
    assert_eq!(worker::mature_one_batch(&c, due).unwrap(), 1);
    assert_eq!(
        review::admin_state(&c, &second).unwrap()["payout"],
        "credited"
    );
    wallet::reconcile_wallet_tx(&c, "b").unwrap();
}

#[test]
fn seller_refund_owner_ruling_and_withdrawal_have_one_winner() {
    let c = memory(500);
    let id = claimed_order(&c, T);
    let rev = review::revision(&c, &id).unwrap();
    let results = concurrent_writes::<4, _>(&c, |w, i| match i {
        0 | 1 => Token.respond(w, &id, "s", market_claims::Action::Refund, "", T + 200),
        2 => Token.respond(w, &id, "b", market_claims::Action::Withdraw, "", T + 200),
        _ => review::operate(
            w,
            "owner",
            &id,
            "dismiss_claim",
            "checked",
            None,
            Some(Uuid::new_v4()),
            Some(rev),
            T + 200,
        )
        .map(|_| ()),
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(verified_tx(&c, &id).unwrap());
    wallet::reconcile_wallet_tx(&c, "b").unwrap();
}

#[test]
fn three_owner_dismissals_and_an_unavailable_seller_skip_automatic_refunds() {
    let c = memory(500);
    for i in 0..3 {
        let ts = T + i * 1000;
        let id = claimed_order(&c, ts);
        assert_eq!(Token.selling(&c, "s").unwrap()["items"][0]["id"], id);
        atomic(&c, |c| {
            review::act(c, &id, "owner", "dismiss_claim", "reviewed", None, ts + 200)
        })
        .unwrap();
    }
    let manual = claimed_order(&c, T + 4000);
    assert_eq!(Token.selling(&c, "s").unwrap()["items"], json!([]));
    assert!(crate::market_todos::find(&c, "s", false, T + 4300, "token_claim").is_null());
    let (_, paid, fee) = billed(&c, &manual);
    let notices: i64 = c
        .query_row(
            "SELECT count(*) FROM market_notification_outbox
        WHERE recipient_user_id='s' AND dedupe_key=?1 AND payload_json->>'stage'='manual'
        AND payload_json->>'amountUnits'=?2 AND payload_json->>'day'=?3",
            params![
                format!("token_claim:{manual}:manual"),
                (paid - fee).to_string(),
                T / 86400000
            ],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(notices, 1);
    assert!(
        atomic(&c, |c| Token.respond(
            c,
            &manual,
            "s",
            market_claims::Action::Refund,
            "",
            T + 4300
        ))
        .is_err()
    );
    atomic(&c, |c| Token.tick(c, &manual, T + 4 * 86400000)).unwrap();
    assert_eq!(
        review::admin_state(&c, &manual).unwrap()["payout"],
        "disputed"
    );
    let c = memory(500);
    let id = claimed_order(&c, T);
    c.execute("UPDATE users SET status='disabled' WHERE id='s'", [])
        .unwrap();
    atomic(&c, |c| Token.tick(c, &id, T + 4 * 86400000)).unwrap();
    assert_eq!(review::admin_state(&c, &id).unwrap()["payout"], "disputed");
    assert_eq!(Token.selling(&c, "s").unwrap()["items"], json!([]));
}

#[test]
fn maintenance_prefers_other_clients_but_keeps_the_only_source() {
    let c = memory(300);
    let t = terms(&c);
    let mut a = offer("first", "a");
    a.binding.installation = "maintenance-source".into();
    let b = offer("second", "b");
    let offers = [a, b];
    c.execute("INSERT INTO market_maintenance(id,installation_id,seller,request_key,start_ms,end_ms,reason,status,created_ms,updated_ms)
        VALUES('work','maintenance-source','s','request-0001',?1,?1+900000,'move','open',?1,?1)",params![T]).unwrap();
    crate::share_daily::maintenance::refresh(&c, T).unwrap();
    let selected = start(&c, &t, &offers, T).unwrap();
    assert_eq!(selected.offer.share, "b");
    let only = start(&c, &t, &offers[..1], T).unwrap();
    assert_eq!(only.offer.share, "a");
    c.execute(
        "UPDATE market_maintenance SET status='finished',end_ms=?1",
        params![T + 1],
    )
    .unwrap();
    crate::share_daily::maintenance::refresh(&c, T + 1).unwrap();
    assert!(!crate::share_daily::maintenance::snapshot().active("maintenance-source", T + 1));
    assert_eq!(selected.offer.share, "b");
}

mod search_orders;

fn installation_snapshot(
    c: &Connection,
    resources: bool,
) -> crate::share_value_pricing::PricingSnapshot {
    use crate::store::share_value_quotas::owner_prices::installation_tariff_revision;
    let revision = installation_tariff_revision(c, "client", resources)
        .unwrap()
        .unwrap();
    let raw: String = c
        .query_row(
            "SELECT payload_json FROM share_value_pricing_snapshots WHERE revision=?1",
            params![revision],
            |r| r.get(0),
        )
        .unwrap();
    decode(&raw).unwrap()
}

#[tokio::test]
async fn claude_profile_uses_one_admin_price_for_usage_quota_and_market() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use crate::store::{
        tests::{insert_installation, insert_share, test_share_request_log_entry},
        upsert_share_request_log_tx,
    };
    use crate::supplier_prices::{admin, usage};
    use axum::{
        Json,
        extract::State,
        http::{HeaderMap, Method, StatusCode},
        response::IntoResponse,
    };

    const NAME: &str = "claude-sonnet-4-5";
    const OWNER: &str = "owner@example.com";
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = proxy_test_config("claude-price");
    config.database.path = dir.path().join("main.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.admin_emails.insert(OWNER.into());
    let state = proxy_test_state(&config, Default::default());
    let store = &state.store;
    let owner = store.ensure_user_by_email(OWNER).await.unwrap();
    insert_installation(store, "client").await;
    insert_share(store, "client", "s", "example-claude", "active").await;
    {
        let c = store.conn.lock().await;
        c.execute("INSERT INTO user_sessions(id,user_id,auth_source_kind,auth_source_id,access_token_hash,
            refresh_token_hash,access_expires_at,refresh_expires_at,created_at,last_used_at)
            VALUES('session',?1,'auth_device','test',?2,'refresh',?3,?3,?4,?4)",
            params![owner.id,crate::store::hash_token("operator"),"2100-01-01T00:00:00Z",Utc::now().to_rfc3339()]).unwrap();
        let providers = json!({"claude":[{"id":"provider-test","app":"claude","name":"Example",
            "kind":"official_oauth","providerType":"claude_oauth","models":[{"slot":"default","actualModel":NAME}],
            "providerIdentity":{"schemaVersion":1,"familyId":"family.claude_oauth","category":"oauth",
                "displayName":"Claude","catalogVersion":"1","revision":1}}]});
        let source = json!({"profile":"claude.official_oauth","driver":"oauth.claude_messages",
            "protocol":"anthropic_messages","provider":"provider-test","binding":"b"});
        c.execute(
            "UPDATE shares SET app_providers_json=?1,market_source_json=?2 WHERE share_id='s'",
            params![providers.to_string(), source.to_string()],
        )
        .unwrap();
        admin::ingest_for_test(
            &c,
            "client",
            json!({"schemaVersion":1,"revision":"r","suppliers":[{
            "familyId":"family.claude_oauth","providerType":"official_oauth","stale":false,
            "truncated":false,"models":[{"id":NAME}]}]}),
            Utc::now().timestamp(),
        );
    }
    let mut headers = HeaderMap::new();
    headers.insert("authorization", "Bearer operator".parse().unwrap());
    let save = |supplier: &str| {
        let body = json!({"supplier":supplier,"model":NAME,"kind":"manual","rates":{
            "inputUsdPer1m":"1","outputUsdPer1m":"3","cacheReadUsdPer1m":"0","cacheWrite5mUsdPer1m":"0"}});
        admin::write(
            State(state.clone()),
            headers.clone(),
            Method::PUT,
            Json(serde_json::from_value(body).unwrap()),
        )
    };
    assert_eq!(
        save("official_oauth")
            .await
            .unwrap_err()
            .into_response()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let list = || admin::list(State(state.clone()), headers.clone());
    let before = list().await.unwrap().0;
    let public = &before["suppliers"][0]["models"][0];
    assert_eq!(public["status"], "auto");
    let saved = save("claude_oauth").await.unwrap().0;
    assert_eq!(saved["status"], "manual");
    assert_ne!(saved["ratesMicrosPer1m"], public["ratesMicrosPer1m"]);
    let now = Utc::now();
    let at = now.timestamp();
    let email = "buyer@example.com";
    {
        let c = store.conn.lock().await;
        let mut log = test_share_request_log_entry("claude-request", "s", at);
        log.app_type = "claude".into();
        log.provider_id = "provider-test".into();
        log.user_email = Some(email.into());
        log.actual_model = NAME.into();
        upsert_share_request_log_tx(&c, "client", log).unwrap();
        assert_eq!(
            c.query_row(
                "SELECT price_supplier FROM share_request_logs WHERE request_id='claude-request'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "claude_oauth"
        );
        let product = serde_json::from_value(json!({"model":NAME,"priceKey":NAME,
            "sources":{"claude_oauth":1000000},"enabled":true}))
        .unwrap();
        let quote = supply::terms(&c, store, &product, at * 1000).unwrap();
        let rates = &quote.price.rates["standard/base"];
        assert_eq!(rates.input.as_deref(), Some("1000000"));
        assert_eq!(rates.output.as_deref(), Some("3000000"));
        for resources in [false, true] {
            let snapshot = installation_snapshot(&c, resources);
            let delivered = &snapshot.model(NAME).unwrap().rates["standard/base"];
            assert_eq!(
                (&delivered.input, &delivered.output),
                (&rates.input, &rates.output)
            );
        }
    }
    let detail = store
        .share_user_usage_breakdown_in_window(
            "s",
            Some(email),
            Some((
                now - chrono::Duration::seconds(1),
                now + chrono::Duration::seconds(1),
            )),
        )
        .await
        .unwrap();
    assert_eq!(detail.rows[0].equivalent_usd_micros.as_deref(), Some("7"));
    let page = list().await.unwrap().0;
    let groups = page["suppliers"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["supplier"], "claude_oauth");
    assert_eq!(groups[0]["providerType"], "claude_oauth");
    assert_eq!(groups[0]["models"][0]["requests7d"], 1);

    store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE share_request_logs SET price_supplier=NULL;
        DELETE FROM supplier_model_usage; UPDATE supplier_price_state SET backfilled=0;",
        )
        .unwrap();
    usage::maintain(store).await.unwrap();
    assert_eq!(
        usage::recent(&*store.conn.lock().await, at).unwrap(),
        [("claude_oauth".into(), NAME.into(), 1)]
    );
    let restore =
        json!({"supplier":"claude_oauth","model":NAME,"expectedRevision":saved["settingRevision"]});
    let restored = admin::write(
        State(state.clone()),
        headers,
        Method::DELETE,
        Json(serde_json::from_value(restore).unwrap()),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(restored["status"], "auto");
    assert_eq!(restored["ratesMicrosPer1m"], public["ratesMicrosPer1m"]);
}

#[tokio::test]
async fn codebuddy_without_a_share_site_uses_the_client_price_for_usage_quota_and_market() {
    use crate::model_price_catalog::supplier::{Edit, edit};
    use crate::store::{
        AppStore,
        share_value_quotas::owner_prices::OwnerRates,
        tests::{insert_installation, insert_share, test_share_request_log_entry},
        upsert_share_request_log_tx,
    };
    use crate::supplier_prices::{admin, quota::Inputs, usage};
    const SUPPLIER: &str = "codebuddy_oauth";
    const NAME: &str = "deepseek-v4.1-flash-sg";
    let store = AppStore::new_in_memory_for_tests().unwrap();
    insert_installation(&store, "client").await;
    insert_share(&store, "client", "s", "codebuddy-sg", "active").await;
    let now = Utc::now();
    let at = now.timestamp();
    let email = "buyer@example.com";
    {
        let c = store.conn.lock().await;
        let provider = json!({"id":"provider-test","app":"codex","name":"CodeBuddy","providerType":SUPPLIER,
            "models":[{"slot":"default","actualModel":NAME}],"quotaPercent":95});
        c.execute(
            "UPDATE shares SET app_providers_json=?1 WHERE share_id='s'",
            params![json!({"codex":[provider]}).to_string()],
        )
        .unwrap();
        let group = |site, models: Vec<&str>| {
            json!({"site":site,"familyId":"family.codebuddy_oauth",
            "providerType":SUPPLIER,"stale":false,"truncated":false,"fetchedAtMs":at*1000,
            "models":models.into_iter().map(|id|json!({"id":id})).collect::<Vec<_>>()})
        };
        let groups = admin::ingest_for_test(
            &c,
            "client",
            json!({"schemaVersion":1,"revision":"r","suppliers":[
                group("intl",vec![NAME,"intl-only"]),group("cn",vec![NAME,"cn-only"]),group("invalid",vec!["ignored"])
            ]}),
            at,
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[SUPPLIER], ["cn-only", NAME, "intl-only"]);
        let catalog = edit(
            &c,
            SUPPLIER,
            NAME,
            None,
            Edit::Manual(OwnerRates {
                input: 1_000_000,
                output: 3_000_000,
                cache_read: 0,
                cache_write_5m: 0,
                cache_write_1h: None,
            }),
            "owner",
            at * 1000,
        )
        .unwrap();
        store.install_catalog(&catalog);
        let mut log = test_share_request_log_entry("r90b", "s", at);
        log.provider_id = "provider-test".into();
        log.user_email = Some(email.into());
        log.actual_model = NAME.into();
        log.input_tokens = 1;
        log.output_tokens = 2;
        upsert_share_request_log_tx(&c, "client", log).unwrap();
        assert_eq!(
            usage::recent(&c, at).unwrap(),
            [(SUPPLIER.into(), NAME.into(), 1)]
        );
        assert!(Inputs::pending(&c).unwrap());
    }
    store.sync_value_tariff_from_catalog().await.unwrap();
    let usage = store
        .share_user_usage_breakdown_in_window(
            "s",
            Some(email),
            Some((
                now - chrono::Duration::seconds(1),
                now + chrono::Duration::seconds(1),
            )),
        )
        .await
        .unwrap();
    assert_eq!(usage.rows[0].equivalent_usd_micros.as_deref(), Some("7"));
    let c = store.conn.lock().await;
    for resources in [false, true] {
        let snapshot = installation_snapshot(&c, resources);
        assert_eq!(
            snapshot.model(NAME).unwrap().rates["standard/base"]
                .output
                .as_deref(),
            Some("3000000")
        );
    }
    let product: supply::Product = serde_json::from_value(
        json!({"model":NAME,"priceKey":NAME,"sources":{(SUPPLIER):500000},"enabled":true}),
    )
    .unwrap();
    let quote = supply::terms(&c, &store, &product, at * 1000).unwrap();
    assert_eq!(
        quote.price.rates["standard/base"].output.as_deref(),
        Some("3000000")
    );
    assert_eq!(quote.coefficient_ppm, 500_000);

    assert!(!Inputs::pending(&c).unwrap());
    c.execute("UPDATE shares SET app_providers_json=json_set(app_providers_json,'$.codex[0].quotaPercent',12,'$.codex[0].available',json('false'))",[]).unwrap();
    c.execute("UPDATE supplier_model_usage SET requests=requests+1", [])
        .unwrap();
    assert!(!Inputs::pending(&c).unwrap());
    c.execute("UPDATE shares SET app_providers_json=json_set(app_providers_json,'$.codex[0].models[0].actualModel','new')",[]).unwrap();
    assert!(Inputs::pending(&c).unwrap());
    c.execute("UPDATE shares SET app_providers_json=json_set(app_providers_json,'$.codex[0].models[0].actualModel',?1)",params![NAME]).unwrap();
    assert!(!Inputs::pending(&c).unwrap());
    c.execute(
        r#"INSERT INTO token_market_products VALUES('new','new',1,'{"codebuddy_oauth":null}',1)"#,
        [],
    )
    .unwrap();
    assert!(Inputs::pending(&c).unwrap());
    c.execute("UPDATE token_market_products SET enabled=0", [])
        .unwrap();
    assert!(!Inputs::pending(&c).unwrap());
    c.execute("UPDATE shares SET bindings_json='{}'", [])
        .unwrap();
    assert!(Inputs::pending(&c).unwrap());
}

#[test]
fn supplier_prices_freeze_the_selected_tariff_not_just_its_discount() {
    use crate::model_price_catalog::supplier::{Edit, edit};
    use crate::store::share_value_quotas::owner_prices::OwnerRates;
    let c = memory(10000);
    let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
    let save = |s, n| {
        edit(
            &c,
            s,
            MODEL,
            None,
            Edit::Manual(OwnerRates {
                input: n,
                output: n,
                cache_read: 0,
                cache_write_5m: 0,
                cache_write_1h: None,
            }),
            "owner",
            T,
        )
        .unwrap()
    };
    catalog(&c);
    let mut rule = rules(None, "total");
    rule.scope = None;
    let (key, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", rule, T).unwrap();
    save("codex_oauth", 1000000);
    let catalog = save("kiro_oauth", 3000000);
    store.install_catalog(&catalog);
    let product:supply::Product=serde_json::from_value(json!({"model":MODEL,"priceKey":MODEL,"sources":{"codex_oauth":200000,"kiro_oauth":100000},"enabled":true})).unwrap();
    let initial = supply::terms(&c, &store, &product, T).unwrap();
    assert_eq!(initial.coefficient_ppm, 200_000);
    let quotes = supply::quotes(&c, &store, &product, T).unwrap();
    assert_eq!(
        supply::best_quote(quotes.clone(), Some(100_000))
            .unwrap()
            .coefficient_ppm,
        100_000
    );
    assert_eq!(
        supply::best_quote(quotes, Some(99_999)).unwrap_err().code(),
        Some("token_market_price_limit")
    );
    let mut offers = Vec::new();
    for (id, p) in product.by_supplier() {
        let mut selected = offer(id, id);
        selected.binding.provider_type = id.into();
        selected.coefficient_ppm = p.coefficient(id).unwrap();
        let quote = supply::terms(&c, &store, &p, T).unwrap();
        selected.quote = Some(std::sync::Arc::new(quote.clone()));
        offers.push(selected.clone());
        let attempt = start_as(&c, &key, &initial, &[selected], T).unwrap();
        let raw: String = c
            .query_row(
                "SELECT terms_json FROM token_market_orders WHERE id=?1",
                params![attempt.order],
                |r| r.get(0),
            )
            .unwrap();
        let frozen: pricing::Terms = decode(&raw).unwrap();
        assert_eq!(
            frozen.price_key,
            catalog
                .supplier_price(id, MODEL, T / 1000)
                .unwrap()
                .price_key
        );
        assert_eq!(frozen.price, quote.price);
        assert_eq!(
            frozen.price.rates["standard/base"].output.as_deref(),
            Some(if id == "kiro_oauth" {
                "3000000"
            } else {
                "1000000"
            })
        );
    }
    let first = start_as(&c, &key, &initial, &offers, T).unwrap();
    assert_eq!(first.offer.binding.supplier(), "codex_oauth");
    finish_tx(
        &c,
        &first.id,
        Effect::Neutral,
        "capacity",
        Some(429),
        0,
        T + 1,
    )
    .unwrap();
    let mut retry = offers[0].clone();
    retry.pool = "another".into();
    retry.share = "another".into();
    retry.quote = offers[1].quote.clone();
    retry.coefficient_ppm = 900_000;
    let next = atomic(&c, |c| {
        allocate_tx(
            c,
            &first.order,
            &[offers[1].clone(), retry],
            None,
            T + 2,
            &any,
        )
    })
    .unwrap();
    assert_eq!(next.offer.binding.supplier(), "codex_oauth");
    let raw: String = c
        .query_row(
            "SELECT terms_json FROM token_market_orders WHERE id=?1",
            params![first.order],
            |r| r.get(0),
        )
        .unwrap();
    let frozen: pricing::Terms = decode(&raw).unwrap();
    assert_eq!(frozen.price, initial.price);
    assert_eq!(frozen.coefficient_ppm, 200_000);
}
