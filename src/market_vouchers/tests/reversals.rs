use super::*;
use crate::user_notifications::voucher_bell;
use disputes::admin;
use orders::{
    Decision::{
        self, ClearRestriction, CloseLate, FalsePayment, Return, ReversalConfirmed,
        ReversalDismissed, Uphold,
    },
    Operation::*,
};
use payments::{at, paid, race, step};

fn decide(
    c: &Connection,
    a: &AuthSession,
    id: &str,
    version: i64,
    decision: Decision,
    minute: i64,
) -> Result<Value, AppError> {
    transaction(c, |tx| {
        orders::resolve(tx, a, id, version, decision, "private ruling", &at(minute))
    })
}

fn ask(
    c: &Connection,
    a: &AuthSession,
    id: &str,
    version: i64,
    text: &str,
) -> Result<Value, AppError> {
    transaction(c, |tx| {
        orders::ask(tx, a, id, version, dispute::Target::Buyer, text, &at(50))
    })
}

// Version and new evidence must be the only changes to the order and its custody.
fn snapshot(c: &Connection, s: &AuthSession, b: &AuthSession, id: &str) -> Value {
    let data:String=c.query_row("SELECT json_array(o.state,o.late_state,o.paid_at,o.delivered_at,
        v.id,v.state,v.holder,v.version,v.frozen,v.order_id,v.code_lookup,v.code_cipher,v.redeemed_journal,
        (SELECT count(*) FROM market_journal_transactions),
        (SELECT json_group_array(json_array(id,journal_id,subject_id,account_kind,signed_units)) FROM market_journal_postings))
        FROM market_voucher_orders o JOIN market_voucher_order_items i ON i.order_id=o.id
        JOIN market_voucher_cards v ON v.id=i.card_id WHERE o.id=?1",params![id], |r|r.get(0)).unwrap();
    json!([
        data,
        balance(c, s),
        balance(c, b),
        seller_record(c, s, &at(60))
    ])
}

fn todo(c: &Connection, user: &str) -> Value {
    crate::market_todos::find(
        c,
        user,
        true,
        parse_time(AT).unwrap().timestamp_millis(),
        "owner_vouchers",
    )["count"]
        .clone()
}

#[test]
fn monthly_sales_exclude_unrecovered_payments_until_settlement_or_correction() {
    use crate::market_payments::wallet_ledger::statement::Month;
    for confirmed in [false, true] {
        let (c, s, b) = fixture(1000);
        let h = actor(&c, "owner");
        let id = paid(&c, &s, &b);
        step(&c, &s, &id, 2, Deliver, 1).unwrap();
        let month = Month::parse(&at(1)[..7]).unwrap();
        let check = |unrecovered: bool| {
            let view = sales::read(&c, &s.user_id, &month).unwrap();
            let row = &view["totals"][0];
            assert_eq!(row["totalMinor"], 500);
            assert_eq!(row["unrecoveredOrders"], i64::from(unrecovered));
            assert_eq!(row["unrecoveredMinor"], if unrecovered { 500 } else { 0 });
            let csv = sales::export(&c, &s.user_id, &month, true).unwrap();
            assert_eq!(csv.lines().count(), 2);
            assert!(csv.contains(",10.00,1,USD,5.00,5.00,"));
            assert!(csv.ends_with(if unrecovered {
                ",付款被撤回\r\n"
            } else {
                ",\r\n"
            }));
        };
        check(false);
        step(&c, &s, &id, 3, Reversed, 10).unwrap();
        check(true);
        if confirmed {
            decide(&c, &h, &id, 4, ReversalConfirmed, 1450).unwrap();
            check(true);
            step(&c, &b, &id, 5, Appeal, 1451).unwrap();
            check(true);
            decide(&c, &h, &id, 6, ClearRestriction, 1452).unwrap();
        } else {
            step(&c, &s, &id, 4, ReversalSettled, 11).unwrap();
        }
        check(false);
    }
}

