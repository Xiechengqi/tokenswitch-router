use super::*;
use orders::{
    Decision,
    Operation::{self, *},
};
use recovery::sound;

pub(super) fn at(minutes: i64) -> String {
    after(AT, minutes).unwrap()
}

pub(super) fn step(
    c: &Connection,
    party: &AuthSession,
    order: &str,
    version: i64,
    op: Operation,
    minutes: i64,
) -> Result<Value, AppError> {
    transaction(c, |tx| {
        orders::act(
            tx,
            party,
            &resolvers(OWNER),
            order,
            version,
            op,
            Some("private bank receipt"),
            &at(minutes),
        )
    })
}

pub(super) fn paid(c: &Connection, seller: &AuthSession, buyer: &AuthSession) -> String {
    let item = listing(c, seller, &issue(c, seller, 1000));
    let order = buy(c, buyer, &item);
    step(c, buyer, &order, 1, Paid, 0).unwrap();
    order
}

fn strikes(c: &Connection) -> i64 {
    c.query_row(
        "SELECT count(*) FROM market_financial_risk_events WHERE subject_id='buyer' AND kind=?1",
        params![trust::UNPAID_STRIKE],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn withdrawal_requires_the_current_paid_order_and_its_buyer() {
    let (c, s, b) = fixture(2000);
    let other = actor(&c, "other");
    let item = listing(&c, &s, &issue(&c, &s, 1000));
    let id = buy(&c, &b, &item);
    assert!(step(&c, &b, &id, 1, Withdraw, 0).is_err());
    step(&c, &b, &id, 1, Paid, 2).unwrap();
    for (party, version) in [(&s, 2), (&other, 2), (&b, 1)] {
        assert!(step(&c, party, &id, version, Withdraw, 3).is_err());
    }
    for party in [&b, &s] {
        let o = view(&c, party, "order", &id, &at(3)).unwrap();
        for (key, m) in [
            ("checkDueAt", 62),
            ("escalatesAt", 1442),
            ("freeCancelUntil", 5),
        ] {
            assert_eq!(
                parse_time(o[key].as_str().unwrap()).unwrap(),
                parse_time(&at(m)).unwrap()
            );
        }
    }
    for name in ["order", "events"] {
        assert!(view(&c, &other, name, &id, AT).is_err());
    }
    assert_eq!(
        view(&c, &other, "orders", "", AT).unwrap()["items"],
        json!([])
    );
    let query = serde_json::from_value(json!({"id":item})).unwrap();
    let public = read::public_listings(&c, None, &resolvers(OWNER), &query, AT).unwrap();
    assert!(!public.to_string().contains("checkDueAt"));
    step(&c, &s, &id, 2, Dispute, 3).unwrap();
    assert!(step(&c, &b, &id, 3, Withdraw, 4).is_err());
    step(&c, &s, &id, 3, Deliver, 5).unwrap();
    assert!(step(&c, &b, &id, 4, Withdraw, 6).is_err());
    sound(&c);
}

#[test]
fn withdrawal_replays_without_moving_money_or_erasing_the_declaration() {
    for active in [true, false] {
        let (c, s, b) = fixture(2000);
        let card = issue(&c, &s, 1000);
        let item = listing(&c, &s, &card);
        let id = buy(&c, &b, &item);
        step(&c, &b, &id, 1, Paid, 0).unwrap();
        let time = at(61);
        let hidden =
            || view(&c, &s, "myListings", "", &time).unwrap()["items"][0]["hiddenReason"].clone();
        assert_eq!(hidden(), "overdue");
        if !active {
            c.execute(
                "UPDATE market_voucher_listings SET active=0 WHERE id=?1",
                params![item],
            )
            .unwrap();
        }
        let postings = || {
            c.query_row("SELECT count(*) FROM market_journal_postings", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
        };
        let before = (postings(), balance(&c, &b), balance(&c, &s));
        let submit = |op| {
            let command = Action::Order {
                order_id: id.clone(),
                version: 2,
                operation: op,
                note: None,
            };
            let signer = actor(&c, "buyer");
            transaction(&c, |tx| {
                http::apply_once(
                    tx,
                    &signer,
                    "withdraw-test",
                    "user",
                    &command,
                    &time,
                    |tx, t| orders::act(tx, &signer, &resolvers(OWNER), &id, 2, op, None, t),
                )
            })
        };
        assert_eq!(submit(Withdraw).unwrap()["id"], id);
        assert_eq!(submit(Withdraw).unwrap()["replayed"], true);
        assert!(submit(Cancel).is_err());
        assert_eq!((postings(), balance(&c, &b), balance(&c, &s)), before);
        assert_eq!(strikes(&c), 0);
        assert_eq!(state(&c, &card), if active { "listed" } else { "held" });
        assert!(c.query_row("SELECT state='cancelled' AND paid_at IS NULL AND version=3 FROM market_voucher_orders WHERE id=?1",params![id],|r|r.get::<_,bool>(0)).unwrap());
        let events = view(&c, &b, "events", &id, &time).unwrap();
        let history: Vec<_> = events["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["action"].as_str().unwrap())
            .collect();
        assert_eq!(history, ["withdrawn", "paid", "ordered"]);
        assert_eq!(events["items"][0]["role"], "buyer");
        order_notices(&c, &id, "withdrawn", &["seller"]);
        order_notices(&c, &id, "cancelled", &[]);
        assert_eq!(
            trust::buyer_allowance_tx(&c, "buyer", &time)
                .unwrap()
                .open_count,
            0
        );
        let record = seller_record(&c, &s, &time);
        assert_eq!(record["sold"], 0);
        assert!(record["onTimePercent"].is_null());
        sound(&c);
        if active {
            assert!(hidden().is_null());
            assert_eq!(
                view(&c, &b, "buyLimit", &item, &time).unwrap()["maxMinor"],
                10_000
            );
            step(&c, &b, &id, 3, Late, 62).unwrap();
            let delivery = step(&c, &s, &id, 4, Deliver, 63).unwrap();
            let new = delivery["id"].as_str().unwrap();
            assert_ne!(new, id);
            assert_eq!(
                view(&c, &b, "order", new, &at(64)).unwrap()["state"],
                "delivered"
            );
            assert_eq!(postings(), before.0);
            sound(&c);
        }
    }
}

#[test]
fn withdrawal_grace_and_fifth_strike_follow_order_time() {
    let (c, s, b) = fixture(100);
    let item = listing(&c, &s, &issue(&c, &s, 100));
    for (when, count) in [
        (4, 0),
        (5, 0),
        (60, 0),
        (6, 1),
        (7, 2),
        (8, 3),
        (9, 4),
        (10, 5),
    ] {
        let order = buy(&c, &b, &item);
        step(&c, &b, &order, 1, Paid, 4).unwrap();
        step(
            &c,
            &b,
            &order,
            2,
            Withdraw,
            if when == 60 { 64 } else { when },
        )
        .unwrap();
        assert_eq!(strikes(&c), count);
    }
    let policy = |mins| view(&c, &b, "policy", "", &at(mins)).unwrap()["buyer"].clone();
    assert_eq!(
        policy(11)["restriction"],
        json!({"reason":"unpaid","limit":5,"until":at(190)})
    );
    assert_eq!(policy(189)["availableMinor"], 0);
    assert_eq!(policy(190)["availableMinor"], 10_000);
}

// Race two independent writers against the same file, both using the HTTP
// path's BEGIN IMMEDIATE. The losing request must see the winner's commit.
pub(super) fn race(
    c: &Connection,
    f: impl Fn(&Connection, usize) -> Result<Value, AppError> + Sync,
) -> [Result<Value, AppError>; 2] {
    c.pragma_update(None, "journal_mode", "WAL").unwrap();
    let path: String = c
        .query_row(
            "SELECT file FROM pragma_database_list WHERE name='main'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let start = std::sync::Barrier::new(2);
    let run = |i| {
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "busy_timeout", 5_000_i64).unwrap();
        start.wait();
        f(&conn, i)
    };
    std::thread::scope(|s| {
        let first = s.spawn(|| run(0));
        let second = s.spawn(|| run(1));
        [first.join().unwrap(), second.join().unwrap()]
    })
}

#[test]
fn withdrawal_and_delivery_have_one_winner() {
    let (c, s, b) = fixture(1000);
    let id = paid(&c, &s, &b);
    let answers = race(&c, |conn, i| {
        let (party, op) = [(&b, Withdraw), (&s, Deliver)][i];
        step(conn, party, &id, 2, op, 6)
    });
    assert_ne!(answers[0].is_ok(), answers[1].is_ok());
    let o = view(&c, &b, "order", &id, &at(6)).unwrap();
    assert_eq!(o["version"], 3);
    assert_eq!(
        o["state"],
        if answers[0].is_ok() {
            "cancelled"
        } else {
            "delivered"
        }
    );
    sound(&c);
}

#[test]
fn overdue_notice_survives_restarts_and_never_backfills_at_twenty_hours() {
    for first in [61, 1200] {
        let (c, s, b) = fixture(1000);
        let id = paid(&c, &s, &b);
        orders::expire_orders(&c, &at(59)).unwrap();
        order_notices(&c, &id, "overdue", &[]);
        let path: String = c
            .query_row(
                "SELECT file FROM pragma_database_list WHERE name='main'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let reopened = Connection::open(path).unwrap();
        for conn in [&c, &reopened, &c] {
            transaction(conn, |tx| housekeeping_tx(tx, vault(), &at(first))).unwrap();
        }
        if first == 61 {
            step(&c, &s, &id, 2, Note, 62).unwrap();
            orders::expire_orders(&reopened, &at(63)).unwrap();
            let notices = order_notices(&c, &id, "overdue", &["buyer", "seller"]);
            for p in notices {
                assert_eq!(p["dueAt"], at(1440));
                assert_eq!(p["payMinor"], 500);
                assert_eq!(p["status"], "paid");
            }
        } else {
            order_notices(&c, &id, "overdue", &[]);
        }
        for t in [1200, 1201, 1440] {
            orders::expire_orders(&c, &at(t)).unwrap();
        }
        order_notices(&c, &id, "reminder", &["seller"]);
        order_notices(&c, &id, "escalated", &["buyer", "seller"]);
        sound(&c);
    }
}

fn offer(c: &Connection, name: &str) -> (AuthSession, String) {
    let s = actor(c, name);
    crate::market_wallet::credit_verified_topup_tx(c, name, name, 20_000, name, AT).unwrap();
    let item = listing(c, &s, &issue(c, &s, 10_000));
    assert_eq!(listing(c, &s, &issue(c, &s, 10_000)), item);
    (s, item)
}

fn reserve(
    c: &Connection,
    b: &AuthSession,
    item: &str,
    n: i64,
    minutes: i64,
    key: &str,
) -> Result<Value, AppError> {
    let price = unit(c, item);
    let cmd = Action::Buy {
        listing_id: item.into(),
        version: 1,
        quantity: n,
        price_minor: price,
        deposit: false,
    };
    transaction(c, |tx| {
        http::apply_once(tx, b, key, "user", &cmd, &at(minutes), |tx, t| {
            orders::buy(
                tx,
                b,
                &resolvers(OWNER),
                item,
                1,
                n,
                price,
                false,
                "192.0.2.7",
                t,
            )
        })
    })
}

fn allowance(c: &Connection, b: &AuthSession, item: &str, minutes: i64, expected: i64) -> Value {
    let time = at(minutes);
    let checkout = view(c, b, "buyLimit", item, &time).unwrap();
    assert_eq!(checkout["maxMinor"], expected, "{checkout}");
    assert_eq!(
        view(c, b, "policy", "", &time).unwrap()["buyer"]["availableMinor"],
        expected
    );
    checkout
}

#[test]
fn relief_depends_on_who_raised_the_dispute_and_when() {
    for (action, minute, now, eligible) in [
        ("unpaid", 0, 10, false),
        ("paid", 0, 59, false),
        ("paid", 0, 60, true),
        ("paid", 0, 61, true),
        ("buyer", 59, 90, false),
        ("buyer", 60, 90, true),
        ("buyer", 61, 90, true),
        ("seller", 20, 90, false),
        ("seller", 61, 90, false),
        ("auto", 1440, 1441, true),
    ] {
        let (c, s, b) = fixture(1000);
        let (_, item) = offer(&c, "alternate");
        let order = buy(&c, &b, &listing(&c, &s, &issue(&c, &s, 1000)));
        if action != "unpaid" {
            step(&c, &b, &order, 1, Paid, 0).unwrap();
        }
        match action {
            "buyer" | "seller" => {
                step(
                    &c,
                    if action == "buyer" { &b } else { &s },
                    &order,
                    2,
                    Dispute,
                    minute,
                )
                .unwrap();
            }
            "auto" => orders::expire_orders(&c, &at(minute)).unwrap(),
            _ => {}
        }
        allowance(&c, &b, &item, now, if eligible { 10_000 } else { 0 });
        let detail = view(&c, &b, "order", &order, &at(now)).unwrap();
        assert_eq!(
            detail["canBuyElsewhere"] == true,
            eligible,
            "{action} {minute}"
        );
        if action == "buyer" {
            assert_eq!(detail["sellerOverdue"], false);
        }
        let result = reserve(&c, &b, &item, 1, now, "test-purchase");
        assert_eq!(result.is_ok(), eligible, "{action} {minute}");
        if eligible {
            assert_ne!(
                view(&c, &b, "order", &order, &at(now)).unwrap()["canBuyElsewhere"],
                true
            );
        } else {
            assert_eq!(result.unwrap_err().code(), Some("VOUCHER_ORDER_LIMIT"));
        }
    }
}

#[test]
fn a_single_overdue_order_leaves_one_hundred_dollars_even_when_both_go_overdue() {
    let (c, s, b) = fixture(1000);
    let (_, item) = offer(&c, "alternate");
    let (_, third) = offer(&c, "third");
    let first = paid(&c, &s, &b);
    let a = trust::buyer_allowance_tx(&c, "buyer", &at(61)).unwrap();
    assert_eq!(
        (a.open_count, a.open_minor, a.per_order_minor),
        (0, 0, 10_000)
    );
    assert_eq!(
        reserve(&c, &b, &item, 2, 61, "over-budget")
            .unwrap_err()
            .code(),
        Some("VOUCHER_ORDER_LIMIT")
    );
    let receipt = reserve(&c, &b, &item, 1, 61, "at-limit").unwrap();
    let next = receipt["id"].as_str().unwrap();
    step(&c, &b, next, 1, Paid, 62).unwrap();
    for minutes in [63, 123] {
        let checkout = allowance(&c, &b, &third, minutes, 0);
        assert_eq!(checkout["openOrders"].as_array().unwrap().len(), 2);
        assert_eq!(checkout["exemptOrderId"], first);
        let signer = actor(&c, "buyer");
        assert_eq!(
            reserve(&c, &signer, &third, 1, minutes, "third-order")
                .unwrap_err()
                .code(),
            Some("VOUCHER_ORDER_LIMIT")
        );
    }
    sound(&c);
}

#[test]
fn the_exemption_follows_the_remaining_orders_after_closure_or_seller_dispute() {
    for outcome in ["deliver", "withdraw", "return", "seller dispute"] {
        let (c, s, b) = fixture(1000);
        let (other, item) = offer(&c, "alternate");
        let (_, third) = offer(&c, "third");
        let first = paid(&c, &s, &b);
        let receipt = reserve(&c, &b, &item, 1, 61, "second-order").unwrap();
        let second = receipt["id"].as_str().unwrap();
        match outcome {
            "deliver" => {
                step(&c, &s, &first, 2, Deliver, 62).unwrap();
            }
            "withdraw" => {
                step(&c, &b, &first, 2, Withdraw, 62).unwrap();
            }
            "return" => {
                step(&c, &b, &first, 2, Dispute, 62).unwrap();
                orders::resolve(
                    &c,
                    &actor(&c, "handler"),
                    &first,
                    3,
                    Decision::Return,
                    "no payment",
                    &at(63),
                )
                .unwrap();
            }
            _ => {
                step(&c, &s, &first, 2, Dispute, 62).unwrap();
                let a = trust::buyer_allowance_tx(&c, "buyer", &at(63)).unwrap();
                assert_eq!((a.open_count, a.open_minor), (2, 11_000));
                assert!(a.exempt_order.is_none());
            }
        }
        let count = if outcome == "seller dispute" { 2 } else { 1 };
        let checkout = allowance(&c, &b, &third, 64, 0);
        assert_eq!(checkout["openOrders"].as_array().unwrap().len(), count);
        let signer = actor(&c, "buyer");
        assert_eq!(
            reserve(&c, &signer, &third, 1, 64, "not-yet-ready")
                .unwrap_err()
                .code(),
            Some("VOUCHER_ORDER_LIMIT")
        );
        step(&c, &b, second, 1, Paid, 65).unwrap();
        if outcome == "seller dispute" {
            step(&c, &s, &first, 3, Deliver, 66).unwrap();
        }
        allowance(&c, &b, &third, 66, 0);
        step(&c, &other, second, 2, Deliver, 67).unwrap();
        allowance(&c, &b, &third, 68, 10_000);
        reserve(&c, &signer, &third, 1, 68, "ready-again").unwrap();
        sound(&c);
    }
}

#[test]
fn concurrent_checkouts_cannot_spend_the_same_slot_twice() {
    let (c, s, b) = fixture(1000);
    let first = paid(&c, &s, &b);
    let listings = [offer(&c, "second").1, offer(&c, "third").1];
    let signers = [actor(&c, "buyer"), actor(&c, "buyer")];
    for item in &listings {
        allowance(&c, &b, item, 61, 10_000);
    }
    let answers = race(&c, |conn, i| {
        reserve(
            conn,
            &signers[i],
            &listings[i],
            1,
            61,
            &format!("competing-{i}"),
        )
    });
    assert_eq!(answers.iter().filter(|a| a.is_ok()).count(), 1);
    let loser = answers.iter().position(Result::is_err).unwrap();
    assert_eq!(
        answers[loser].as_ref().unwrap_err().code(),
        Some("VOUCHER_ORDER_LIMIT")
    );
    let checkout = allowance(&c, &b, &listings[loser], 61, 0);
    assert_eq!(checkout["openOrders"].as_array().unwrap().len(), 2);
    assert_eq!(checkout["exemptOrderId"], first);
    assert_eq!(
        reserve(
            &c,
            &signers[loser],
            &listings[loser],
            1,
            61,
            "stale-preview"
        )
        .unwrap_err()
        .code(),
        Some("VOUCHER_ORDER_LIMIT")
    );
    sound(&c);
}

#[test]
fn clearing_false_payment_restores_only_the_ordinary_slot() {
    let (c, s, b) = fixture(1000);
    let (_, next) = offer(&c, "next");
    let (_, third) = offer(&c, "third");
    let handler = actor(&c, "handler");
    let id = paid(&c, &s, &b);
    step(&c, &s, &id, 2, Dispute, 2).unwrap();
    step(&c, &b, &id, 3, Note, 3).unwrap();
    orders::resolve(
        &c,
        &handler,
        &id,
        4,
        Decision::FalsePayment,
        "no transfer",
        &at(3),
    )
    .unwrap();
    assert_eq!(allowance(&c, &b, &next, 4, 0)["reason"], "restricted");
    assert_eq!(
        reserve(&c, &b, &next, 1, 4, "restricted")
            .unwrap_err()
            .code(),
        Some("VOUCHER_BUYER_RESTRICTED")
    );
    orders::resolve(
        &c,
        &handler,
        &id,
        5,
        Decision::ClearRestriction,
        "corrected",
        &at(5),
    )
    .unwrap();
    allowance(&c, &b, &next, 6, 10_000);
    let receipt = reserve(&c, &b, &next, 1, 6, "allowed-once").unwrap();
    step(&c, &b, receipt["id"].as_str().unwrap(), 1, Paid, 7).unwrap();
    assert_eq!(allowance(&c, &b, &third, 68, 0)["reason"], "openOrders");
    assert_eq!(
        reserve(&c, &actor(&c, "buyer"), &third, 1, 68, "no-extra-slot")
            .unwrap_err()
            .code(),
        Some("VOUCHER_ORDER_LIMIT")
    );
}

#[test]
fn established_buyers_keep_two_slots_with_no_overdue_exemption() {
    let (c, s, b) = fixture(50_000);
    let (other, item) = offer(&c, "other");
    for i in 0..5 {
        let (seller, listing) = if i == 0 {
            (&other, item.clone())
        } else {
            (&s, listing(&c, &s, &issue(&c, &s, 10_000)))
        };
        let order = buy(&c, &b, &listing);
        step(&c, &b, &order, 1, Paid, 0).unwrap();
        step(&c, seller, &order, 2, Deliver, 0).unwrap();
        let held = own_cards(&c, &b, "held", 10_000);
        redeem_own(&c, &b, held["items"][0]["id"].as_str().unwrap(), AT).unwrap();
    }
    paid(&c, &s, &b);
    let a = trust::buyer_allowance_tx(&c, "buyer", &at(61)).unwrap();
    assert_eq!((a.slots, a.open_count, a.available_minor()), (2, 1, 50_000));
    assert!(a.exempt_order.is_none());
    reserve(&c, &b, &item, 1, 61, "regular-second").unwrap();
    assert_eq!(
        trust::buyer_allowance_tx(&c, "buyer", &at(62))
            .unwrap()
            .available_minor(),
        0
    );
}
