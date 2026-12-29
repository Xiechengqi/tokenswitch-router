use super::tests::{claimed_gateway, credit_request, loaded, seed};
use super::*;
use crate::market_payments as payments;

fn setup(c: &Connection, detail: &str) -> GatewayOrder {
    seed(c, "pending");
    c.execute_batch(
        "INSERT INTO market_topup_orders
        (id,user_id,channel_id,channel_revision,merchant_fingerprint,merchant_order_id,
         idempotency_key,request_fingerprint,amount_minor,credit_amount_minor,platform_fee_minor,
         platform_fee_rate_bps,cost_rate_bps,fixed_cost_minor,created_at,updated_at,status,
         gateway_order_id,payable_amount,create_request_body)
        VALUES ('review','buyer','channel',1,'merchant-fingerprint','router-review',
         'review','review',1000,980,20,200,100,3,'2026-10-01','v1','review_required',
         'gateway-review','10.0003','{\"token_id\":\"tron-usdt\"}');",
    )
    .unwrap();
    payments::open_reconciliation_case_detail_tx(
        c,
        "topup_verification_failed",
        "topup",
        "review",
        Some(detail),
        &now(),
    )
    .unwrap();
    let mut g = claimed_gateway();
    g.order_id = "gateway-review".into();
    g.merchant_order_id = "router-review".into();
    g.fiat_amount_minor = 1000;
    g.paid_source = Some("chain".into());
    g.payable_amount = Some("10.0003".into());
    g.settled_amount = Some("5.0099".into());
    g.confirmations = Some(19);
    g
}

fn run(
    c: &Connection,
    g: &GatewayOrder,
    input: &ManualCreditRequest,
) -> Result<PaymentView, AppError> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let view = payment_tx(&tx, "review", "owner", input, &loaded(), g, None, &now())?;
    tx.commit().unwrap();
    Ok(view)
}

