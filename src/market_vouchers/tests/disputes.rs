use super::*;
use dispute::Target;
use orders::{Decision, Operation::*};
use payments::{at, paid, step};

pub(super) fn admin(c: &Connection, a: &AuthSession, name: &str, id: &str) -> Value {
    let q = serde_json::from_value(json!({"view":name,"id":id})).unwrap();
    read::get(c, a, &resolvers(OWNER), &q, true, None, &at(10)).unwrap()
}

fn facts(c: &Connection, s: &AuthSession, b: &AuthSession, id: &str) -> Value {
    let snapshot: String = c
        .query_row(
            "SELECT json_array(o.version,o.state,v.state,v.version,v.holder,v.order_id,
          (SELECT count(*) FROM market_financial_risk_events),
          (SELECT count(*) FROM market_voucher_events),
          (SELECT count(*) FROM market_notification_outbox),
          (SELECT count(*) FROM market_voucher_receipts))
         FROM market_voucher_orders o JOIN market_voucher_order_items i ON i.order_id=o.id
         JOIN market_voucher_cards v ON v.id=i.card_id WHERE o.id=?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap();
    json!([snapshot, balance(c, s), balance(c, b)])
}

#[test]
fn only_the_current_parties_statements_or_their_own_deadlines_allow_an_award() {
    for decision in [Decision::Return, Decision::FalsePayment, Decision::Deliver] {
        let (c, s, b) = fixture(1000);
        let handler = actor(&c, "owner");
        let id = paid(&c, &s, &b);
        let (opener, other, role, due) = if decision == Decision::Deliver {
            (&b, &s, "seller", 1440)
        } else {
            (&s, &b, "buyer", 1450)
        };
        // Same instant, but both the earlier note and the other party's
        // opening statement must not qualify as this party's response.
        step(&c, other, &id, 2, Note, 10).unwrap();
        step(&c, opener, &id, 3, Dispute, 10).unwrap();
        let before = facts(&c, &s, &b, &id);
        let case = &view(&c, &b, "order", &id, &at(10)).unwrap()["dispute"];
        assert!(case[role].is_null());
        assert_eq!(case[format!("{role}DueAt")], at(due));
        assert_eq!(
            order_notices(&c, &id, "disputed", &[role])[0]["dueAt"],
            at(due)
        );
        for minute in [10, due - 1] {
            let error = orders::resolve(&c, &handler, &id, 4, decision, "reviewed", &at(minute))
                .unwrap_err();
            assert_eq!(error.code(), Some("VOUCHER_DECISION_TOO_EARLY"));
            let AppError::Coded { details, .. } = error else {
                panic!()
            };
            assert_eq!(details, json!({"role":role,"dueAt":at(due)}));
            assert_eq!(facts(&c, &s, &b, &id), before);
        }
        if decision == Decision::Return {
            orders::resolve(&c, &handler, &id, 4, decision, "reviewed", &at(due)).unwrap();
        } else {
            step(&c, other, &id, 4, Note, 11).unwrap();
            orders::resolve(&c, &handler, &id, 5, decision, "reviewed", &at(11)).unwrap();
        }
        let result = view(&c, &s, "order", &id, &at(due)).unwrap();
        assert_eq!(result["dispute"]["decision"]["note"], "reviewed");
        recovery::sound(&c);
    }
}

#[test]
fn escalation_gives_only_the_buyer_a_new_day() {
    let (c, s, b) = fixture(1000);
    let handler = actor(&c, "owner");
    let id = paid(&c, &s, &b);
    orders::expire_orders(&c, &at(1440)).unwrap();
    let detail = admin(&c, &handler, "order", &id);
    assert_eq!(detail["dispute"]["openedBy"], "system");
    assert!(detail["dispute"]["sellerDueAt"].is_null());
    assert_eq!(detail["dispute"]["buyerDueAt"], at(2880));
    assert_eq!(
        orders::resolve(
            &c,
            &handler,
            &id,
            3,
            Decision::Return,
            "no payment",
            &at(1440)
        )
        .unwrap_err()
        .code(),
        Some("VOUCHER_DECISION_TOO_EARLY")
    );
    orders::resolve(&c, &handler, &id, 3, Decision::Deliver, "paid", &at(1440)).unwrap();
}

