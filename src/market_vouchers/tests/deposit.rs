use super::*;
use orders::{Decision, Operation::*};
use payments::{at, step};

#[test]
fn legacy_buy_bytes_and_fingerprint_input_are_unchanged() {
    let old = r#"{"action":"buy","listingId":"item","version":1,"quantity":2,"priceMinor":50}"#;
    let mut value: Value = serde_json::from_str(old).unwrap();
    for flag in [None, Some(false), Some(true)] {
        if let Some(flag) = flag {
            value["deposit"] = json!(flag);
        }
        let cmd: Action = serde_json::from_value(value.clone()).unwrap();
        if flag == Some(true) {
            assert_eq!(serde_json::to_value(&cmd).unwrap(), value);
        } else {
            assert_eq!(serde_json::to_vec(&cmd).unwrap(), old.as_bytes());
            assert_eq!(
                serde_json::to_vec(&("user", &cmd)).unwrap(),
                format!(r#"["user",{old}]"#).as_bytes()
            );
        }
    }
    value["deposit"] = json!(1);
    assert!(serde_json::from_value::<Action>(value).is_err());
}

fn reserve(
    c: &Connection,
    b: &AuthSession,
    listing: &str,
    n: i64,
    deposit: bool,
) -> Result<Value, AppError> {
    let price = unit(c, listing);
    let cmd = Action::Buy {
        listing_id: listing.into(),
        version: 1,
        quantity: n,
        price_minor: price,
        deposit,
    };
    transaction(c, |tx| {
        http::apply_once(tx, b, "buy-once", "user", &cmd, AT, |tx, time| {
            orders::buy(
                tx,
                b,
                &resolvers(OWNER),
                listing,
                1,
                n,
                price,
                deposit,
                "192.0.2.7",
                time,
            )
        })
    })
}

fn authorization(c: &Connection, id: &str, b: &AuthSession, selected: bool) {
    let events = c.prepare("SELECT action,actor,proof_id,note FROM market_voucher_events
        WHERE object_kind='order' AND object_id=?1 AND action IN ('depositOnDelivery','ordered') ORDER BY id").unwrap()
        .query_map(params![id], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).unwrap()
        .collect::<crate::db::Result<Vec<_>>>().unwrap();
    let mut expected = vec!["ordered"];
    if selected {
        expected.insert(0, "depositOnDelivery");
    }
    assert_eq!(
        events.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(),
        expected
    );
    for (_, actor, proof, note) in events {
        assert_eq!(actor, b.user_id);
        assert_eq!(Some(proof), b.financial_proof_id);
        assert!(note.is_empty());
    }
}

#[test]
fn only_opt_in_precedes_ordered_and_recovery_uses_the_new_buyer_proof() {
    for selected in [false, true] {
        let (c, s, b) = fixture(5000);
        let listing = listing(&c, &s, &issue(&c, &s, 1000));
        let receipt = reserve(&c, &b, &listing, 1, selected).unwrap();
        let old = receipt["id"].as_str().unwrap();
        authorization(&c, old, &b, selected);
        assert!(reserve(&c, &b, &listing, 1, !selected).is_err());
        assert_eq!(
            reserve(&c, &b, &listing, 1, selected).unwrap(),
            json!({"id":old,"replayed":true})
        );
        orders::expire_orders(&c, &at(33)).unwrap();
        let reporter = actor(&c, "buyer");
        let new = step(&c, &reporter, old, 2, Paid, 33).unwrap();
        authorization(&c, new["id"].as_str().unwrap(), &reporter, selected);
    }
}

#[test]
fn manual_redemption_keeps_the_redeemers_proof_and_amount() {
    let (c, s, b) = fixture(2000);
    let card = issue(&c, &s, 1000);
    let order = buy(&c, &b, &listing(&c, &s, &card));
    step(&c, &b, &order, 1, Paid, 1).unwrap();
    step(&c, &s, &order, 2, Deliver, 2).unwrap();
    assert_eq!(balance(&c, &b), 0);
    let redeemer = actor(&c, "buyer");
    let receipt = redeem_own(&c, &redeemer, &card, &at(3)).unwrap();
    assert_eq!(receipt["creditedMinor"], 1000);
    assert_eq!(receipt["quantity"], 1);
    assert_eq!(balance(&c, &b), units_from_minor(1000).unwrap());
    assert_eq!(
        c.query_row(
            "SELECT proof_id FROM market_voucher_events WHERE object_kind='card'
        AND object_id=?1 AND action='redeem' AND actor='buyer' AND created_at=?2",
            params![card, at(3)],
            |r| r.get::<_, Option<String>>(0)
        )
        .unwrap(),
        redeemer.financial_proof_id
    );
    recovery::sound(&c);
}

fn batch(n: i64) -> (Connection, AuthSession, AuthSession, String) {
    let (c, s, b) = fixture(10_000);
    let issued = transaction(&c, |tx| cards::issue(tx, vault(), &s, 100, n, AT)).unwrap();
    let ids = cards::batch_cards(&c, issued["id"].as_str().unwrap()).unwrap();
    save_payment(&c, &s, 0, &payment("USD")).unwrap();
    let sale = listings::list_cards(&c, vault(), &s, &ids, 5_000, AT).unwrap();
    let receipt = reserve(&c, &b, sale["id"].as_str().unwrap(), n, true).unwrap();
    (c, s, b, receipt["id"].as_str().unwrap().to_owned())
}

fn check_delivery(c: &Connection, b: &AuthSession, id: &str, n: i64, credited: bool) {
    let minor = if credited { 100 * n } else { 0 };
    assert_eq!(
        balance(c, b),
        minor * crate::market_common::MONEY_UNITS_PER_MINOR
    );
    let (held,redeemed):(i64,i64)=c.query_row("SELECT
        SUM(v.state='held' AND v.holder=o.buyer AND v.redeemed_by IS NULL AND v.redeemed_journal IS NULL),
        COUNT(e.id) FROM market_voucher_orders o JOIN market_voucher_order_items i ON i.order_id=o.id
        JOIN market_voucher_cards v ON v.id=i.card_id
        LEFT JOIN market_voucher_events e ON e.object_kind='card' AND e.object_id=v.id
        AND e.action='redeem' AND e.actor=o.buyer AND e.proof_id=?2 AND e.created_at=v.redeemed_at
        AND v.redeemed_at=o.delivered_at AND v.redeemed_by=o.buyer AND v.state='redeemed'
        WHERE o.state='delivered' AND o.id=?1",params![id,b.financial_proof_id],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!((held, redeemed), if credited { (0, n) } else { (n, 0) });
    recovery::sound(c);
    crate::market_wallet::reconcile_wallet_tx(c, &b.user_id).unwrap();
    assert_eq!(audit::audit_tx(c, &at(60)).unwrap(), 0);
}

#[test]
fn one_hundred_cards_credit_once_with_buy_proof_and_reversal_still_works() {
    let (c, s, b, id) = batch(100);
    step(&c, &actor(&c, "buyer"), &id, 1, Paid, 1).unwrap();
    let cmd = Action::Order {
        order_id: id.clone(),
        version: 2,
        operation: Deliver,
        note: None,
    };
    let deliver = || {
        transaction(&c, |tx| {
            http::apply_once(tx, &s, "deliver", "user", &cmd, &at(2), |tx, t| {
                orders::act(tx, &s, &resolvers(OWNER), &id, 2, Deliver, None, t)
            })
        })
    };
    deliver().unwrap();
    assert_eq!(deliver().unwrap(), json!({"id":id,"replayed":true}));
    assert!(step(&c, &s, &id, 2, Deliver, 3).is_err());
    check_delivery(&c, &b, &id, 100, true);
    step(&c, &s, &id, 3, Reversed, 10).unwrap();
    step(&c, &s, &id, 4, ReversalSettled, 11).unwrap();
    assert_eq!(balance(&c, &b), units_from_minor(10_000).unwrap());
    recovery::sound(&c);
}

#[test]
fn restoring_and_delivering_together_uses_the_late_buyers_proof() {
    let (c, s, _, old) = batch(2);
    orders::expire_orders(&c, &at(33)).unwrap();
    let reporter = actor(&c, "buyer");
    step(&c, &reporter, &old, 2, Late, 34).unwrap();
    let new = step(&c, &s, &old, 3, Deliver, 35).unwrap();
    let id = new["id"].as_str().unwrap();
    authorization(&c, id, &reporter, true);
    check_delivery(&c, &reporter, id, 2, true);
}

#[test]
fn award_always_delivers_but_a_finance_hold_prevents_the_deposit() {
    for hold in [false, true] {
        let (c, s, b, id) = batch(2);
        let h = actor(&c, "owner");
        step(&c, &b, &id, 1, Paid, 1).unwrap();
        step(&c, &b, &id, 2, Dispute, 2).unwrap();
        step(&c, &s, &id, 3, Note, 3).unwrap();
        if hold {
            crate::market_reconcile::case_tx(
                &c,
                "wallet_projection_mismatch",
                "wallet",
                &b.user_id,
                AT,
            )
            .unwrap();
        }
        transaction(&c, |tx| {
            orders::resolve(tx, &h, &id, 4, Decision::Deliver, "paid", &at(4))
        })
        .unwrap();
        check_delivery(&c, &b, &id, 2, !hold);
    }
}

#[test]
fn second_card_failure_rolls_back_only_the_deposit_and_releases_the_savepoint() {
    for failure in ["ABORT,'second card'", "IGNORE"] {
        let (c, s, b, id) = batch(3);
        step(&c, &b, &id, 1, Paid, 1).unwrap();
        c.execute_batch(&format!("CREATE TEMP TRIGGER fail_second BEFORE INSERT ON market_voucher_events
        WHEN NEW.action='redeem' AND EXISTS(SELECT 1 FROM market_voucher_events WHERE action='redeem')
        BEGIN SELECT RAISE({failure}); END;")).unwrap();
        transaction(&c, |tx| {
            orders::act(tx, &s, &resolvers(OWNER), &id, 2, Deliver, None, &at(2))?;
            assert!(tx.execute_batch("RELEASE voucher_deposit").is_err());
            Ok(())
        })
        .unwrap();
        check_delivery(&c, &b, &id, 3, false);
        let delivery = order_notices(&c, &id, "delivered", &["buyer", "seller"]);
        assert!(delivery.iter().all(|p| p.get("creditedMinor").is_none()));
        let detail = view(&c, &b, "order", &id, &at(3)).unwrap();
        assert_eq!(detail["deposit"], true);
        assert_eq!(detail["depositedMinor"], 0);
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM market_voucher_events WHERE action='redeem'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(c.query_row("SELECT COUNT(*) FROM market_journal_transactions WHERE source_kind='voucher' AND action='redeem'",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    }
}

#[test]
fn details_and_authorization_are_private_even_on_the_admin_route() {
    let (c, s, b, id) = batch(2);
    let h = actor(&c, "owner");
    for delivered in [false, true] {
        if delivered {
            step(&c, &b, &id, 1, Paid, 1).unwrap();
            step(&c, &s, &id, 2, Deliver, 2).unwrap();
        }
        for (viewer, admin, visible) in [
            (&b, false, true),
            (&h, true, true),
            (&s, false, false),
            (&s, true, false),
        ] {
            let read = |name| {
                if admin {
                    disputes::admin(&c, viewer, name, &id)
                } else {
                    view(&c, viewer, name, &id, &at(3)).unwrap()
                }
            };
            let detail = read("order");
            if visible {
                assert_eq!(detail["deposit"], true);
                assert_eq!(detail["depositedMinor"], if delivered { 200 } else { 0 });
            } else {
                assert!(detail.get("deposit").is_none() && detail.get("depositedMinor").is_none());
            }
            let history = read("events");
            let events = history["items"].as_array().unwrap();
            assert_eq!(
                events.iter().any(|e| e["action"] == "depositOnDelivery"),
                visible
            );
            assert_eq!(
                events.last().unwrap()["action"],
                if visible {
                    "depositOnDelivery"
                } else {
                    "ordered"
                }
            );
        }
    }
}

#[test]
fn a_later_manual_redemption_is_not_a_delivery_credit() {
    let (c, s, b) = fixture(1000);
    let card = issue(&c, &s, 1000);
    let id = buy(&c, &b, &listing(&c, &s, &card));
    step(&c, &b, &id, 1, Paid, 1).unwrap();
    step(&c, &s, &id, 2, Deliver, 2).unwrap();
    redeem_own(&c, &b, &card, &at(3)).unwrap();
    let detail = view(&c, &b, "order", &id, &at(4)).unwrap();
    assert_eq!(detail["deposit"], false);
    assert_eq!(detail["depositedMinor"], 0);
}

#[test]
fn delivery_notice_credits_only_the_buyers_copy() {
    let (c, s, b, id) = batch(2);
    step(&c, &b, &id, 1, Paid, 1).unwrap();
    step(&c, &s, &id, 2, Deliver, 2).unwrap();
    for (user, amount) in [(&b, Some(200)), (&s, None)] {
        let credited=c.query_row("SELECT json_extract(payload_json,'$.creditedMinor')
            FROM market_notification_outbox WHERE object_id=?1 AND recipient_user_id=?2
            AND event_kind='voucher_order_updated' AND json_extract(payload_json,'$.action')='delivered'",
            params![id,user.user_id],|r|r.get::<_,Option<i64>>(0)).unwrap();
        assert_eq!(credited, amount);
    }
}

#[test]
fn redeemable_total_uses_the_holder_index_and_only_available_cards() {
    let (mut c, s, b) = fixture(10_000);
    let plan = c
        .prepare(&format!("EXPLAIN QUERY PLAN {REDEEMABLE_UNITS}"))
        .unwrap()
        .query_map(params![s.user_id], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<crate::db::Result<Vec<_>>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.contains("SEARCH") && plan.contains("market_voucher_cards_holder"),
        "{plan}"
    );
    for flag in [
        "frozen=1",
        "handed_off_at='sent'",
        "handoff_review_at='pending'",
    ] {
        let id = issue(&c, &s, 1000);
        c.execute(
            &format!("UPDATE market_voucher_cards SET {flag} WHERE id=?1"),
            params![id],
        )
        .unwrap();
    }
    listing(&c, &s, &issue(&c, &s, 1000));
    issue(&c, &s, 2000);
    assert_eq!(
        redeemable_units_tx(&c, &s.user_id),
        units_from_minor(2000).unwrap()
    );
    assert_eq!(redeemable_units_tx(&c, &b.user_id), 0);
    c.record_request_sql();
    let (level, _) = crate::token_market::spend::admission_level_tx(&c, &s.user_id).unwrap();
    assert_eq!(level, crate::token_market::spend::BalanceLevel::Ok);
    assert!(
        c.query_log
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .iter()
            .all(|q| !q.contains("market_voucher_cards"))
    );
}

#[tokio::test]
async fn wallet_spend_and_rejected_key_show_the_same_unredeemed_cards() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use crate::token_market::{control, inference};
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;
    let state = proxy_test_state(&proxy_test_config("voucher-balance"), Default::default());
    let (key_id, key) = inference::tests::issue(&state).await;
    let token = "voucher-buyer-login";
    {
        let c = state.store.conn.lock().await;
        let b = actor(&c, "buyer");
        c.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            params![STANDARD.encode(Sha256::digest(token)), b.session_id],
        )
        .unwrap();
        c.execute("UPDATE token_market_settings SET enabled=1", [])
            .unwrap();
        c.execute(
            "UPDATE token_market_keys SET allow_web_search=0 WHERE id=?1",
            params![key_id],
        )
        .unwrap();
        crate::market_wallet::credit_verified_topup_tx(&c, &b.user_id, "fund", 2000, "topup", AT)
            .unwrap();
        issue(&c, &b, 2000);
    }
    let units = units_from_minor(2000).unwrap();
    for (router, path) in [
        (crate::market_payments::router(), "/v1/market-wallet"),
        (control::router(), "/v1/token-market/me/spend"),
    ] {
        let req = Request::builder()
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let response = router.with_state(state.clone()).oneshot(req).await.unwrap();
        assert_eq!(response.status(), 200);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(body["availableUnits"], "0");
        assert_eq!(body["redeemableVoucherUnits"], units.to_string());
    }
    let request = || {
        Request::builder()
            .uri("/v1/responses")
            .method("POST")
            .header("x-api-key", &key)
            .header("accept-language", "zh-CN")
            .body(Body::from(
                r#"{"model":"m","input":"find it","tools":[{"type":"web_search"}]}"#,
            ))
            .unwrap()
    };
    for failed_query in [false, true] {
        if failed_query {
            let c = state.store.conn.lock().await;
            // Preserve voucher_card_mismatch during admission and fail only REDEEMABLE_UNITS.
            c.execute_batch(
                "CREATE TEMP VIEW market_voucher_cards AS
                 SELECT id, batch_id, holder, redeemed_by, redeemed_from
                 FROM main.market_voucher_cards",
            )
            .unwrap();
        }
        let response = inference::handle(state.clone(), request()).await;
        assert_eq!(response.status(), 402);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
        let original = "免费试用不含联网搜索。充值 $0.10 以上就能继续用。";
        assert_eq!(body["code"], "token_market_balance_low");
        if failed_query {
            assert_eq!(body["message"], original);
            assert!(body["details"].get("redeemUrl").is_none());
            assert!(body["details"].get("redeemableVoucherUnits").is_none());
        } else {
            let url = "http://router.test/account/wallet/?task=redeem";
            assert_eq!(body["details"]["redeemUrl"], url);
            assert_eq!(body["details"]["redeemableVoucherUnits"], units);
            assert_eq!(
                body["message"],
                format!("{original}你还有 $20.00 卡密没兑换，兑换到余额就能继续：{url}")
            );
            assert_eq!(body["error"]["message"], body["message"]);
        }
    }

    // The same Key reaches its independent search restriction after the
    // deposit. No supplier is needed to demonstrate the balance gate cleared.
    {
        let c = state.store.conn.lock().await;
        c.execute_batch("DROP VIEW temp.market_voucher_cards")
            .unwrap();
        crate::market_finance_auth::test_session(&c, "owner");
        let b = actor(&c, "buyer");
        let s = actor(&c, "issuer");
        crate::market_wallet::credit_verified_topup_tx(
            &c,
            &s.user_id,
            "fund-seller",
            1000,
            "topup",
            AT,
        )
        .unwrap();
        let item = listing(&c, &s, &issue(&c, &s, 1000));
        let receipt = reserve(&c, &b, &item, 1, true).unwrap();
        let id = receipt["id"].as_str().unwrap();
        step(&c, &b, id, 1, Paid, 1).unwrap();
        step(&c, &s, id, 2, Deliver, 2).unwrap();
        assert_eq!(balance(&c, &b), units_from_minor(1000).unwrap());
        assert_eq!(redeemable_units_tx(&c, &b.user_id), units);
        recovery::sound(&c);
    }
    let response = inference::handle(state, request()).await;
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
    assert_eq!(body["code"], "token_market_search_unavailable");
}
