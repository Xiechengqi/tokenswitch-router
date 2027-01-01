use super::*;
use crate::market_wallet as wallet;

const T: i64 = 1_800_000_000_000;
const DAY: i64 = 86_400_000;
const CENT: i64 = crate::market_common::MONEY_UNITS_PER_MINOR;

fn units(dollars: i64) -> i64 {
    dollars * 100 * CENT
}

fn memory(cents: i64) -> Connection {
    let c = crate::test_support::database().unwrap();
    c.execute("UPDATE token_market_settings SET enabled=1", [])
        .unwrap();
    let at = time(T).unwrap();
    c.execute(
        "INSERT OR IGNORE INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
         VALUES('b','buyer@example.org',?1,?1,?1)",
        params![at],
    )
    .unwrap();
    if cents > 0 {
        wallet::credit_verified_topup_tx(
            &c,
            "b",
            &uuid::Uuid::new_v4().to_string(),
            cents,
            "proof",
            &at,
        )
        .unwrap();
    }
    c
}

fn scan_tx(c: &Connection, cursor: i64, rejected: Vec<(String, String)>, now: i64) -> Result<i64> {
    let mut pending = spend::Pending::default();
    spend::collect_rejections(
        &mut pending,
        rejected.into_iter().map(|(b, k)| (b, k, None)).collect(),
    );
    spend::scan_tx(c, cursor, &mut pending, now, |_| {
        panic!("no price rejections")
    })
}

pub(super) fn daily(c: &Connection, audience: &str, subject: &str, day: i64, gross: i64) {
    c.execute(
        "INSERT INTO token_market_daily(audience,subject,share_id,model,start_day,settlement_day,requests,successes,shortfalls,cancelled,dropped,cache_reads,inputs,shortfall_units,gross,fee,pending,disputed,credited)
         VALUES(?1,?2,'sh','m',?3,?3,1,1,0,0,0,0,0,0,?4,0,0,0,0)
         ON CONFLICT(audience,subject,share_id,model,start_day,settlement_day)
         DO UPDATE SET gross=gross+excluded.gross",
        params![audience, subject, day, gross],
    )
    .unwrap();
}

fn key(c: &Connection, id: &str, limit: i64, period: &str) {
    c.execute(
        "INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms,scope_json,limit_units,limit_period)
         VALUES(?1,'b',?2,'Main','abcd',0,?3,NULL,?4,?5)",
        params![id, format!("hash-{id}"), T, limit, period],
    )
    .unwrap();
}

fn count(c: &Connection, kind: &str) -> i64 {
    c.query_row(
        "SELECT count(*) FROM market_notification_outbox WHERE event_kind=?1",
        params![kind],
        |r| r.get(0),
    )
    .unwrap()
}

fn payment(
    c: &Connection,
    key_id: &str,
    model: &str,
    seq: i64,
    supplier: &str,
    price: i64,
    paid: i64,
) {
    let id = format!("paid-{seq}");
    let hold = wallet::reserve_wallet_tx(
        c,
        "b",
        "token_order",
        &id,
        "generation",
        billing::MINIMUM,
        None,
        &time(T).unwrap(),
    )
    .unwrap();
    c.execute(
        "INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,deadline_ms,
         status,seller,input_estimate,input_cap,output_cap,reserve_units,settlement_seq,settled_ms,paid_units,due_units,unlock_ms,payout,supplier)
         VALUES(?1,'b',?2,?1,'req',?5,json_object('coefficientPpm',?6),?3,?7-1,?7+10,'success','s',0,1,1,864000,?4,?7,?8,?8,?7+1,'credited',?9)",
        params![id, key_id, hold, seq,model,price,T+seq,paid,supplier],
    )
    .unwrap();
}

#[test]
fn per_day_uses_the_highest_net_day_in_the_last_seven_utc_days() {
    let c = memory(1_000);
    let today = T / DAY;
    daily(&c, "buyer", "b", today, units(3));
    daily(&c, "buyer", "b", today - 1, units(8));
    daily(&c, "buyer", "b", today - 1, -units(3));
    daily(&c, "buyer", "b", today - 7, units(99));
    daily(&c, "seller", "b", today - 1, units(50));
    assert_eq!(spend::balance_tx(&c, "b", T).unwrap().per_day, units(5));
}

#[test]
fn balance_levels_and_the_exact_runway_boundary_are_stable() {
    let today = T / DAY;
    let c = memory(5);
    assert_eq!(
        spend::balance_tx(&c, "b", T).unwrap().level,
        spend::BalanceLevel::Out
    );

    let c = memory(105);
    daily(&c, "buyer", "b", today, units(1));
    let b = spend::balance_tx(&c, "b", T).unwrap();
    assert_eq!(b.level, spend::BalanceLevel::Low);
    assert_eq!(spend::suggested_topup_dollars(b.available, b.per_day), 6);

    let c = memory(1_000);
    daily(&c, "buyer", "b", today, units(99) / 10);
    let b = spend::balance_tx(&c, "b", T).unwrap();
    assert_eq!(b.level, spend::BalanceLevel::Ok); // available-minimum == per-day
    assert_eq!(spend::balance_hours(&b), None);

    daily(&c, "buyer", "b", today, units(1) / 10); // net per-day becomes $10
    let b = spend::balance_tx(&c, "b", T).unwrap();
    assert_eq!(b.level, spend::BalanceLevel::Low);
    assert_eq!(spend::balance_hours(&b), Some(23));
}