#[test]
fn questions_are_scoped_signed_limited_and_only_the_last_asker_gets_replies() {
    let (c, s, b) = fixture(1000);
    let owner = actor(&c, "owner");
    let h = actor(&c, "handler");
    let id = paid(&c, &s, &b);
    assert!(orders::ask(&c, &owner, &id, 2, Target::Both, "private", AT).is_err());
    step(&c, &s, &id, 2, Dispute, 1).unwrap();
    assert!(http::require_handler(&c, &h, false).is_err());
    trust::set_dispute_handler_tx(&c, "owner", &h.email, 0, true, AT).unwrap();
    http::require_handler(&c, &h, false).unwrap();
    for party in [&b, &s] {
        assert!(orders::ask(&c, party, &id, 3, Target::Both, "private", AT).is_err());
        assert!(!read::handler_can_read(&c, &party.user_id, &id).unwrap());
    }
    for text in [" ", &"X".repeat(801)] {
        assert!(orders::ask(&c, &owner, &id, 3, Target::Buyer, text, AT).is_err());
    }
    step(&c, &b, &id, 3, Note, 2).unwrap();
    order_notices(&c, &id, "note", &["seller"]);
    let ask = AdminAction::Ask {
        order_id: id.clone(),
        version: 4,
        target: Target::Buyer,
        question: "private".into(),
    };
    for _ in 0..2 {
        transaction(&c, |tx| {
            http::apply_once(tx, &owner, "ask_once", "admin", &ask, &at(3), |tx, t| {
                orders::ask(tx, &owner, &id, 4, Target::Buyer, "private", t)
            })
        })
        .unwrap();
    }
    order_notices(&c, &id, "asked", &["buyer"]);
    assert!(step(&c, &b, &id, 4, Note, 3).is_err());
    assert!(orders::resolve(&c, &owner, &id, 4, Decision::Return, "old", &at(3)).is_err());
    step(&c, &b, &id, 5, Note, 4).unwrap();
    order_notices(&c, &id, "note", &["seller", "owner", "seller"]);
    orders::ask(&c, &h, &id, 6, Target::Seller, "private", &at(5)).unwrap();
    step(&c, &s, &id, 7, Note, 6).unwrap();
    order_notices(
        &c,
        &id,
        "note",
        &["seller", "owner", "seller", "handler", "buyer"],
    );
    orders::ask(&c, &h, &id, 8, Target::Both, "private", &at(7)).unwrap();
    order_notices(&c, &id, "asked", &["buyer", "seller", "buyer", "seller"]);
    for version in 9..16 {
        orders::ask(&c, &h, &id, version, Target::Both, "last question", &at(8)).unwrap();
    }
    assert_eq!(
        orders::ask(&c, &h, &id, 16, Target::Both, "extra", &at(9))
            .unwrap_err()
            .code(),
        Some("VOUCHER_QUESTION_LIMIT")
    );
    let detail = admin(&c, &h, "order", &id);
    assert_eq!(detail["state"], "disputed");
    assert_eq!(detail["version"], 16);
    assert_eq!(detail["dispute"]["questionCount"], 10);
    assert_eq!(detail["dispute"]["question"]["action"], "askedBoth");
    assert_eq!(detail["dispute"]["question"]["note"], "last question");
    assert_eq!(detail["dispute"]["seller"]["at"], at(6));
    assert!(
        detail["history"]
            .as_object()
            .unwrap()
            .values()
            .all(Value::is_number)
    );
    assert!(detail["history"].get("onTimePercent").is_none());
    for party in [&s, &b] {
        let own = view(&c, party, "order", &id, &at(10)).unwrap();
        assert_eq!(own["dispute"], detail["dispute"]);
        for v in [
            own,
            view(&c, party, "events", &id, &at(10)).unwrap(),
            admin(&c, party, "order", &id),
        ] {
            assert!(v.get("history").is_none() && v.get("parties").is_none());
            assert!(!v.to_string().contains("@example.test"));
        }
    }
    assert!(
        admin(&c, &h, "cases", "")["items"][0]
            .get("dispute")
            .is_none()
    );
    step(&c, &s, &id, 16, Deliver, 10).unwrap();
    assert!(!read::handler_can_read(&c, "handler", &id).unwrap());
    recovery::sound(&c);
}