#[test]
fn seller_reports_once_before_day_365_even_when_two_connections_race() {
    let (c, s, b) = fixture(1000);
    let h = actor(&c, "handler");
    trust::set_dispute_handler_tx(&c, "owner", &h.email, 0, true, AT).unwrap();
    let qr = "data:image/png;base64,iVBORw0KGgo=";
    save_payment(
        &c,
        &s,
        0,
        &Payment {
            qr: Some(qr.into()),
            ..payment("USD")
        },
    )
    .unwrap();
    let id = paid(&c, &s, &b);
    assert!(step(&c, &s, &id, 2, Reversed, 0).is_err());
    step(&c, &s, &id, 2, Deliver, 5).unwrap();
    let before = snapshot(&c, &s, &b, &id);
    let end = 5 + orders::REVERSAL_DAYS * 1440;
    assert!(!read::handler_can_read(&c, "handler", &id).unwrap());
    for a in [&s, &b] {
        let detail = view(&c, a, "order", &id, &at(6)).unwrap();
        assert!(detail["instructions"].is_null() && detail["qr"].is_null());
        assert_eq!(
            detail["reversalDeadline"].is_string(),
            a.user_id == s.user_id
        );
    }
    for (a, version, minute) in [
        (&b, 3, 6),
        (&h, 3, 6),
        (&s, 2, 6),
        (&s, 3, 4),
        (&s, 3, end),
        (&s, 3, end + 1),
    ] {
        assert!(step(&c, a, &id, version, Reversed, minute).is_err());
    }
    for text in [None, Some(" \n"), Some("x".repeat(801).as_str())] {
        assert!(
            transaction(&c, |tx| orders::act(
                tx,
                &s,
                &resolvers(OWNER),
                &id,
                3,
                Reversed,
                text,
                &at(6)
            ))
            .is_err()
        );
    }
    let results = race(&c, |db, _| step(db, &s, &id, 3, Reversed, end - 1));
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        step(&c, &s, &id, 4, Reversed, end - 1).unwrap_err().code(),
        Some("VOUCHER_REVERSAL_REPORTED")
    );
    assert_eq!(snapshot(&c, &s, &b, &id), before);
    assert!(read::handler_can_read(&c, "handler", &id).unwrap());
    assert_eq!(todo(&c, "owner"), 1);
    for a in [&s, &b] {
        assert!(!read::handler_can_read(&c, &a.user_id, &id).unwrap());
        assert!(todo(&c, &a.user_id).is_null());
        let detail = view(&c, a, "order", &id, &at(end)).unwrap();
        assert_eq!(detail["version"], 4);
        assert_eq!(detail["instructions"], "Reference account A");
        assert_eq!(detail["qr"], qr);
        assert!(detail["reversalDeadline"].is_null());
        assert_eq!(detail["stage"], "handler");
        assert_eq!(detail["dispute"]["seller"]["action"], "reversed");
        for op in [Appeal, Deliver, Dispute] {
            assert!(step(&c, a, &id, 4, op, end).is_err());
        }
        assert!(ask(&c, a, &id, 4, "private question").is_err());
        assert!(decide(&c, a, &id, 4, ReversalDismissed, end).is_err());
    }
    assert_eq!(admin(&c, &h, "cases", "")["items"][0]["id"], id);
    assert_eq!(admin(&c, &h, "order", &id)["qr"], qr);
    assert_eq!(
        order_notices(&c, &id, "reversed", &["buyer", "handler"])[0]["dueAt"],
        at(end - 1 + 1440)
    );
    crate::notification_compose::check_owner_signal(
        &c,
        "market_voucher_dispute",
        &id,
        "$5.00",
        "付款被撤回",
        "payment reversal",
    );
    assert!(step(&c, &b, &id, 4, ReversalSettled, end).is_err());
    decide(&c, &h, &id, 4, ReversalDismissed, end).unwrap();
    order_notices(&c, &id, "reversalDismissed", &["buyer", "seller"]);
    assert!(todo(&c, "owner").is_null());
    assert!(!read::handler_can_read(&c, "handler", &id).unwrap());
    assert_eq!(snapshot(&c, &s, &b, &id), before);
    for a in [&s, &b] {
        let detail = view(&c, a, "order", &id, &at(end)).unwrap();
        assert!(detail["instructions"].is_null() && detail["qr"].is_null());
        assert_eq!(detail["dispute"]["decision"]["action"], "reversalDismissed");
        assert!(step(&c, a, &id, 5, Note, end).is_err());
    }
    recovery::sound(&c);
}