#[test]
fn key_thresholds_and_periods_are_read_once() {
    let c = memory(1_000);
    let today = T / DAY;
    key(&c, "k", units(10), "month");
    daily(&c, "key", "k", today, units(8));
    let k = spend::key_tx(&c, "k", T).unwrap().unwrap();
    assert_eq!(k.level, spend::KeyLevel::Low);
    assert_eq!(k.period, keys::Period::Month);
    assert!(k.resets.is_some());

    daily(&c, "key", "k", today, units(2));
    let k = spend::key_tx(&c, "k", T).unwrap().unwrap();
    assert_eq!(k.level, spend::KeyLevel::Used);

    c.execute("UPDATE token_market_keys SET paused=1 WHERE id='k'", [])
        .unwrap();
    assert!(spend::key_tx(&c, "k", T).unwrap().is_none());
    c.execute(
        "UPDATE token_market_keys SET paused=0,limit_period='day' WHERE id='k'",
        [],
    )
    .unwrap();
    assert!(spend::key_tx(&c, "k", T).unwrap().is_some());
    c.execute(
        "UPDATE token_market_keys SET limit_period='total' WHERE id='k'",
        [],
    )
    .unwrap();
    assert_eq!(spend::key_tx(&c, "k", T).unwrap().unwrap().resets, None);
}

#[test]
fn paused_buyers_skip_balance_and_key_notices_until_a_new_trigger() {
    for pause in [
        "UPDATE token_market_settings SET enabled=0",
        "INSERT INTO token_market_blocks VALUES('buyer','b','private owner note')",
    ] {
        for (cents, event) in [(5, "token_balance_out"), (105, "token_balance_low")] {
            let c = memory(cents);
            daily(&c, "buyer", "b", T / DAY, units(1));
            key(&c, "k", units(10), "total");
            daily(&c, "key", "k", T / DAY, units(8));
            c.execute(pause, []).unwrap();
            let rejected = vec![("b".into(), "k".into())];
            scan_tx(&c, 0, rejected.clone(), T).unwrap();
            assert_eq!(count(&c, "token_balance_out"), 0);
            assert_eq!(count(&c, "token_balance_low"), 0);
            assert_eq!(count(&c, "token_key_limit_low"), 0);

            c.execute_batch(
                "UPDATE token_market_settings SET enabled=1;
                 DELETE FROM token_market_blocks WHERE kind='buyer' AND subject='b';",
            )
            .unwrap();
            scan_tx(&c, 0, rejected, T + 1).unwrap();
            assert_eq!(count(&c, event), 1);
            assert_eq!(count(&c, "token_key_limit_low"), i64::from(cents == 105));
        }
    }
}

#[tokio::test]
async fn spend_reports_only_the_public_pause_reason_market_first() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use axum::{extract::State, http::HeaderMap};

    let state = proxy_test_state(&proxy_test_config("spend-pause"), Default::default());
    let mut headers = HeaderMap::new();
    headers.insert("authorization", "Bearer buyer".parse().unwrap());
    {
        let c = state.store.conn.lock().await;
        let session = crate::market_finance_auth::test_session(&c, "buyer");
        c.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            params![crate::store::hash_token("buyer"), session.session_id],
        )
        .unwrap();
    }
    for (sql, paused) in [
        ("UPDATE token_market_settings SET enabled=1", Value::Null),
        (
            "INSERT INTO token_market_blocks VALUES('buyer','buyer','private owner note')",
            json!("buyer_paused"),
        ),
        (
            "UPDATE token_market_settings SET enabled=0",
            json!("market_closed"),
        ),
        (
            "DELETE FROM token_market_blocks WHERE kind='buyer'",
            json!("market_closed"),
        ),
    ] {
        state.store.conn.lock().await.execute(sql, []).unwrap();
        let body = spend::me(State(state.clone()), headers.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(body.get("paused"), Some(&paused));
        assert!(!body.to_string().contains("private owner note"));
    }
}

