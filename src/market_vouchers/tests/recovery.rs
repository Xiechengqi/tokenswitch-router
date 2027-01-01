use super::*;
use orders::{Decision, Operation::*};

const EXPIRED: &str = "2026-11-30T00:28:00Z";
const REPORT: &str = "00:21 bank transfer ending 9876";

fn expired() -> (Connection, AuthSession, AuthSession, String, String) {
    let (c, seller, buyer) = fixture(5000);
    let card = issue(&c, &seller, 1000);
    let old = buy(&c, &buyer, &listing(&c, &seller, &card));
    orders::expire_orders(&c, EXPIRED).unwrap();
    assert_eq!(state(&c, &card), "listed");
    sound(&c);
    (c, seller, buyer, old, card)
}

pub(super) fn sound(c: &Connection) {
    for (table, broken) in [
        (
            "market_voucher_orders",
            audit::order_broken as fn(&Connection, &str) -> Result<bool, AppError>,
        ),
        ("market_voucher_cards", audit::card_broken),
    ] {
        for row in c
            .prepare(&format!("SELECT id FROM {table}"))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
        {
            let id = row.unwrap();
            assert!(!broken(c, &id).unwrap(), "{table} {id}");
        }
    }
}

fn report(c: &Connection, buyer: &AuthSession, old: &str, time: &str) -> Result<Value, AppError> {
    transaction(c, |tx| {
        orders::act(
            tx,
            buyer,
            &resolvers(OWNER),
            old,
            2,
            Paid,
            Some(REPORT),
            time,
        )
    })
}