#[test]
fn confirmation_races_repayment_without_moving_redeemed_value() {
    let (c, s, b) = fixture(1000);
    let h = actor(&c, "owner");
    let card = issue(&c, &s, 1000);
    let id = buy(&c, &b, &listing(&c, &s, &card));
    step(&c, &b, &id, 1, Paid, 0).unwrap();
    step(&c, &s, &id, 2, Deliver, 1).unwrap();
    redeem_own(&c, &b, &card, &at(2)).unwrap();
    let before = snapshot(&c, &s, &b, &id);
    step(&c, &s, &id, 3, Reversed, 10).unwrap();
    assert_eq!(snapshot(&c, &s, &b, &id), before);
    for decision in [
        Return,
        Decision::Deliver,
        FalsePayment,
        CloseLate,
        ClearRestriction,
        Uphold,
    ] {
        assert!(decide(&c, &h, &id, 4, decision, 10).is_err());
    }
    assert_eq!(
        decide(&c, &h, &id, 4, ReversalConfirmed, 1449)
            .unwrap_err()
            .code(),
        Some("VOUCHER_DECISION_TOO_EARLY")
    );
    let results = race(&c, |db, i| {
        if i == 0 {
            decide(db, &h, &id, 4, ReversalConfirmed, 1450)
        } else {
            step(db, &s, &id, 4, ReversalSettled, 1450)
        }
    });
    assert_ne!(results[0].is_ok(), results[1].is_ok());
    let confirmed = results[0].is_ok();
    assert_eq!(orders::restriction(&c, &id).unwrap().is_some(), confirmed);
    let detail = view(&c, &b, "order", &id, &at(1451)).unwrap();
    assert_eq!(detail["version"], 5);
    assert_eq!(
        detail["dispute"]["decision"]["action"],
        if confirmed {
            "reversalConfirmed"
        } else {
            "reversalSettled"
        }
    );
    let closed: i64 = c
        .query_row(
            "SELECT count(*) FROM market_financial_risk_events r
        JOIN market_financial_risk_events t ON t.object_id=r.id AND t.subject_id=r.subject_id
        WHERE r.kind=?1 AND r.object_id=?2 AND r.subject_id=?3 AND t.kind=?4",
            params![PAYMENT_REVERSED, id, b.user_id, trust::REVERSAL_CLOSED],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(closed, 1);
    for decision in [ReversalConfirmed, ReversalDismissed] {
        assert!(decide(&c, &h, &id, 5, decision, 1451).is_err());
    }
    for op in [ReversalSettled, Reversed] {
        assert!(step(&c, &s, &id, 5, op, 1451).is_err());
    }
    assert_eq!(snapshot(&c, &s, &b, &id), before);
    recovery::sound(&c);
}

#[test]
fn delivered_restriction_follows_the_original_order_through_appeal_and_correction() {
    for review in [Uphold, ClearRestriction] {
        let (c, s, b) = fixture(2000);
        let h = actor(&c, "handler");
        trust::set_dispute_handler_tx(&c, "owner", &h.email, 0, true, AT).unwrap();
        let id = paid(&c, &s, &b);
        step(&c, &s, &id, 2, Deliver, 1).unwrap();
        let item = listing(&c, &s, &issue(&c, &s, 1000));
        let before = snapshot(&c, &s, &b, &id);
        let purchase = || {
            transaction(&c, |tx| {
                orders::buy(
                    tx,
                    &b,
                    &resolvers(OWNER),
                    &item,
                    1,
                    1,
                    unit(tx, &item),
                    false,
                    "ip",
                    &at(60),
                )
            })
        };
        step(&c, &s, &id, 3, Reversed, 10).unwrap();
        step(&c, &s, &id, 4, Note, 11).unwrap();
        ask(&c, &h, &id, 5, "private question").unwrap();
        step(&c, &b, &id, 6, Note, 51).unwrap();
        order_notices(&c, &id, "note", &["buyer", "handler", "seller"]);
        let visible = |action| voucher_bell(&c, "buyer", &id, action);
        assert!(visible("asked") && visible("reversed") && visible("note"));
        assert!(decide(&c, &h, &id, 6, ReversalConfirmed, 52).is_err());
        decide(&c, &h, &id, 7, ReversalConfirmed, 52).unwrap();
        assert!(!visible("asked") && !visible("reversed") && !visible("note"));
        assert!(visible("reversalConfirmed"));
        order_notices(&c, &id, "reversalConfirmed", &["buyer", "seller"]);
        assert!(read::handler_can_read(&c, "handler", &id).unwrap());
        assert!(todo(&c, "owner").is_null());
        let detail = admin(&c, &h, "order", &id);
        assert_eq!(detail["restricted"], true);
        assert!(detail["instructions"].is_null());
        assert!(detail["dispute"]["buyerDueAt"].is_null());
        let AppError::Coded { code, details, .. } = purchase().unwrap_err() else {
            panic!()
        };
        assert_eq!(code, "VOUCHER_BUYER_RESTRICTED");
        assert_eq!(details, json!({"orderId":id,"reason":"falsePayment"}));
        assert!(decide(&c, &h, &id, 8, Uphold, 53).is_err());
        assert!(step(&c, &s, &id, 8, Appeal, 53).is_err());
        step(&c, &b, &id, 8, Appeal, 53).unwrap();
        assert!(step(&c, &b, &id, 9, Appeal, 54).is_err());
        order_notices(&c, &id, "appealed", &["handler"]);
        assert!(voucher_bell(&c, "handler", &id, "appealed"));
        assert_eq!(
            admin(&c, &h, "cases", "")["items"][0]["appealPending"],
            true
        );
        assert_eq!(todo(&c, "owner"), 1);
        decide(&c, &h, &id, 9, review, 55).unwrap();
        assert!(!voucher_bell(&c, "handler", &id, "appealed"));
        assert!(todo(&c, "owner").is_null());
        assert!(step(&c, &b, &id, 10, Appeal, 56).is_err());
        if review == Uphold {
            assert_eq!(
                admin(&c, &h, "cases", "")["items"][0]["appealPending"],
                false
            );
            assert_eq!(
                purchase().unwrap_err().code(),
                Some("VOUCHER_BUYER_RESTRICTED")
            );
            assert!(decide(&c, &h, &id, 10, Uphold, 56).is_err());
            decide(&c, &h, &id, 10, ClearRestriction, 57).unwrap();
        }
        assert!(!read::handler_can_read(&c, "handler", &id).unwrap());
        assert_eq!(snapshot(&c, &s, &b, &id), before);
        assert!(purchase().is_ok());
        recovery::sound(&c);
    }
}

#[test]
fn restored_delivery_starts_a_fresh_case_but_keeps_the_order_question_limit() {
    let (c, s, b) = fixture(1000);
    let h = actor(&c, "owner");
    let old = buy(&c, &b, &listing(&c, &s, &issue(&c, &s, 1000)));
    transaction(&c, |tx| orders::expire_orders(tx, &at(40))).unwrap();
    let restored = step(&c, &b, &old, 2, Paid, 41).unwrap();
    let id = restored["id"].as_str().unwrap();
    assert_ne!(old, id);
    step(&c, &b, id, 1, Dispute, 42).unwrap();
    for version in 2..11 {
        ask(&c, &h, id, version, "old question").unwrap();
    }
    step(&c, &s, id, 11, Note, 50).unwrap();
    decide(&c, &h, id, 12, Decision::Deliver, 50).unwrap();
    step(&c, &s, id, 13, Reversed, 50).unwrap();
    let detail = view(&c, &b, "order", id, &at(50)).unwrap();
    let case = &detail["dispute"];
    assert_eq!(case["kind"], "reversed");
    assert_eq!(case["buyerDueAt"], at(1490));
    for field in ["question", "buyer", "decision", "sellerDueAt"] {
        assert!(case[field].is_null(), "{field}");
    }
    assert!(decide(&c, &h, id, 14, ReversalConfirmed, 50).is_err());
    step(&c, &s, id, 14, Note, 50).unwrap();
    // The earlier asker gets no reply notification in the new case.
    order_notices(&c, id, "note", &["owner", "buyer", "buyer"]);
    ask(&c, &h, id, 15, "new question").unwrap();
    assert_eq!(
        ask(&c, &h, id, 16, "extra").unwrap_err().code(),
        Some("VOUCHER_QUESTION_LIMIT")
    );
    let detail = view(&c, &b, "order", id, &at(51)).unwrap();
    assert_eq!(detail["dispute"]["question"]["note"], "new question");
    assert_eq!(detail["dispute"]["questionCount"], 10);
    decide(&c, &h, id, 16, ReversalConfirmed, 1490).unwrap();
    assert_eq!(
        view(&c, &b, "order", id, &at(1490)).unwrap()["restricted"],
        true
    );
    recovery::sound(&c);
}

#[test]
fn open_reports_affect_both_tier_and_seller_exposure_but_not_sales_or_other_views() {
    let (c, s, b) = fixture(50_000);
    let second = actor(&c, "second");
    let newcomer = actor(&c, "newcomer");
    let h = actor(&c, "owner");
    crate::market_wallet::credit_verified_topup_tx(
        &c,
        "second",
        "opening-second",
        20_000,
        "second",
        AT,
    )
    .unwrap();
    let mut sales = Vec::new();
    // Five redeemed $100 orders from two sellers qualify exactly for the next tier.
    for seller in [&s, &s, &s, &s, &second] {
        let card = issue(&c, seller, 10_000);
        let id = buy(&c, &b, &listing(&c, seller, &card));
        step(&c, &b, &id, 1, Paid, 0).unwrap();
        step(&c, seller, &id, 2, Deliver, 1).unwrap();
        redeem_own(&c, &b, &card, &at(2)).unwrap();
        sales.push(id);
    }
    let pending = buy(&c, &b, &listing(&c, &second, &issue(&c, &second, 10_000)));
    let limits = || {
        let a = trust::buyer_allowance_tx(&c, "buyer", &at(10)).unwrap();
        assert!(a.restriction.is_none());
        let (room, _) =
            trust::order_allowance_tx(&c, &resolvers(OWNER), &newcomer.user_id, "second", &at(10))
                .unwrap();
        (a.per_order_minor, a.slots, room)
    };
    let full = (50_000, 2, 10_000);
    let days = (parse_time(&at(10)).unwrap() - b.created_at.fixed_offset()).num_days();
    assert_eq!(limits(), full);
    for (index, settle) in [false, true].into_iter().enumerate() {
        let id = &sales[index];
        step(&c, &s, id, 3, Reversed, 5).unwrap();
        assert_eq!(limits(), (10_000, 1, 0));
        let record =
            || view(&c, &second, "order", &pending, &at(10)).unwrap()["buyerRecord"].clone();
        assert_eq!(
            record(),
            json!({"ageDays":days,"bought":5,"openReversals":1})
        );
        assert!(
            view(&c, &b, "order", &pending, &at(10))
                .unwrap()
                .get("buyerRecord")
                .is_none()
        );
        assert!(view(&c, &newcomer, "order", &pending, &at(10)).is_err());
        for data in [
            view(&c, &second, "orders", "", &at(10)).unwrap(),
            admin(&c, &h, "cases", ""),
            admin(&c, &h, "order", id),
        ] {
            assert!(!data.to_string().contains("buyerRecord"));
        }
        if settle {
            step(&c, &s, id, 4, ReversalSettled, 6).unwrap();
            order_notices(&c, id, "reversalSettled", &["buyer", "seller"]);
        } else {
            decide(&c, &h, id, 4, ReversalDismissed, 6).unwrap();
        }
        assert_eq!(limits(), full);
        assert_eq!(record()["openReversals"], 0);
        assert_eq!(record()["bought"], 5);
        assert!(!read::handler_can_read(&c, "owner", id).unwrap());
        assert!(step(&c, &s, id, 5, Reversed, 7).is_err());
    }
    recovery::sound(&c);
}