fn decision(c: &Connection, g: &GatewayOrder, action: &str) -> ManualCreditRequest {
    let mut req = credit_request(true);
    let view = run(c, g, &req).unwrap();
    req.dry_run = false;
    req.expected_evidence = Some(view.evidence);
    req.decision = Some(action.into());
    req
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn check(c: &Connection, net: i64) {
    assert_eq!(
        count(
            c,
            "SELECT COALESCE(SUM(posted_units),0) FROM market_wallet_accounts"
        ),
        net * 86400
    );
    assert_eq!(
        count(c, "SELECT COUNT(*) FROM market_completed_topup_evidence"),
        i64::from(net > 0)
    );
    assert_eq!(
        count(c, "SELECT COUNT(*) FROM market_topup_receipts"),
        i64::from(net > 0)
    );
    assert_eq!(
        count(
            c,
            "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind IN ('topup_credited_received','topup_refunded') AND mandatory=1"
        ),
        1
    );
    assert_eq!(
        crate::market_reconcile::audit_finance_tx(c, &now()).unwrap(),
        0
    );
    assert_eq!(
        count(
            c,
            "SELECT COUNT(*) FROM market_finance_reconciliation_cases WHERE status='open'"
        ),
        0
    );
}

#[test]
fn short_and_terminal_receipts_use_frozen_rates_and_cannot_reopen() {
    for status in ["paid", "expired", "cancelled"] {
        let c = crate::test_support::database().unwrap();
        let mut g = setup(
            &c,
            if status == "paid" {
                "paid_amount_short"
            } else {
                "gateway_terminal_payment_evidence"
            },
        );
        g.status = status.into();
        let req = decision(&c, &g, "credit_received");
        assert_eq!(count(&c, "SELECT COUNT(*) FROM market_topup_receipts"), 0);
        c.execute(
            "UPDATE market_wallet_policy SET maintenance_fee_bps=9900",
            [],
        )
        .unwrap();
        run(&c, &g, &req).unwrap();
        assert!(run(&c, &g, &req).is_err());
        assert_eq!(
            count(
                &c,
                "SELECT COUNT(*) FROM market_topup_orders WHERE corrects_order_id='review' AND amount_minor=500 AND platform_fee_minor=10 AND gateway_cost_minor=8"
            ),
            1
        );
        assert_eq!(
            count(
                &c,
                "SELECT SUM(signed_units) FROM market_journal_postings WHERE account_kind='platform_fee_revenue'"
            ),
            -10 * 86400
        );
        assert_eq!(
            count(
                &c,
                "SELECT COUNT(*) FROM market_topup_receipts WHERE settled_amount='5.0099'"
            ),
            1
        );
        assert!(
            payments::read_topup(&c, "review", "buyer")
                .unwrap()
                .correction_order_id
                .is_some()
        );
        replay(&c, &mut g);
        check(&c, 490);
    }
}

fn replay(c: &Connection, g: &mut GatewayOrder) {
    g.status = "paid".into();
    g.settled_amount = Some("10.0003".into());
    let event = payments::WebhookEvent {
        event_id: "resend".into(),
        event_type: "order.paid".into(),
        merchant_order_id: g.merchant_order_id.clone(),
        order_id: g.order_id.clone(),
        raw_sha256: "digest".into(),
    };
    for _ in 0..2 {
        assert!(
            payments::persist_signed_event_tx(c, "review", "merchant-fingerprint", &event, &now())
                .unwrap()
        );
        payments::queue_signed_event_reconcile_tx(c, "review", &now()).unwrap();
        assert!(!payments::queue_webhook_hint_tx(c, "review", &now()).unwrap());
        payments::apply_paid_order_tx(c, "review", "channel", 1, &loaded(), &event, g).unwrap();
    }
    assert_eq!(
        count(
            c,
            "SELECT COUNT(*) FROM market_topup_events WHERE gateway_event_id='resend' AND status='processed'"
        ),
        1
    );
    assert_eq!(
        count(
            c,
            "SELECT COUNT(*) FROM market_topup_orders WHERE id='review' AND status='expired' AND reconcile_hint_pending=0"
        ),
        1
    );
}

#[test]
fn wrong_rail_stablecoin_can_credit_original_or_capped_correction() {
    for action in ["credit", "credit_received"] {
        let c = crate::test_support::database().unwrap();
        let mut g = setup(&c, "paid_method_not_allowed");
        g.chain = Some("ethereum".into());
        g.token_id = Some("ethereum-usdc".into());
        g.confirmations = Some(20);
        let short = decision(&c, &g, "credit");
        assert!(run(&c, &g, &short).is_err());
        g.settled_amount = Some("12".into());
        run(&c, &g, &decision(&c, &g, action)).unwrap();
        assert_eq!(
            count(
                &c,
                "SELECT COUNT(*) FROM market_topup_orders WHERE corrects_order_id='review'"
            ),
            i64::from(action == "credit_received")
        );
        check(&c, 980);
    }
}

#[test]
fn non_stablecoin_is_refund_only_and_refund_is_final() {
    let c = crate::test_support::database().unwrap();
    let mut g = setup(&c, "paid_method_not_allowed");
    g.token_id = Some("tron-trx".into());
    let mut req = decision(&c, &g, "credit_received");
    assert!(run(&c, &g, &req).is_err());
    req.decision = Some("refund".into());
    for bad in ["", "abc.def", "退回", "a b", &"a".repeat(129)] {
        req.refund_reference = Some(bad.into());
        assert!(run(&c, &g, &req).is_err());
    }
    req.refund_reference = Some("R_9-1".into());
    run(&c, &g, &req).unwrap();
    assert!(
        c.execute(
            "UPDATE market_topup_orders SET refund_reference='other' WHERE id='review'",
            []
        )
        .is_err()
    );
    assert_eq!(
        payments::read_topup(&c, "review", "buyer")
            .unwrap()
            .refund_reference
            .as_deref(),
        Some("R_9-1")
    );
    g.token_id = Some("tron-usdt".into());
    assert!(run(&c, &g, &credit_request(true)).is_err());
    replay(&c, &mut g);
    check(&c, 0);
}

#[test]
fn owner_rejects_stale_gateway_reused_hash_and_short_claim() {
    let c = crate::test_support::database().unwrap();
    let g = setup(&c, "paid_amount_short");
    let req = decision(&c, &g, "credit_received");
    for field in ["status", "hash", "amount", "confirmations"] {
        let mut changed = g.clone();
        match field {
            "status" => changed.status = "expired".into(),
            "hash" => changed.tx_id = Some("different".into()),
            "amount" => changed.settled_amount = Some("6".into()),
            _ => changed.confirmations = Some(12),
        }
        assert!(run(&c, &changed, &req).is_err());
    }
    let mut claimed = g.clone();
    claimed.paid_source = Some("merchant_claim".into());
    assert!(
        apply_manual_credit_tx(
            &c,
            "review",
            "owner",
            &credit_request(false),
            &loaded(),
            &claimed,
            &now()
        )
        .is_err()
    );
    c.execute("INSERT INTO market_topup_receipts(order_id,chain,token_id,tx_id,settled_amount,confirmations,receipt_fingerprint,observed_at)
        VALUES('order','tron','tron-usdt','CLAIMEDTRANSFER01','5',19,'other','t')",[]).unwrap();
    assert!(run(&c, &g, &req).is_err());
    assert_eq!(
        count(
            &c,
            "SELECT COUNT(*) FROM market_journal_transactions WHERE source_kind='topup'"
        ),
        0
    );
}

#[test]
fn concurrent_submissions_post_once() {
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let path = dir.path().join("concurrent.sqlite");
    let c = crate::test_support::database_at(&path).unwrap();
    let g = setup(&c, "paid_amount_short");
    let req = decision(&c, &g, "credit_received");
    let barrier = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let submit = || {
            let db = Connection::open(&path).unwrap();
            db.pragma_update(None, "busy_timeout", 5000_i64).unwrap();
            barrier.wait();
            run(&db, &g, &req).is_ok()
        };
        let a = scope.spawn(submit);
        let b = scope.spawn(submit);
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_ne!(results[0], results[1]);
    check(&c, 490);
}

#[test]
fn terminal_return_requires_both_payment_markers_and_does_not_touch_the_wallet() {
    let c = crate::test_support::database().unwrap();
    let mut g = setup(&c, "gateway_terminal_payment_evidence");
    g.status = "expired".into();
    g.settled_amount = None;
    assert!(run(&c, &g, &credit_request(true)).is_err());
    g.settled_amount = Some("0.009".into());
    let hash = g.tx_id.take();
    assert!(run(&c, &g, &credit_request(true)).is_err());
    g.tx_id = hash;
    let mut req = decision(&c, &g, "credit_received");
    assert!(run(&c, &g, &req).is_err());
    req.decision = Some("refund".into());
    req.refund_reference = Some("R".into());
    run(&c, &g, &req).unwrap();
    check(&c, 0);
}

#[test]
fn later_gateway_refund_reaches_the_credited_order() {
    for action in ["credit_received", "credit", "refund"] {
        let c = crate::test_support::database().unwrap();
        let mut g = setup(&c, "paid_method_not_allowed");
        g.chain = Some("ethereum".into());
        g.token_id = Some("ethereum-usdc".into());
        g.confirmations = Some(20);
        g.settled_amount = Some("12".into());
        let mut req = decision(&c, &g, action);
        req.refund_reference = (action == "refund").then(|| "R-1".into());
        run(&c, &g, &req).unwrap();
        let mut reversal = ReverseRequest {
            amount_minor: 400,
            evidence_reference: "direct-refund".into(),
            reason_code: "gateway_refund".into(),
            dry_run: false,
            expected_shortfall_minor: Some(0),
        };
        if action != "refund" {
            let paid = ReverseRequest {
                evidence_reference: c
                    .query_row("SELECT upper(tx_id) FROM market_topup_receipts", [], |r| {
                        r.get(0)
                    })
                    .unwrap(),
                ..reversal.clone()
            };
            assert_eq!(
                apply_reversal_tx(&c, "review", "owner", &paid.with_confirmation(true), &now())
                    .err()
                    .unwrap()
                    .code(),
                Some("topup_refund_incoming")
            );
            let view = apply_reversal_tx(
                &c,
                "review",
                "owner",
                &reversal.with_confirmation(true),
                &now(),
            )
            .unwrap();
            assert_eq!(view.order_id == "review", action == "credit");
        }
        for (id, kind) in [
            ("refund", "refund.recorded"),
            ("late", "refund.recorded"),
            ("new", "order.disputed"),
        ] {
            let event = payments::WebhookEvent {
                event_id: id.into(),
                event_type: kind.into(),
                merchant_order_id: g.merchant_order_id.clone(),
                order_id: g.order_id.clone(),
                raw_sha256: "digest".into(),
            };
            assert!(
                !payments::persist_signed_event_tx(
                    &c,
                    "review",
                    "merchant-fingerprint",
                    &event,
                    &now()
                )
                .unwrap()
            );
        }
        let held = payments::record_gateway_refund_tx(
            &c,
            "review",
            "merchant-fingerprint",
            "refund",
            &now(),
        )
        .unwrap();
        assert_eq!(held, action != "refund");
        let case: Option<String> = c
            .query_row(
                "SELECT object_id FROM market_finance_reconciliation_cases
                 WHERE code='external_refund_recorded' AND status='open'",
                [],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        let Some(case) = case else {
            assert_eq!(action, "refund");
            check(&c, 0);
            continue;
        };
        assert_eq!(case == "review", action == "credit");
        let page = payments::admin_topups_tx(&c, None).unwrap();
        assert!(
            page.items
                .iter()
                .any(|o| o.id == case && o.refund_recorded && o.reversed_minor == 400)
        );
        reversal.amount_minor = 600;
        reversal.evidence_reference = "gateway-refund".into();
        apply_reversal_tx(
            &c,
            &case,
            "owner",
            &reversal.with_confirmation(false),
            &now(),
        )
        .unwrap();
        let signals = "SELECT COUNT(*) FROM operator_alert_signal_outbox WHERE kind='market_gateway_external_refund' AND transition='firing'";
        let before = count(&c, signals);
        assert!(
            !payments::record_gateway_refund_tx(
                &c,
                "review",
                "merchant-fingerprint",
                "late",
                &now()
            )
            .unwrap()
        );
        assert_eq!(count(&c, signals), before);
        assert_eq!(
            count(
                &c,
                "SELECT COUNT(*) FROM market_topup_events WHERE gateway_event_id='late' AND status='processed'"
            ),
            1
        );
        assert_eq!(
            count(
                &c,
                "SELECT COUNT(*) FROM market_finance_reconciliation_cases WHERE code='external_refund_recorded' AND status='open'"
            ),
            0
        );
        assert_eq!(
            count(&c, "SELECT SUM(posted_units) FROM market_wallet_accounts"),
            0
        );
        assert_eq!(
            crate::market_reconcile::audit_finance_tx(&c, &now()).unwrap(),
            0
        );
    }
}

#[test]
fn refusals_tell_the_owner_what_to_fix_at_the_gateway() {
    let c = crate::test_support::database().unwrap();
    let mut g = setup(&c, "gateway_terminal_payment_evidence");
    let code = |g: &GatewayOrder| {
        run(&c, g, &credit_request(true))
            .err()
            .and_then(|e| e.code())
    };
    let hash = g.tx_id.take();
    g.status = "expired".into();
    g.settled_amount = None;
    assert_eq!(code(&g), Some("topup_gateway_unpaid"));
    // The owner matched the transfer in the DujiaoPay console.
    g.status = "paid".into();
    g.paid_source = Some("merchant_claim".into());
    g.settled_amount = Some("10.0003".into());
    g.tx_id = Some("othertransfer0001".into());
    assert_eq!(code(&g), Some("topup_hash_differs"));
    g.tx_id = hash;
    assert_eq!(code(&g), None);
    // A short payment the scheduled check has not picked up yet.
    c.execute(
        "UPDATE market_topup_orders SET status='expired' WHERE id='review'",
        [],
    )
    .unwrap();
    g.settled_amount = Some("5.0099".into());
    assert_eq!(code(&g), Some("topup_not_in_review"));
    // Previews only: nothing was credited.
    for table in ["market_topup_receipts", "market_topup_owner_actions"] {
        assert_eq!(count(&c, &format!("SELECT COUNT(*) FROM {table}")), 0);
    }
}
