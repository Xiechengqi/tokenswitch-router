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

fn daily(c: &Connection, audience: &str, subject: &str, day: i64, gross: i64) {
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

fn settled_order(c: &Connection, id: &str, key_id: &str, seq: i64) {
    let hold = wallet::reserve_wallet_tx(
        c,
        "b",
        "token_order",
        id,
        "generation",
        billing::MINIMUM,
        None,
        &time(T).unwrap(),
    )
    .unwrap();
    c.execute(
        "INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,deadline_ms,
         status,seller,input_estimate,input_cap,output_cap,reserve_units,settlement_seq,settled_ms,paid_units,due_units,unlock_ms,payout)
         VALUES(?1,'b',?2,?1,'req','m','{}',?3,1,10,'success','s',0,1,1,864000,?4,2,10,10,3,'credited')",
        params![id, key_id, hold, seq],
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
fn notice_sequences_dedupe_and_reopen_after_real_recovery() {
    let c = memory(5);
    let today = T / DAY;
    daily(&c, "buyer", "b", today, units(10));
    key(&c, "k", units(10), "total");
    daily(&c, "key", "k", today, units(8));
    let rejected = vec![("b".into(), "k".into())];
    assert_eq!(spend::scan_tx(&c, 0, rejected.clone(), T).unwrap(), 0);
    assert_eq!(count(&c, "token_balance_out"), 1);
    assert_eq!(count(&c, "token_key_limit_low"), 0); // wallet out suppresses key notices
    assert_eq!(spend::scan_tx(&c, 0, rejected, T).unwrap(), 0);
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
        spend::scan_tx(&c, 0, vec![("b".into(), "k".into())], T + DAY).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_key_limit_low"), 1);
    daily(&c, "key", "k", today + 1, units(2));
    assert_eq!(
        spend::scan_tx(&c, 0, vec![("b".into(), "k".into())], T + DAY).unwrap(),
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
        spend::scan_tx(&c, 0, vec![("b".into(), "web".into())], T).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_balance_out"), 1);
    wallet::credit_verified_topup_tx(&c, "b", "recovery", 1_000, "proof", &time(T + DAY).unwrap())
        .unwrap();
    daily(&c, "buyer", "b", today + 1, units(10));
    assert_eq!(
        spend::scan_tx(&c, 0, vec![("b".into(), "web".into())], T + DAY).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_balance_low"), 1);

    key(&c, "k", units(10), "total");
    daily(&c, "key", "k", today, units(8));
    spend::scan_tx(&c, 0, vec![("b".into(), "k".into())], T).unwrap();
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
fn payment_error_wording_contains_links_and_recovery_time() {
    let balance = spend::balance_error_message("https://router.example/account/wallet/", true);
    assert!(balance.contains("https://router.example/account/wallet/"));
    assert!(balance.contains("API key stays the same"));
    let relative = spend::balance_error_message("/account/wallet/", false);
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
    spend::scan_tx(&c, 0, vec![("b".into(), "k".into())], T).unwrap();
    assert_eq!(count(&c, "token_key_limit_low"), 0);
    assert_eq!(count(&c, "token_key_limit_used"), 1);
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
        spend::scan_tx(&c, 0, vec![("b".into(), "web".into())], T).unwrap(),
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
        spend::scan_tx(&c, 0, vec![("b".into(), "web".into())], T + DAY).unwrap(),
        0
    );
    assert_eq!(count(&c, "token_balance_out"), 1);
}

#[test]
fn same_day_income_does_not_repeat_a_balance_notice() {
    let c = memory(5);
    assert_eq!(
        spend::scan_tx(&c, 0, vec![("b".into(), "web".into())], T).unwrap(),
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
        spend::scan_tx(&c, 0, vec![("b".into(), "web".into())], T + 3_600_000).unwrap(),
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
    settled_order(&c, "order-before", "before", 1);
    settled_order(&c, "order-after", "after", 2);
    assert_eq!(spend::scan_tx(&c, 1, vec![], T).unwrap(), 2);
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