#[test]
fn one_appeal_only_reviews_the_restriction_and_closes_both_reminders() {
    for decision in [Decision::ClearRestriction, Decision::Uphold] {
        let (c, s, b) = fixture(1000);
        let h = actor(&c, "handler");
        trust::set_dispute_handler_tx(&c, "owner", &h.email, 0, true, AT).unwrap();
        let id = paid(&c, &s, &b);
        let pending = || {
            crate::market_todos::find(
                &c,
                "owner",
                true,
                parse_time(AT).unwrap().timestamp_millis(),
                "owner_vouchers",
            )
        };
        step(&c, &b, &id, 2, Dispute, 1).unwrap();
        assert!(step(&c, &b, &id, 3, Appeal, 1).is_err());
        orders::resolve(
            &c,
            &h,
            &id,
            3,
            Decision::FalsePayment,
            "private ruling",
            &at(2),
        )
        .unwrap();
        assert!(pending().is_null());
        assert!(orders::resolve(&c, &h, &id, 4, Decision::Uphold, "no appeal", &at(3)).is_err());
        for actor in [&s, &h] {
            assert!(step(&c, actor, &id, 4, Appeal, 3).is_err());
        }
        for text in [" ", &"X".repeat(801)] {
            assert!(
                orders::act(
                    &c,
                    &b,
                    &resolvers(OWNER),
                    &id,
                    4,
                    Appeal,
                    Some(text),
                    &at(3)
                )
                .is_err()
            );
        }
        assert!(step(&c, &b, &id, 3, Appeal, 3).is_err());
        let before = own_cards(&c, &s, "listed", 1000);
        let wallets = (balance(&c, &s), balance(&c, &b));
        step(&c, &b, &id, 4, Appeal, 3).unwrap();
        order_notices(&c, &id, "appealed", &["handler"]);
        crate::notification_compose::check_owner_signal(
            &c,
            "market_voucher_dispute",
            &id,
            "$5.00",
            "买家申诉",
            "buyer appealed",
        );
        assert_eq!(pending()["count"], 1);
        assert_eq!(
            admin(&c, &h, "cases", "")["items"][0]["appealPending"],
            true
        );
        assert!(step(&c, &b, &id, 5, Appeal, 4).is_err());
        assert!(orders::resolve(&c, &h, &id, 4, decision, "stale", &at(4)).is_err());
        orders::resolve(&c, &h, &id, 5, decision, "private review", &at(4)).unwrap();
        let upheld = decision == Decision::Uphold;
        let detail = view(&c, &b, "order", &id, &at(5)).unwrap();
        assert_eq!(detail["state"], "returned");
        assert_eq!(detail["version"], 6);
        assert_eq!(detail["restricted"], upheld);
        assert_eq!(detail["dispute"]["decision"]["note"], "private ruling");
        assert_eq!(detail["dispute"]["appeal"]["note"], "private bank receipt");
        assert_eq!(detail["dispute"]["review"]["note"], "private review");
        assert_eq!(own_cards(&c, &s, "listed", 1000), before);
        assert_eq!((balance(&c, &s), balance(&c, &b)), wallets);
        assert!(step(&c, &b, &id, 6, Appeal, 5).is_err());
        assert!(orders::resolve(&c, &h, &id, 6, Decision::Uphold, "again", &at(5)).is_err());
        assert!(pending().is_null());
        assert_eq!(read::handler_can_read(&c, "handler", &id).unwrap(), upheld);
        let signals:String=c.query_row("SELECT group_concat(transition) FROM (SELECT transition FROM operator_alert_signal_outbox WHERE kind='market_voucher_dispute' AND entity_id=?1 ORDER BY rowid)",params![id],|r|r.get(0)).unwrap();
        assert_eq!(signals, "firing,resolved,firing,resolved");
        let checkout =
            trust::check_buyer_tx(&c, &resolvers(OWNER), "buyer", "issuer", 1000, &at(5));
        if upheld {
            assert_eq!(
                admin(&c, &h, "cases", "")["items"][0]["appealPending"],
                false
            );
            let AppError::Coded { code, details, .. } = checkout.unwrap_err() else {
                panic!()
            };
            assert_eq!(code, "VOUCHER_BUYER_RESTRICTED");
            assert_eq!(details, json!({"orderId":id,"reason":"falsePayment"}));
            order_notices(&c, &id, "upheld", &["buyer"]);
        } else {
            checkout.unwrap();
        }
        recovery::sound(&c);
    }
}

#[test]
fn late_payment_has_its_own_question_and_can_close_immediately() {
    let (c, s, b) = fixture(1000);
    let h = actor(&c, "owner");
    let id = buy(&c, &b, &listing(&c, &s, &issue(&c, &s, 1000)));
    step(&c, &b, &id, 1, Cancel, 1).unwrap();
    step(&c, &b, &id, 2, Late, 2).unwrap();
    orders::ask(&c, &h, &id, 3, Target::Both, "private", &at(3)).unwrap();
    step(&c, &s, &id, 4, Note, 4).unwrap();
    order_notices(&c, &id, "note", &["owner", "buyer"]);
    orders::resolve(
        &c,
        &h,
        &id,
        5,
        Decision::CloseLate,
        "settled externally",
        &at(5),
    )
    .unwrap();
    let d = admin(&c, &h, "order", &id);
    assert_eq!(d["dispute"]["buyer"]["at"], at(2));
    assert_eq!(d["dispute"]["decision"]["action"], "lateClosed");
    assert!(orders::ask(&c, &h, &id, 6, Target::Buyer, "closed", &at(6)).is_err());
}