#[test]
fn notice_sequences_dedupe_and_reopen_after_real_recovery() {
    let c = memory(5);
    let today = T / DAY;
    daily(&c, "buyer", "b", today, units(10));
    key(&c, "k", units(10), "total");
    daily(&c, "key", "k", today, units(8));
    let rejected = vec![("b".into(), "k".into())];
    assert_eq!(scan_tx(&c, 0, rejected.clone(), T).unwrap(), 0);
    assert_eq!(count(&c, "token_balance_out"), 1);
    assert_eq!(count(&c, "token_key_limit_low"), 0); // wallet out suppresses key notices
    assert_eq!(scan_tx(&c, 0, rejected, T).unwrap(), 0);
    assert_eq!(count(&c, "token_balance_out"), 1);

    wallet::credit_verified_topup_tx(
        &c,
        "b",
        "later-topup",
        1_000,
        "proof2",
        &time(T + DAY).unwrap(),
    )
    .unwrap();
    assert_eq!(
        scan_tx(&c, 0, vec![("b".into(), "k".into())], T + DAY).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_key_limit_low"), 1);
    daily(&c, "key", "k", today + 1, units(2));
    assert_eq!(
        scan_tx(&c, 0, vec![("b".into(), "k".into())], T + DAY).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_key_limit_used"), 1);
}

#[test]
fn recovery_reopens_notices_and_limit_increase_retires_key_state() {
    let c = memory(5);
    let today = T / DAY;
    daily(&c, "buyer", "b", today, units(1));
    assert_eq!(
        scan_tx(&c, 0, vec![("b".into(), "web".into())], T).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_balance_out"), 1);
    wallet::credit_verified_topup_tx(&c, "b", "recovery", 1_000, "proof", &time(T + DAY).unwrap())
        .unwrap();
    daily(&c, "buyer", "b", today + 1, units(10));
    assert_eq!(
        scan_tx(&c, 0, vec![("b".into(), "web".into())], T + DAY).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_balance_low"), 1);

    key(&c, "k", units(10), "total");
    daily(&c, "key", "k", today, units(8));
    scan_tx(&c, 0, vec![("b".into(), "k".into())], T).unwrap();
    assert_eq!(count(&c, "token_key_limit_low"), 1);
    c.execute(
        "UPDATE token_market_keys SET limit_units=?1 WHERE id='k'",
        params![units(20)],
    )
    .unwrap();
    assert!(
        !spend::notice_key_current_tx(
            &c,
            "token_key_limit_low",
            "k",
            Some(&units(10).to_string()),
            Some("0"),
            T
        )
        .unwrap()
    );
}

#[test]
fn rejection_collection_is_bounded_and_drained() {
    let r = spend::Rejections::default();
    for n in 0..10_100 {
        r.record("b", &n.to_string());
    }
    assert_eq!(r.len(), 10_000);
    assert_eq!(r.drain().len(), 10_000);
    assert_eq!(r.len(), 0);
}

#[test]
fn paid_balance_waits_without_an_absolute_wallet_url() {
    assert_eq!(
        spend::busy_message(0, 1, true, None),
        "正在运行的 1 个请求可能会用完余额（可用 $0.00）。等它们结束后会自动重试，也可以先去钱包充值。"
    );
    assert_eq!(
        spend::busy_message(0, 1, false, None),
        "Your 1 running request may use up your balance ($0.00 available). This will retry when it finishes, or top up now in the wallet."
    );
}

#[test]
fn payment_error_wording_contains_links_and_recovery_time() {
    let balance =
        spend::balance_error_message("https://router.example/account/wallet/", true, false);
    assert!(balance.contains("https://router.example/account/wallet/"));
    assert!(balance.contains("API key stays the same"));
    let relative = spend::balance_error_message("/account/wallet/", false, false);
    assert!(relative.contains("Top up in the wallet"));

    let reset = DateTime::parse_from_rfc3339("2027-01-02T03:04:00Z")
        .unwrap()
        .timestamp_millis();
    let key = spend::key_error_message(
        "daily",
        units(10),
        units(10),
        Some(reset),
        "https://router.example/token-market/?view=keys",
        true,
    );
    assert!(key.contains("$10.00 daily limit"));
    assert!(key.contains("Requests resume 2027-01-02 03:04 UTC"));
    assert!(key.contains("https://router.example/token-market/?view=keys"));
    let total = spend::key_error_message(
        "total",
        units(10),
        units(10),
        None,
        "/token-market/?view=keys",
        false,
    );
    assert!(total.contains("has reached its $10.00 total limit"));
    assert!(total.contains("Raise the limit in API keys to continue"));
}

#[test]
fn key_crossing_low_in_one_step_sends_only_used() {
    let c = memory(1_000);
    let today = T / DAY;
    key(&c, "k", units(10), "total");
    daily(&c, "key", "k", today, units(10));
    scan_tx(&c, 0, vec![("b".into(), "k".into())], T).unwrap();
    assert_eq!(count(&c, "token_key_limit_low"), 0);
    assert_eq!(count(&c, "token_key_limit_used"), 1);
}

fn key_payload(c: &Connection, event: &str) -> Value {
    let raw: String = c.query_row(
        "SELECT payload_json FROM market_notification_outbox WHERE event_kind=?1 ORDER BY rowid DESC LIMIT 1",
        params![event], |r| r.get(0),
    ).unwrap();
    decode(&raw).unwrap()
}

#[test]
fn overflow_limit_notices_use_the_subdomain_and_dedupe_per_daily_limit() {
    let c = memory(1_000);
    key(&c, "k", units(5), "day");
    c.execute_batch(
        "UPDATE token_market_keys SET label='Share sds_old' WHERE id='k';
         INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,subdomain,app_type,
           token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
         VALUES('sh','pool','client','Private','night-pro','codex',-1,0,0,'active','2026-01-01','2028-01-01','2026-01-01');
         INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
           app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
         VALUES('o','sh','client','seller','seller@example.test','codex','codex_oauth',10,10,50,'active',1,1);
         INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,
           buyer_email,provider_user_id,entitlement_id,status,created_ms,updated_ms,overflow_key_id)
         VALUES('sub','paid','o','sh','client','b','buyer@example.org','seller','e','active',1,1,'k');",
    ).unwrap();
    audit(
        &c,
        "b",
        "share_daily_overflow",
        "k",
        json!({"subscriptionId":"sub"}),
        T,
    )
    .unwrap();
    let scan = || scan_tx(&c, 0, vec![("b".into(), "k".into())], T).unwrap();
    for (event, added) in [("token_key_limit_low", 4), ("token_key_limit_used", 1)] {
        daily(&c, "key", "k", T / DAY, units(added));
        scan();
        scan();
        assert_eq!(count(&c, event), 1);
        let p = key_payload(&c, event);
        assert_eq!(p["subscriptionId"], "sub");
        assert_eq!(p["share"], "night-pro");
        assert_eq!(p["limitUnits"], units(5).to_string());
    }
    c.execute("UPDATE shares SET subdomain='' WHERE share_id='sh'", [])
        .unwrap();
    c.execute(
        "UPDATE token_market_keys SET limit_units=?1 WHERE id='k'",
        params![units(6)],
    )
    .unwrap();
    daily(&c, "key", "k", T / DAY, units(1));
    scan();
    scan();
    assert_eq!(count(&c, "token_key_limit_used"), 2);
    let p = key_payload(&c, "token_key_limit_used");
    assert_eq!(p["limitUnits"], units(6).to_string());
    assert_eq!(p["subscriptionId"], "sub");
    assert!(p.get("share").is_none());
}

#[test]
fn personal_key_limit_notices_keep_the_original_payload() {
    let c = memory(1_000);
    key(&c, "k", units(5), "day");
    for (event, added, spent) in [
        ("token_key_limit_low", 4, 4),
        ("token_key_limit_used", 1, 5),
    ] {
        daily(&c, "key", "k", T / DAY, units(added));
        scan_tx(&c, 0, vec![("b".into(), "k".into())], T).unwrap();
        assert!(
            key_payload(&c, event)
                == json!({
                    "keyId":"k","label":"Main","limitUnits":units(5).to_string(),"limitPeriod":"day",
                    "spentUnits":units(spent).to_string(),"periodStart":(T/DAY).to_string(),"resetsAtMs":(T/DAY+1)*DAY,
                })
        );
    }
}

#[test]
fn hold_release_alone_does_not_reopen_balance_notices() {
    let c = memory(15);
    let first = wallet::reserve_wallet_tx(
        &c,
        "b",
        "token_order",
        "held-order",
        "generation",
        billing::MINIMUM,
        None,
        &time(T).unwrap(),
    )
    .unwrap();
    assert_eq!(
        scan_tx(&c, 0, vec![("b".into(), "web".into())], T).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_balance_out"), 1);
    wallet::release_hold_tx(&c, &first, &time(T + DAY).unwrap()).unwrap();
    wallet::reserve_wallet_tx(
        &c,
        "b",
        "token_order",
        "held-again",
        "generation",
        billing::MINIMUM,
        None,
        &time(T + DAY).unwrap(),
    )
    .unwrap();
    assert_eq!(
        scan_tx(&c, 0, vec![("b".into(), "web".into())], T + DAY).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_balance_out"), 1);
}

#[test]
fn same_day_income_does_not_repeat_a_balance_notice() {
    let c = memory(5);
    assert_eq!(
        scan_tx(&c, 0, vec![("b".into(), "web".into())], T).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_balance_out"), 1);
    wallet::credit_verified_topup_tx(
        &c,
        "b",
        "same-day-credit",
        1,
        "proof",
        &time(T + 3_600_000).unwrap(),
    )
    .unwrap();
    assert_eq!(
        scan_tx(&c, 0, vec![("b".into(), "web".into())], T + 3_600_000).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_balance_out"), 1);
}

#[test]
fn settlements_at_or_before_the_cursor_are_not_checked() {
    let c = memory(1_000);
    let today = T / DAY;
    key(&c, "before", units(10), "total");
    key(&c, "after", units(10), "total");
    daily(&c, "key", "before", today, units(8));
    daily(&c, "key", "after", today, units(8));
    payment(&c, "before", "m", 1, "codex", 100_000, 10);
    payment(&c, "after", "m", 2, "codex", 100_000, 10);
    assert_eq!(scan_tx(&c, 1, vec![], T).unwrap(), 2);
    let noticed: Vec<String> = c
        .prepare(
            "SELECT object_id FROM market_notification_outbox
             WHERE event_kind='token_key_limit_low' ORDER BY object_id",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<crate::db::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(noticed, vec!["after"]);
}

fn prices(entries: &[(&str, &str, i64, bool)]) -> supply::PriceBook {
    let mut book = supply::PriceBook::new();
    for &(model, supplier, ppm, ready) in entries {
        book.entry(model.into()).or_default().insert(
            supplier.into(),
            supply::Price {
                ppm,
                ready,
                cost: ppm.into(),
            },
        );
    }
    book
}

#[test]
fn key_prices_respect_scope_transient_supply_and_higher_priority_states() {
    let c = memory(1_000);
    key(&c, "k", units(5), "day");
    c.execute(
        "UPDATE token_market_keys SET max_coefficient_ppm=100000",
        [],
    )
    .unwrap();
    let row = |book: &supply::PriceBook| keys::rows(&c, "b", T + 20, book).unwrap().remove(0);
    // A higher coefficient can buy the lowest output price, provided it fits.
    let mut offers = prices(&[("m", "a", 500000, true), ("m", "b", 200000, true)]);
    offers.get_mut("m").unwrap().get_mut("b").unwrap().cost = 600000;
    assert_eq!(row(&offers)["lowestCoefficientPpm"], 500000);
    offers.get_mut("m").unwrap().get_mut("b").unwrap().ppm = 100000;
    assert_eq!(row(&offers)["state"], "active");
    let book = prices(&[("m", "fast", 500000, true), ("m", "cheap", 100000, false)]);
    assert_eq!(row(&book)["state"], "active");
    c.execute(
        "UPDATE token_market_keys SET scope_json=json_object('fast',null)",
        [],
    )
    .unwrap();
    let full = row(&book);
    assert_eq!(full["state"], "price_blocked");
    assert_eq!(full["lowestCoefficientPpm"], 500000);
    let all = prices(&[
        ("m", "fast", 500000, true),
        ("n", "fast", 300000, true),
        ("p", "fast", 400000, true),
        ("never", "fast", 500000, true),
        ("ok", "fast", 100000, true),
    ]);
    for (i, m) in ["m", "n", "p"].into_iter().enumerate() {
        payment(&c, "k", m, i as i64 + 1, "fast", 100000, CENT);
    }
    let partial = row(&all);
    assert_eq!(partial["state"], "price_blocked");
    assert_eq!(partial["lowestCoefficientPpm"], 300000);
    payment(&c, "k", "ok", 4, "fast", 100000, CENT);
    let partial = row(&all);
    assert_eq!(partial["state"], "active");
    assert_eq!(
        partial["blockedModels"],
        json!([{"model":"p","lowestCoefficientPpm":400000},
        {"model":"n","lowestCoefficientPpm":300000}])
    );
    assert_eq!(partial["moreBlockedModels"], 1);
    assert_eq!(
        keys::rows(&c, "b", T + 8 * DAY, &all).unwrap()[0]["blockedModels"],
        json!([])
    );
    assert_eq!(
        row(&prices(&[("m", "fast", 100000, true)]))["state"],
        "active"
    );
    daily(&c, "key", "k", T / DAY, units(5));
    assert_eq!(row(&book)["state"], "exhausted");
    c.execute("UPDATE token_market_keys SET paused=1", [])
        .unwrap();
    assert_eq!(row(&book)["state"], "paused");
    c.execute("UPDATE token_market_keys SET expires_ms=?1", params![T])
        .unwrap();
    assert_eq!(row(&book)["state"], "expired");
}

fn price_payload(c: &Connection) -> Value {
    let raw: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox
        WHERE object_kind='token_price' ORDER BY created_at DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    decode(&raw).unwrap()
}

#[test]
fn price_refusals_require_recent_use_and_all_used_models_above_the_cap() {
    let c = memory(10_000);
    key(&c, "k", units(5), "total");
    c.execute(
        "UPDATE token_market_keys SET max_coefficient_ppm=100000",
        [],
    )
    .unwrap();
    let rejected = spend::Rejections::default();
    rejected.record_price("b", "k", "m", 100000);
    let mut pending = spend::Pending::default();
    spend::collect_rejections(&mut pending, rejected.drain());
    spend::scan_tx(&c, 0, &mut pending, T, |_| panic!("no history")).unwrap();
    payment(&c, "k", "m", 1, "a", 100000, CENT);
    payment(&c, "k", "n", 2, "a", 100000, CENT);
    scan_tx(&c, 0, vec![], T + 3).unwrap();
    assert_eq!(count(&c, "token_price_blocked"), 0);
    let scan = |other, now| {
        rejected.record_price("b", "k", "m", 100000);
        let mut pending = spend::Pending::default();
        spend::collect_rejections(&mut pending, rejected.drain());
        spend::scan_tx(&c, 2, &mut pending, now, |models| {
            assert_eq!(models.len(), 2);
            Ok(prices(&[("m", "a", 500000, true), ("n", "a", other, true)]))
        })
        .unwrap();
    };
    scan(100000, T + 4);
    assert_eq!(count(&c, "token_price_blocked"), 0);
    scan(300000, T + 5);
    scan(300000, T + DAY + 6);
    assert_eq!(count(&c, "token_price_blocked"), 1);
    let payload = price_payload(&c);
    assert_eq!(payload["items"].as_array().unwrap().len(), 2);
    let copy = price_notices::copy("token_price_blocked", &payload).unwrap();
    assert!(copy.zh.contains("上限 1 折") && copy.en.contains("50% off"));
    // Withdrawn before it was sent: the next refusal says it again.
    c.execute(
        "UPDATE market_notification_outbox SET delivered_channels='superseded'",
        [],
    )
    .unwrap();
    scan(300000, T + 6);
    assert_eq!(count(&c, "token_price_blocked"), 2);
    // Back over the cap more than a week after the last notice.
    let later = T + 8 * DAY;
    payment(&c, "k", "m", 8 * DAY - 2, "a", 100000, CENT);
    payment(&c, "k", "n", 8 * DAY - 1, "a", 100000, CENT);
    scan(300000, later);
    assert_eq!(count(&c, "token_price_blocked"), 3);
    c.execute(
        "UPDATE token_market_keys SET max_coefficient_ppm=500000",
        [],
    )
    .unwrap();
    assert!(!price_notices::current_tx(&c, "b", &payload, T + 7).unwrap());
}

#[test]
fn price_increase_threshold_and_charge_confirmation_include_supplier_fallback() {
    for (price, up) in [(119000, false), (120000, false), (121000, true)] {
        assert_eq!(price_notices::raised(price, 100000), up);
    }
    let c = memory(10_000);
    key(&c, "k", units(5), "total");
    c.execute(
        "INSERT INTO token_market_products VALUES('m','m',1,json_object('a',100000,'b',500000),1)",
        [],
    )
    .unwrap();
    payment(&c, "k", "m", 1, "a", 100000, units(1));
    payment(&c, "k", "m", 2, "b", 500000, CENT);
    payment(&c, "k", "m", 3, "b", 500000, CENT);
    let cursor = scan_tx(&c, 1, vec![], T + 4).unwrap();
    assert_eq!(count(&c, "token_price_up"), 0);
    payment(&c, "k", "m", 4, "b", 500000, CENT);
    scan_tx(&c, cursor, vec![], T + 5).unwrap();
    let p = price_payload(&c);
    let copy = price_notices::copy("token_price_up", &p).unwrap();
    assert!(copy.zh.contains("1 折") && copy.zh.contains("5 折") && copy.zh.contains("$5"));
    assert!(copy.en.contains("90% off") && copy.en.contains("50% off"));
    let current = || price_notices::current_tx(&c, "b", &p, T + 6).unwrap();
    assert!(current());
    c.execute("UPDATE token_market_keys SET paused=1", [])
        .unwrap();
    assert!(!current());
    c.execute("UPDATE token_market_keys SET paused=0", [])
        .unwrap();
    c.execute(
        "UPDATE token_market_products SET sources_json=json_object('a',100000,'b',100000)",
        [],
    )
    .unwrap();
    assert!(!current());
    let mut rows = vec![json!({"model":"m"}), json!({"model":"n"})];
    price_notices::annotate(&c, "b", T + 6, &mut rows).unwrap();
    assert_eq!(
        rows[0]["priceChange"],
        json!({"fromPpm":100000,"toPpm":500000,"sinceMs":T+2})
    );
    assert!(rows[1].get("priceChange").is_none());
}

#[test]
fn paid_mode_merges_keys_and_models_and_only_a_new_high_after_24_hours_reopens_it() {
    let c = memory(10_000);
    for k in ["k", "other"] {
        key(&c, k, units(100), "total");
    }
    payment(&c, "k", "m", 1, "a", 100000, units(1));
    payment(&c, "other", "m", 2, "a", 200000, CENT);
    payment(&c, "other", "n", 3, "a", 100000, units(1));
    payment(&c, "k", "m", 4, "a", 500000, billing::MINIMUM);
    payment(&c, "other", "n", 5, "a", 500000, billing::MINIMUM);
    scan_tx(&c, 3, vec![], T + 5).unwrap();
    let p = price_payload(&c);
    assert_eq!(p["items"].as_array().unwrap().len(), 2);
    assert_eq!(p["items"][0]["previous"], 100000);
    scan_tx(&c, 0, vec![], T + DAY + 6).unwrap();
    assert_eq!(count(&c, "token_price_up"), 1);
    payment(&c, "k", "m", 6, "a", 700000, billing::MINIMUM);
    scan_tx(&c, 5, vec![], T + DAY + 4).unwrap();
    assert_eq!(count(&c, "token_price_up"), 1);
    payment(&c, "k", "m", 7, "a", 700000, CENT);
    scan_tx(&c, 6, vec![], T + DAY + 5).unwrap();
    assert_eq!(count(&c, "token_price_up"), 2);
}

#[test]
fn derived_alias_rekey_preserves_manual_products_and_notifies_paid_buyers_once() {
    use super::tests::set_price;
    use crate::model_price_catalog::load;
    let c = memory(10000);
    let model = "deepseek-v4.1-flash";
    let old = "coralbricks/deepseek-v4.1-flash";
    let current = load(&c, T / 1000).unwrap();
    let target = current.lookup(model, T / 1000).unwrap().0;
    assert_ne!(target, old);
    set_price(&c, old, 4, 20, T);
    set_price(&c, target, 5, 30, T);
    c.execute(
        "UPDATE model_price_aliases SET price_key=?1 WHERE pattern=?2",
        params![old, model],
    )
    .unwrap();
    c.execute("UPDATE model_price_aliases SET price_key='cysuo/glm-5.3-flash' WHERE pattern='glm-5.3-flash'", []).unwrap();
    c.execute(
        "INSERT INTO token_market_products VALUES
        (?1,?2,1,json_object('codex_oauth',null),1),
        ('glm-5.3-flash','chosen-by-admin',0,json_object('codex_oauth',null),1)",
        params![model, old],
    )
    .unwrap();
    key(&c, "paid-key", units(5), "total");
    payment(&c, "paid-key", model, 1, "codex_oauth", 100000, CENT);
    let at = T + 60000;
    let catalog = load(&c, at / 1000).unwrap();
    let products = supply::products(&c).unwrap();
    assert_eq!(products[0].price_key, target);
    assert_eq!(products[0].revision, 2);
    assert_eq!(products[1].price_key, "chosen-by-admin");
    assert_eq!(products[1].revision, 1);
    let scan = |ts| {
        atomic(&c, |c| {
            offer_changes::scan_tx(c, "token@router.test", T, ts, &catalog, None, || Ok(vec![]))
        })
        .unwrap();
    };
    scan(at);
    scan(at + 599999);
    assert_eq!(count(&c, "token_price_up"), 0);
    scan(at + 600000);
    load(&c, at / 1000 + 601).unwrap();
    scan(at + 700000);
    assert_eq!(count(&c, "token_price_up"), 1);
    let payload = price_payload(&c);
    assert_eq!(payload["official"][model]["from"]["base"], "$4 / $20");
    assert_eq!(payload["official"][model]["to"]["base"], "$5 / $30");
    assert!(price_notices::current_tx(&c, "b", &payload, at + 700000).unwrap());
    assert_eq!(c.query_row("SELECT count(*) FROM token_market_audit WHERE action='price_alias_changed'
        AND subject=?1 AND json_extract(details_json,'$.from')=?2 AND json_extract(details_json,'$.to')=?3",
        params![model, old, target], |r| r.get::<_, i64>(0)).unwrap(), 1);
}

#[test]
fn list_price_rise_needs_paid_usage_and_a_live_key_but_no_new_order() {
    use super::tests::set_price;
    const SOL: &str = "gpt-5.6-sol";
    for case in ["paid", "unused", "trial", "paused", "expired", "old"] {
        let c = memory(10000);
        key(&c, "private-key", units(5), "total");
        c.execute(
            "INSERT INTO token_market_products VALUES(?1,?1,1,json_object('codex_oauth',null),1)",
            params![SOL],
        )
        .unwrap();
        if case != "unused" {
            payment(
                &c,
                if case == "trial" {
                    "web"
                } else {
                    "private-key"
                },
                SOL,
                1,
                "codex_oauth",
                100000,
                CENT,
            );
        }
        match case {
            "paid" => {
                key(&c, "other-key", units(5), "total");
                payment(&c, "other-key", SOL, 2, "codex_oauth", 100000, CENT);
            }
            "paused" => {
                c.execute("UPDATE token_market_keys SET paused=1", [])
                    .unwrap();
            }
            "expired" => {
                c.execute("UPDATE token_market_keys SET expires_ms=?1", params![T + 1])
                    .unwrap();
            }
            _ => (),
        }
        let at = T + if case == "old" { 8 * DAY } else { 60000 };
        set_price(&c, SOL, 4, 20, T);
        set_price(&c, SOL, 5, 30, at);
        set_price(&c, SOL, 4, 20, at + 800000);
        let catalog = crate::model_price_catalog::load(&c, T / 1000).unwrap();
        let scan = |ts, watch: Option<&official_prices::Watch>| {
            atomic(&c, |c| {
                offer_changes::scan_tx(c, "token@router.test", T, ts, &catalog, watch, || {
                    Ok(vec![])
                })
            })
            .unwrap()
        };
        // A future generation activates without changing the revision.
        let baseline = scan(T, None);
        let pending = scan(at, Some(&baseline));
        scan(at + 599999, Some(&pending));
        assert_eq!(count(&c, "token_price_up"), 0);
        scan(at + 600000, None);
        scan(at + 700000, None);
        assert_eq!(
            count(&c, "token_price_up"),
            i64::from(case == "paid"),
            "{case}"
        );
        if case == "paid" {
            let payload = price_payload(&c);
            let copy = price_notices::copy("token_price_up", &payload).unwrap();
            assert!(
                copy.zh
                    .contains("gpt-5.6-sol 官方价从 $4 / $20 涨到 $5 / $30")
            );
            assert!(copy.en.contains("$4 / $20 to $5 / $30"));
            for private in [
                "@",
                "private-key",
                "other-key",
                "\"s\"",
                "\"b\"",
                "buyer",
                "seller",
            ] {
                assert!(!format!("{payload}{}{}", copy.zh, copy.en).contains(private));
            }
            assert!(price_notices::current_tx(&c, "b", &payload, at + 600000).unwrap());
            c.execute("UPDATE token_market_keys SET paused=1", [])
                .unwrap();
            assert!(!price_notices::current_tx(&c, "b", &payload, at + 600000).unwrap());
            c.execute("UPDATE token_market_keys SET paused=0", [])
                .unwrap();
            scan(at + 800000, None);
            scan(at + 1400000, None);
            assert_eq!(count(&c, "token_price_up"), 1);
        }
    }
}

#[test]
fn low_balance_uses_the_request_language_and_only_prints_absolute_links() {
    let url = "https://router.test/account/wallet/";
    assert_eq!(
        spend::balance_error_message(url, true, true),
        format!("余额不足 $0.10，Token 请求已停。到 {url} 充值后重试，Key 不用换。")
    );
    assert_eq!(
        spend::balance_error_message(url, false, true),
        "余额不足 $0.10，Token 请求已停。到钱包充值后重试，Key 不用换。"
    );
    assert_eq!(
        spend::voucher_hint(units(20), true, None),
        "你还有 $20.00 卡密没兑换，兑换到余额就能继续。"
    );
    assert_eq!(
        spend::voucher_hint(units(20), false, None),
        " You also have $20.00 in unredeemed vouchers. Redeem them in the wallet to continue."
    );
    assert_eq!(
        spend::voucher_hint(units(20), false, Some(url)),
        format!(" You also have $20.00 in unredeemed vouchers. Redeem them to continue: {url}")
    );
}

#[tokio::test]
async fn chinese_voucher_hint_leaves_a_space_after_the_topup_url() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use axum::http::{HeaderMap, header};

    let state = proxy_test_state(&proxy_test_config("voucher-hint"), Default::default());
    let mut headers = HeaderMap::new();
    headers.insert(header::ACCEPT_LANGUAGE, "zh-CN".parse().unwrap());
    let mut error = trial::low(billing::MINIMUM, None, false);
    if let AppError::Coded { details, .. } = &mut error {
        details["neededUnits"] = json!(billing::MINIMUM + CENT);
        details["redeemableVoucherUnits"] = json!(units(20));
    }
    let message = spend::request_error(&state, &headers, "key", "m", error).to_string();
    assert!(message.contains("http://router.test/account/wallet/ 你还有 $20.00"));
}

#[test]
fn paused_settlements_advance_the_cursor_and_retry_only_the_skipped_work() {
    for pause in [
        "UPDATE token_market_settings SET enabled=0",
        "INSERT INTO token_market_blocks VALUES('buyer','b','private owner note')",
    ] {
        let c = memory(10_000);
        key(&c, "k", units(10), "total");
        daily(&c, "key", "k", T / DAY, units(10));
        c.execute("INSERT INTO token_market_products VALUES('m','m',1,json_object('a',100000,'b',500000),1)", []).unwrap();
        payment(&c, "k", "m", 1, "a", 100000, units(1));
        for seq in 2..=4 {
            payment(&c, "k", "m", seq, "b", 500000, CENT);
        }
        c.execute(pause, []).unwrap();
        let mut pending = spend::Pending::default();
        let scan = |cursor, pending: &mut spend::Pending| {
            spend::scan_tx(&c, cursor, pending, T + 5, |_| panic!("no refusals")).unwrap()
        };
        let cursor = scan(1, &mut pending);
        assert_eq!(cursor, 4);
        assert_eq!(scan(cursor, &mut pending), cursor);
        assert_eq!(pending.len(), 1);
        for event in ["token_price_up", "token_key_limit_used"] {
            assert_eq!(count(&c, event), 0);
        }
        c.execute_batch(
            "UPDATE token_market_settings SET enabled=1; DELETE FROM token_market_blocks",
        )
        .unwrap();
        assert_eq!(scan(cursor, &mut pending), 4);
        assert!(pending.is_empty());
        assert_eq!(scan(cursor, &mut pending), 4);
        assert_eq!(count(&c, "token_price_up"), 1);
        assert_eq!(count(&c, "token_key_limit_used"), 1);
    }
}

#[test]
fn a_price_refusal_during_a_pause_does_not_consume_the_price_notice() {
    let c = memory(10_000);
    key(&c, "k", units(5), "total");
    payment(&c, "k", "m", 1, "a", 100000, CENT);
    c.execute_batch(
        "UPDATE token_market_keys SET max_coefficient_ppm=100000;
        INSERT INTO token_market_blocks VALUES('buyer','b','private owner note')",
    )
    .unwrap();
    let mut pending = spend::Pending::default();
    spend::collect_rejections(
        &mut pending,
        vec![("b".into(), "k".into(), Some(("m".into(), 100000)))],
    );
    assert_eq!(
        spend::scan_tx(&c, 1, &mut pending, T + 2, |_| panic!("paused")).unwrap(),
        1
    );
    assert_eq!(count(&c, "token_price_blocked"), 0);
    c.execute("DELETE FROM token_market_blocks", []).unwrap();
    spend::scan_tx(&c, 1, &mut pending, T + 3, |_| {
        Ok(prices(&[("m", "a", 500000, true)]))
    })
    .unwrap();
    assert_eq!(count(&c, "token_price_blocked"), 1);
    assert!(!spend::needs_prices(&pending));
}