#[test]
fn withdrawing_a_recovery_restores_only_the_original_strike() {
    let (c, s, b, old, card) = expired();
    let restored = report(&c, &b, &old, EXPIRED).unwrap();
    let new = restored["id"].as_str().unwrap();
    let time = after(EXPIRED, 10).unwrap();
    transaction(&c, |tx| {
        orders::act(tx, &b, &resolvers(OWNER), new, 1, Withdraw, None, &time)
    })
    .unwrap();
    let strikes:Vec<String> = c.prepare("SELECT object_id FROM market_financial_risk_events WHERE subject_id='buyer' AND kind=?1")
        .unwrap().query_map(params![trust::UNPAID_STRIKE],|r|r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(strikes, [old]);
    assert_eq!(state(&c, &card), "listed");
    orders::act(&c, &b, &resolvers(OWNER), new, 2, Late, Some(REPORT), &time).unwrap();
    let delivered = orders::act(&c, &s, &resolvers(OWNER), new, 3, Deliver, None, &time).unwrap();
    let last = delivered["id"].as_str().unwrap();
    let middle = view(&c, &b, "order", new, &time).unwrap();
    assert_eq!(middle["reopenedAs"], last);
    assert_eq!(
        middle["reference"],
        view(&c, &b, "order", last, &time).unwrap()["reference"]
    );
    sound(&c);
}

#[test]
fn recovery_keeps_the_payment_snapshot_and_replays_the_new_id() {
    let (c, s, b) = fixture(5000);
    c.execute(
        "INSERT INTO market_fx_rate_cache VALUES(1,7200000,?1,?1)",
        params![parse_time(AT).unwrap().timestamp()],
    )
    .unwrap();
    let setup = Payment {
        qr: Some("data:image/png;base64,iVBORw0KGgo=".into()),
        ..payment("CNY")
    };
    save_payment(&c, &s, 0, &setup).unwrap();
    let card = issue(&c, &s, 1000);
    let original = listing(&c, &s, &card);
    let old = buy(&c, &b, &original);
    let snapshot = view(&c, &b, "order", &old, AT).unwrap();
    orders::expire_orders(&c, EXPIRED).unwrap();
    // A larger tier exists, but the original is still able to fill the order.
    let others = [issue(&c, &s, 1000), issue(&c, &s, 1000)];
    listings::list_cards(&c, vault(), &s, &others, 9500, EXPIRED).unwrap();
    save_payment(
        &c,
        &s,
        1,
        &Payment {
            method: "Other bank".into(),
            instructions: "New account".into(),
            ..payment("USD")
        },
    )
    .unwrap();
    c.execute("UPDATE market_fx_rate_cache SET rate_micros=6800000", [])
        .unwrap();
    trust::set_suspension_tx(&c, "owner", &s.user_id, 0, true, "pause new sales", EXPIRED).unwrap();
    let at = after(AT, 30 + 1440).unwrap();
    let r = resolvers(OWNER);
    assert!(orders::act(&c, &b, &r, &old, 2, Paid, Some(" "), &at).is_err());
    let command = Action::Order {
        order_id: old.clone(),
        version: 2,
        operation: Paid,
        note: Some(REPORT.into()),
    };
    let run = || {
        transaction(&c, |tx| {
            http::apply_once(tx, &b, "recovery-key", "user", &command, &at, |tx, t| {
                orders::act(tx, &b, &r, &old, 2, Paid, Some(REPORT), t)
            })
        })
    };
    let receipt = run().unwrap();
    let new = receipt["id"].as_str().unwrap();
    assert_ne!(new, old);
    assert_eq!(run().unwrap(), json!({"id":new,"replayed":true}));
    assert!(report(&c, &b, &old, &at).is_err());
    assert!(orders::act(&c, &b, &r, &old, 3, Paid, Some(REPORT), &at).is_err());
    let before = view(&c, &b, "order", &old, &at).unwrap();
    assert_eq!(before["reopenedAs"], new);
    assert_eq!(before["state"], "expired");
    assert_eq!(before["lateState"], "closed");
    assert!(before["stage"].is_null());
    let after = view(&c, &s, "order", new, &at).unwrap();
    assert_eq!(after["reopenedFrom"], old);
    assert_eq!(after["state"], "paid");
    assert_eq!(after["createdAt"], at);
    assert_eq!(after["priceMinor"], 3600);
    for key in [
        "quantity",
        "faceMinor",
        "priceMinor",
        "currency",
        "deadline",
        "method",
        "instructions",
        "qr",
        "multiplierBps",
        "fxRateMicros",
        "reference",
    ] {
        assert_eq!(after[key], snapshot[key], "{key}");
    }
    assert!(c.query_row("SELECT n.created_ip=o.created_ip AND n.paid_at=n.created_at AND n.listing_id=o.listing_id
        AND n.listing_version=l.version FROM market_voucher_orders n JOIN market_voucher_orders o ON o.id=n.reopened_from
        JOIN market_voucher_listings l ON l.id=n.listing_id WHERE n.id=?1",params![new],|r|r.get::<_,bool>(0)).unwrap());
    assert_eq!(state(&c, &card), "locked");
    for other in others {
        assert_eq!(state(&c, &other), "listed");
    }
    let events = view(&c, &s, "events", new, &at).unwrap();
    assert_eq!(events["items"][0]["action"], "paid");
    assert_eq!(events["items"][0]["note"], REPORT);
    assert_eq!(events["items"][1]["action"], "ordered");
    let outsider = actor(&c, "outsider");
    let query = serde_json::from_value(
        json!({"view":"orders","search":snapshot["reference"].as_str().unwrap().to_lowercase()}),
    )
    .unwrap();
    for (a, n) in [(&s, 2), (&b, 2), (&outsider, 0)] {
        let page = read::get(&c, a, &r, &query, false, None, &at).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), n);
    }
    for id in [&old[..], new] {
        assert!(view(&c, &outsider, "order", id, &at).is_err());
        assert!(view(&c, &outsider, "events", id, &at).is_err());
    }
    order_notices(&c, new, "reopened", &["seller"]);
    order_notices(&c, new, "paid", &[]);
    sound(&c);
    // The buyer sees neither the locked card nor its code before delivery.
    assert_eq!(own_cards(&c, &b, "locked", 1000)["items"], json!([]));
    assert!(reveal(&c, &b, std::slice::from_ref(&card), &at).is_err());
    orders::act(&c, &s, &r, new, 1, Deliver, None, &at).unwrap();
    assert_eq!(
        view(&c, &b, "order", new, &at).unwrap()["state"],
        "delivered"
    );
    sound(&c);
}

#[test]
fn another_tier_supplies_the_cards_and_takes_them_back_after_escalation() {
    let (c, s, b, old, card) = expired();
    let tier = listings::reprice_cards(&c, &s, std::slice::from_ref(&card), 9500, EXPIRED).unwrap();
    let receipt = report(&c, &b, &old, EXPIRED).unwrap();
    let new = receipt["id"].as_str().unwrap();
    let detail = |minutes| view(&c, &b, "order", new, &after(EXPIRED, minutes).unwrap()).unwrap();
    assert_eq!(detail(0)["priceMinor"], 500);
    assert_eq!(detail(59)["stage"], "seller_check");
    assert_eq!(detail(60)["stage"], "seller_overdue");
    sound(&c);
    for m in [1200, 1201, 1439] {
        orders::expire_orders(&c, &after(EXPIRED, m).unwrap()).unwrap();
    }
    order_notices(&c, new, "reminder", &["seller"]);
    assert_eq!(detail(1439)["state"], "paid");
    let day = after(EXPIRED, 1440).unwrap();
    orders::expire_orders(&c, &day).unwrap();
    assert_eq!(detail(1440)["state"], "disputed");
    assert!(detail(1440)["dispute"]["buyer"].is_null());
    assert_eq!(
        detail(1440)["dispute"]["buyerDueAt"],
        after(&day, 1440).unwrap()
    );
    sound(&c);
    orders::resolve(
        &c,
        &actor(&c, "operator"),
        new,
        2,
        Decision::Return,
        "No matching payment",
        &after(&day, 1440).unwrap(),
    )
    .unwrap();
    assert_eq!(state(&c, &card), "listed");
    assert_eq!(
        own_cards(&c, &s, "listed", 1000)["items"][0]["listingId"],
        tier["id"]
    );
    sound(&c);
}

#[test]
fn blocked_recovery_opens_one_late_case_with_the_reason() {
    for reason in [
        "stock",
        "tooLate",
        "falsePayment",
        "noResolver",
        "sellerOutflow",
        "buyerIncoming",
        "financeHold",
        "paused",
    ] {
        let (c, s, b, old, card) = expired();
        let mut time = EXPIRED.to_owned();
        let r = resolvers(if reason == "noResolver" { None } else { OWNER });
        match reason {
            "stock" => {
                c.execute("UPDATE market_voucher_cards SET frozen=1", [])
                    .unwrap();
            }
            "tooLate" => time = after(AT, 30 + 1441).unwrap(),
            "falsePayment" => {
                c.execute("INSERT INTO market_financial_risk_events VALUES('f',?1,'buyer','prior','{}',?2)",params![trust::FALSE_PAYMENT,AT]).unwrap();
            }
            "financeHold" => {
                crate::market_reconcile::case_tx(
                    &c,
                    "wallet_projection_mismatch",
                    "wallet",
                    &s.user_id,
                    AT,
                )
                .unwrap();
            }
            "sellerOutflow" => {
                c.execute("UPDATE market_wallet_policy SET transfer_daily_max_minor=500,transfer_max_minor=500",[]).unwrap();
            }
            "buyerIncoming" => {
                c.execute(
                    "UPDATE market_financial_risk_policy SET incoming_user_day_minor=500",
                    [],
                )
                .unwrap();
            }
            "paused" => {
                c.execute("UPDATE market_wallet_policy SET transfers_paused=1", [])
                    .unwrap();
            }
            _ => assert_eq!(reason, "noResolver"),
        }
        let q = serde_json::from_value(json!({"view":"order","id":old})).unwrap();
        assert_eq!(
            read::get(&c, &b, &r, &q, false, None, &time).unwrap()["reopenReason"],
            reason
        );
        let receipt = transaction(&c, |tx| {
            orders::act(tx, &b, &r, &old, 2, Paid, Some(REPORT), &time)
        })
        .unwrap();
        assert_eq!(receipt, json!({"id":old,"reopenReason":reason}));
        assert_eq!(
            view(&c, &b, "order", &old, &time).unwrap()["lateState"],
            "open"
        );
        assert_eq!(state(&c, &card), "listed");
        assert!(report(&c, &b, &old, &time).is_err());
        assert!(orders::act(&c, &b, &r, &old, 3, Paid, Some(REPORT), &time).is_err());
        order_notices(&c, &old, "late", &["seller"]);
        sound(&c);
    }
}

#[test]
fn seller_can_deliver_a_late_payment_using_only_the_buyers_report_and_listed_stock() {
    for cancelled in [true, false] {
        let (c, s, b) = fixture(3000);
        let r = resolvers(OWNER);
        let card = issue(&c, &s, 1000);
        let old = buy(&c, &b, &listing(&c, &s, &card));
        if cancelled {
            orders::act(&c, &b, &r, &old, 1, Cancel, None, AT).unwrap();
        } else {
            orders::expire_orders(&c, EXPIRED).unwrap();
        }
        let reporter = actor(&c, "buyer");
        let receipt = report(
            &c,
            &reporter,
            &old,
            if cancelled {
                EXPIRED
            } else {
                "2026-12-02T00:00:00Z"
            },
        )
        .unwrap();
        assert_eq!(receipt["id"], old);
        assert_eq!(
            receipt["reopenReason"],
            if cancelled { "cancelled" } else { "tooLate" }
        );
        let later = "2026-12-03T00:00:00Z";
        let operator = actor(&c, "operator");
        assert!(
            orders::resolve(&c, &operator, &old, 3, Decision::Deliver, "reviewed", later).is_err()
        );
        assert!(orders::act(&c, &b, &r, &old, 3, Deliver, None, later).is_err());
        listings::unlist_cards(&c, &s, std::slice::from_ref(&card), later).unwrap();
        reveal(&c, &s, std::slice::from_ref(&card), later).unwrap();
        let deliver = || {
            transaction(&c, |tx| {
                orders::act(tx, &s, &resolvers(None), &old, 3, Deliver, None, later)
            })
        };
        let AppError::Coded { code, details, .. } = deliver().unwrap_err() else {
            panic!("expected stock shortfall")
        };
        assert_eq!(code, "VOUCHER_REOPEN_STOCK");
        assert_eq!(details, json!({"faceMinor":1000,"missingCards":1}));
        let detail = || view(&c, &s, "order", &old, later).unwrap();
        assert_eq!(detail()["missingCards"], 1);
        assert_eq!(detail()["lateState"], "open");
        assert!(detail()["reopenedAs"].is_null());
        sound(&c);
        let replacement = issue(&c, &s, 1000);
        listing(&c, &s, &replacement);
        assert_eq!(detail()["missingCards"], 0);
        let result = deliver().unwrap();
        let new = result["id"].as_str().unwrap();
        assert_eq!(detail()["reopenedAs"], new);
        assert_eq!(detail()["lateState"], "closed");
        assert_eq!(
            view(&c, &b, "order", new, later).unwrap()["state"],
            "delivered"
        );
        assert_eq!(state(&c, &card), "held");
        assert_eq!(
            own_cards(&c, &b, "held", 1000)["items"][0]["id"],
            replacement
        );
        assert_eq!(c.query_row("SELECT count(*) FROM market_voucher_events WHERE object_kind='order' AND object_id=?1
            AND actor='buyer' AND proof_id=?2 AND action IN('ordered','paid')",params![new,reporter.financial_proof_id],|r|r.get::<_,i64>(0)).unwrap(),2);
        assert!(deliver().is_err());
        assert!(
            crate::market_todos::find(
                &c,
                "issuer",
                false,
                parse_time(later).unwrap().timestamp_millis(),
                "voucher_late"
            )
            .is_null()
        );
        order_notices(&c, new, "delivered", &["buyer", "seller"]);
        order_notices(&c, new, "reopened", &[]);
        sound(&c);
    }
}

#[test]
fn seller_delivery_of_a_large_late_payment_needs_password_confirmation() {
    let (c, s, _) = fixture(100);
    let listing = listing(&c, &s, &issue(&c, &s, 100));
    for (quantity, expected) in [(4, Risk::None), (5, Risk::Immediate), (6, Risk::Immediate)] {
        let order_id = id();
        c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,method,instructions,state,created_at,deadline,created_ip,late_state)
            VALUES(?1,?2,1,'issuer','buyer',10000,?3,5000,'USD','Bank','account','cancelled',?4,?4,'ip','open')",params![order_id,listing,quantity,AT]).unwrap();
        let action = Action::Order {
            order_id,
            version: 1,
            operation: Deliver,
            note: None,
        };
        let risk = action.risk(&c, &s, AT).unwrap();
        assert_eq!(risk, expected);
        assert_eq!(confirm(&c, &s, risk).is_err(), quantity >= 5);
    }
}

#[test]
fn two_buyers_competing_for_the_last_card_get_one_lock_and_one_case() {
    let (c, s, b, first, card) = expired();
    let other = actor(&c, "second");
    let item = listing(&c, &s, &issue(&c, &s, 1000));
    let second = buy(&c, &other, &item);
    orders::expire_orders(&c, EXPIRED).unwrap();
    let removed = own_cards(&c, &s, "listed", 1000)["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] != card)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    listings::unlist_cards(&c, &s, &[removed], EXPIRED).unwrap();
    // The same connection lock and immediate transactions as the HTTP path.
    let lock = std::sync::Mutex::new(c);
    let start = std::sync::Barrier::new(2);
    let attempt = |buyer: &AuthSession, id: &str| {
        start.wait();
        report(&lock.lock().unwrap(), buyer, id, EXPIRED).unwrap()
    };
    let results = std::thread::scope(|scope| {
        let one = scope.spawn(|| attempt(&b, &first));
        let two = scope.spawn(|| attempt(&other, &second));
        [one.join().unwrap(), two.join().unwrap()]
    });
    let c = lock.into_inner().unwrap();
    assert_eq!(
        results
            .iter()
            .filter(|v| v["reopenReason"] == "stock")
            .count(),
        1
    );
    assert_eq!(state(&c, &card), "locked");
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM market_voucher_orders WHERE reopened_from IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    sound(&c);
}

#[test]
fn one_active_recovery_and_unpaid_cooldown_follow_the_dispute_outcome() {
    for decision in [Decision::Return, Decision::FalsePayment, Decision::Deliver] {
        let (c, s, b, old, card) = expired();
        let item = own_cards(&c, &s, "listed", 1000)["items"][0]["listingId"]
            .as_str()
            .unwrap()
            .to_owned();
        let r = resolvers(OWNER);
        let mut last = String::new();
        for _ in 0..4 {
            last = buy(&c, &b, &item);
            orders::expire_orders(&c, EXPIRED).unwrap();
        }
        let restriction = || {
            trust::buyer_allowance_tx(&c, "buyer", EXPIRED)
                .unwrap()
                .restriction
        };
        assert!(matches!(
            restriction(),
            Some(trust::Restriction::Unpaid { .. })
        ));
        let receipt = report(&c, &b, &old, EXPIRED).unwrap();
        let new = receipt["id"].as_str().unwrap();
        assert!(restriction().is_none());
        assert_eq!(
            report(&c, &b, &last, EXPIRED).unwrap()["reopenReason"],
            "openRecovery"
        );
        sound(&c);
        orders::act(&c, &b, &r, new, 1, Dispute, Some("Still waiting"), EXPIRED).unwrap();
        orders::act(&c, &s, &r, new, 2, Note, Some("Checking payment"), EXPIRED).unwrap();
        assert!(restriction().is_none());
        sound(&c);
        orders::resolve(
            &c,
            &actor(&c, "operator"),
            new,
            3,
            decision,
            "Payment reviewed",
            EXPIRED,
        )
        .unwrap();
        match decision {
            Decision::Return => assert!(matches!(
                restriction(),
                Some(trust::Restriction::Unpaid { .. })
            )),
            Decision::FalsePayment => assert!(matches!(
                restriction(),
                Some(trust::Restriction::FalsePayment { .. })
            )),
            _ => assert!(restriction().is_none()),
        }
        assert_eq!(
            state(&c, &card),
            if decision == Decision::Deliver {
                "held"
            } else {
                "listed"
            }
        );
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM market_financial_risk_events WHERE kind=?1",
                params![trust::UNPAID_STRIKE],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            5
        );
        sound(&c);
    }
}

#[test]
fn payment_warning_uses_the_order_window_once_and_skips_short_windows() {
    for window in [5, 14, 15, 30, 60] {
        let (c, s, b) = fixture(1000);
        c.execute(
            "UPDATE market_voucher_policy SET payment_minutes=?1",
            params![window],
        )
        .unwrap();
        let old = buy(&c, &b, &listing(&c, &s, &issue(&c, &s, 1000)));
        c.execute("UPDATE market_voucher_policy SET payment_minutes=5", [])
            .unwrap();
        let warn = window - window / 3;
        orders::expire_orders(&c, &after(AT, warn - 1).unwrap()).unwrap();
        order_notices(&c, &old, "paymentReminder", &[]);
        for m in [warn, warn + 1, window - 1] {
            orders::expire_orders(&c, &after(AT, m).unwrap()).unwrap();
        }
        if window >= 15 {
            let notices = order_notices(&c, &old, "paymentReminder", &["buyer"]);
            assert_eq!(notices[0]["minutes"], window / 3);
            assert_eq!(notices[0]["dueAt"], after(AT, window).unwrap());
        } else {
            order_notices(&c, &old, "paymentReminder", &[]);
        }
        for _ in 0..2 {
            orders::expire_orders(&c, &after(AT, window + 3).unwrap()).unwrap();
        }
        order_notices(&c, &old, "expired", &["buyer", "seller"]);
    }
}
