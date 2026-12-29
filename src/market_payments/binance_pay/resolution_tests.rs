use super::*;

const KEY: &str = "12345678";
const EXTRA: &str = "87654321";

fn fixture() -> Connection {
    let c = crate::test_support::database().unwrap();
    c.execute_batch("PRAGMA foreign_keys=ON;
        INSERT INTO market_payment_channels(id,gateway_kind,display_name,current_revision,created_at,updated_at)
            VALUES('ch','binance_pay','test',1,'t','t');
        INSERT INTO market_payment_channel_revisions(channel_id,revision,merchant_id,merchant_fingerprint,api_key_id,
            api_secret_ciphertext,api_secret_nonce,webhook_secret_ciphertext,webhook_secret_nonce,key_version,created_at)
            VALUES('ch',1,'m','fp','binance_pay','c','n','c','n',1,'t');
        INSERT INTO market_binance_pay_accounts(id,channel_id,label,binance_uid,key_version,
            api_key_ciphertext,api_key_nonce,api_secret_ciphertext,api_secret_nonce,proxy_ciphertext,proxy_nonce,
            api_key_hint,proxy_hint,verified_at,created_at,updated_at)
            VALUES('a','ch','account','uid',1,'c','n','c','n','c','n','hint','hint','t','t','t');").unwrap();
    order(&c, "o", "buyer");
    c
}

fn order(c: &Connection, id: &str, buyer: &str) {
    let at = Utc::now() - chrono::Duration::minutes(1);
    let end = (at + chrono::Duration::minutes(25)).to_rfc3339();
    c.execute("INSERT INTO market_topup_orders(id,user_id,channel_id,channel_revision,merchant_fingerprint,
        merchant_order_id,idempotency_key,request_fingerprint,amount_minor,credit_amount_minor,
        platform_fee_minor,platform_fee_rate_bps,gateway_cost_minor,status,created_at,updated_at,
        gateway_chain,gateway_token_id,payable_amount)
        VALUES(?1,?2,'ch',1,'fp',?1,?1,'f',1000,980,20,200,13,'pending',?3,?3,'binance_pay','binance-usdt','10')",
        params![id,buyer,at.to_rfc3339()]).unwrap();
    c.execute("INSERT INTO market_binance_pay_orders(order_id,account_id,currency,amount_minor,receiver_uid,
        pay_until,grace_until,created_at,cost_rate_bps,fixed_cost_minor)
        VALUES(?1,'a','USDT',1000,'uid',?2,?2,?3,100,3)",params![id,end,at.to_rfc3339()]).unwrap();
}

fn receive(c: &Connection, key: &str, amount: &str, currency: &str, minutes_ago: i64) {
    c.execute("INSERT INTO market_binance_pay_transfers(account_id,binance_order_id,order_type,currency,
        amount_text,amount_minor,transaction_time_ms,payer_fingerprint,status,first_seen_at,updated_at)
        VALUES('a',?1,'C2C',?2,?3,?4,?5,'payer','unmatched',?6,?6)", params![
        key,currency,amount,parse_decimal_units(amount,100).ok(),
        (Utc::now()-chrono::Duration::minutes(minutes_ago)).timestamp_millis(),now()]).unwrap();
    evaluate_transfer_tx(c, "a", key).unwrap();
}

fn resolve(
    c: &Connection,
    id: &str,
    key: &str,
    action: &str,
    reference: Option<&str>,
) -> Result<(), AppError> {
    let input = ResolveRequest {
        action: action.into(),
        transfer_id: Some(key.into()),
        reason_code: None,
        outcome_reference: reference.map(str::to_owned),
        expected_updated_at: order_facts_tx(c, id)?.updated_at,
    };
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    resolve_order_tx(&tx, id, "owner", &input, &now())?;
    tx.commit().unwrap();
    Ok(())
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn check(c: &Connection, net: i64, receipts: i64) {
    assert_eq!(
        count(
            c,
            "SELECT COALESCE(SUM(posted_units),0) FROM market_wallet_accounts"
        ),
        net * 86400
    );
    assert_eq!(
        count(c, "SELECT COUNT(*) FROM market_completed_topup_evidence"),
        receipts
    );
    assert_eq!(
        count(c, "SELECT COUNT(*) FROM market_topup_receipts"),
        receipts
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
    assert_eq!(
        count(
            c,
            "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind='topup_closed_unpaid'"
        ),
        0
    );
}

#[test]
fn short_and_excess_use_frozen_fees_and_real_receipts_once() {
    for (amount, gross, net, fee, cost) in [("5", 500, 490, 10, 8), ("52.25", 5225, 5120, 105, 55)]
    {
        let c = fixture();
        receive(&c, KEY, amount, "USDT", 0);
        assert!(resolve(&c, "o", KEY, "credit", None).is_err());
        assert!(resolve(&c, "o", KEY, "dismiss", None).is_err());
        c.execute(
            "UPDATE market_wallet_policy SET maintenance_fee_bps=9999",
            [],
        )
        .unwrap();
        c.execute(
            "UPDATE market_payment_channel_settings SET fee_rate_bps=500,fixed_fee_minor=80",
            [],
        )
        .unwrap();
        resolve(&c, "o", KEY, "credit_received", None).unwrap();
        evaluate_transfer_tx(&c, "a", KEY).unwrap();
        assert!(resolve(&c, "o", KEY, "credit_received", None).is_err());
        let original = read_topup(&c, "o", "buyer").unwrap();
        assert_eq!(
            (original.status.as_str(), original.amount_minor),
            ("expired", 1000)
        );
        let correction = original.correction_order_id.unwrap();
        let view = cashier_view_tx(&c, &correction, "buyer").unwrap();
        assert_eq!(view.order.corrects_order_id.as_deref(), Some("o"));
        assert_eq!(
            (
                view.binance.amount_minor,
                view.order.credit_amount_minor,
                view.order.platform_fee_minor
            ),
            (gross, net, fee)
        );
        assert!(!view.order.buyer_view.can_pay && view.binance.receiver_uid.is_none());
        assert_eq!(
            count(
                &c,
                "SELECT gateway_cost_minor FROM market_topup_orders WHERE corrects_order_id='o'"
            ),
            cost
        );
        assert_eq!(
            count(
                &c,
                "SELECT SUM(signed_units) FROM market_journal_postings WHERE account_kind='platform_fee_revenue'"
            ),
            -fee * 86400
        );
        assert_eq!(
            count(&c, "SELECT COUNT(*) FROM market_binance_pay_orders"),
            1
        );
        assert_eq!(
            count(
                &c,
                "SELECT COUNT(*) FROM market_topup_owner_actions WHERE action='credit_manual_claim'"
            ),
            1
        );
        assert_eq!(count(&c,"SELECT COUNT(*) FROM market_notification_outbox n JOIN market_topup_orders o ON o.id=n.object_id
            WHERE n.event_kind='topup_credited_received' AND n.mandatory=1 AND o.corrects_order_id='o'"),1);
        assert_eq!(topups_tx(&c, "buyer", None).unwrap().items.len(), 2);
        let summary = owner_summary_tx(&c).unwrap();
        assert_eq!(
            (
                summary.accounts[0].today_credited_count,
                summary.accounts[0].today_credited_minor
            ),
            (1, gross)
        );
        assert!(
            c.execute(
                "UPDATE market_topup_orders SET corrects_order_id=NULL WHERE corrects_order_id='o'",
                []
            )
            .is_err()
        );
        check(&c, net, 1);
    }
}

#[test]
fn inferred_payment_is_private_until_this_id_is_claimed() {
    let c = fixture();
    receive(&c, KEY, "5.17", "USDT", 0);
    let payment = || {
        serde_json::to_value(cashier_view_tx(&c,"o","buyer").unwrap()).unwrap()["order"]["binancePayments"][0].clone()
    };
    assert_eq!(payment()["reason"], "binance_amount_mismatch");
    assert!(payment().get("received").is_none() && payment().get("receivedAt").is_none());
    assert!(
        !serde_json::to_string(&topups_tx(&c, "buyer", None).unwrap())
            .unwrap()
            .contains("5.17")
    );
    assert!(claim_transfer_tx(&c, "o", "other", KEY, Utc::now()).is_err());
    claim_transfer_tx(&c, "o", "buyer", KEY, Utc::now()).unwrap();
    assert_eq!(payment()["received"], "5.17 USDT");
    assert!(payment()["receivedAt"].is_string());
}

#[test]
fn equal_stablecoins_time_and_payer_review_can_credit_only_the_order() {
    for (coin, ago, reason) in [
        ("USDC", 0, "binance_currency_mismatch"),
        ("USDT", 60, "binance_outside_window"),
        ("USDT", 0, "binance_payer_conflict"),
    ] {
        let c = fixture();
        if ago > 0 {
            claim_transfer_tx(&c, "o", "buyer", KEY, Utc::now()).unwrap();
        }
        if reason == "binance_payer_conflict" {
            c.execute(
                "INSERT INTO market_binance_pay_payers VALUES('payer','other','o','t','t')",
                [],
            )
            .unwrap();
        }
        receive(&c, KEY, "10.0000", coin, ago);
        assert_eq!(
            read_transfer_tx(&c, "a", KEY)
                .unwrap()
                .review_reason
                .as_deref(),
            Some(reason)
        );
        assert!(resolve(&c, "o", KEY, "credit_received", None).is_err());
        resolve(&c, "o", KEY, "credit", None).unwrap();
        assert_eq!(
            c.query_row("SELECT token_id FROM market_topup_receipts", [], |r| r
                .get::<_, String>(
                0
            ))
            .unwrap(),
            token_for(coin).unwrap()
        );
        check(&c, 980, 1);
    }
}

#[test]
fn refunds_are_final_including_subcent_and_unsupported_payments() {
    for (amount, coin) in [("50", "USDT"), ("10.001", "USDT"), ("10", "BTC")] {
        let c = fixture();
        receive(&c, KEY, amount, coin, 0);
        assert!(resolve(&c, "o", KEY, "credit", None).is_err());
        if amount != "50" {
            assert!(resolve(&c, "o", KEY, "credit_received", None).is_err());
        }
        for bad in [
            None,
            Some(""),
            Some("bad note"),
            Some("退款"),
            Some(&"x".repeat(65)),
        ] {
            assert!(resolve(&c, "o", KEY, "refund", bad).is_err());
        }
        resolve(&c, "o", KEY, "refund", Some("R-9")).unwrap();
        assert!(resolve(&c, "o", KEY, "credit_received", None).is_err());
        assert!(claim_transfer_tx(&c, "o", "buyer", KEY, Utc::now()).is_err());
        assert!(
            c.execute(
                "UPDATE market_binance_pay_transfers SET outcome_reference='other'",
                []
            )
            .is_err()
        );
        evaluate_transfer_tx(&c, "a", KEY).unwrap();
        let view = read_topup(&c, "o", "buyer").unwrap();
        assert_eq!(
            view.binance_payments[0].refund_reference.as_deref(),
            Some("R-9")
        );
        assert_eq!(
            count(
                &c,
                "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind='topup_refunded' AND mandatory=1"
            ),
            1
        );
        check(&c, 0, 0);
    }
}

#[test]
fn detached_transfer_can_be_claimed_by_the_right_buyer() {
    let c = fixture();
    claim_transfer_tx(&c, "o", "buyer", KEY, Utc::now()).unwrap();
    receive(&c, KEY, "10", "USDC", 0);
    resolve(&c, "o", KEY, "detach", None).unwrap();
    assert_eq!(read_transfer_tx(&c, "a", KEY).unwrap().status, "unmatched");
    assert_eq!(read_topup(&c, "o", "buyer").unwrap().status, "pending");
    order(&c, "right", "other");
    claim_transfer_tx(&c, "right", "other", KEY, Utc::now()).unwrap();
    resolve(&c, "right", KEY, "credit", None).unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT posted_units FROM market_wallet_accounts WHERE user_id='other'"
        ),
        980 * 86400
    );
    check(&c, 980, 1);
    resolve(&c, "o", KEY, "dismiss", None).unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind='topup_closed_unpaid' AND object_id='o'"
        ),
        1
    );
}

#[test]
fn duplicate_can_be_credited_once_or_refunded_without_touching_original() {
    for action in ["refund", "credit_received"] {
        let c = fixture();
        receive(&c, KEY, "10", "USDT", 0);
        let before = order_facts_tx(&c, "o").unwrap();
        receive(&c, EXTRA, "10", "USDT", 0);
        evaluate_transfer_tx(&c, "a", EXTRA).unwrap();
        assert_eq!(
            count(
                &c,
                "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind='topup_duplicate_payment' AND mandatory=1"
            ),
            1
        );
        assert!(resolve(&c, "o", EXTRA, "credit", None).is_err());
        resolve(&c, "o", EXTRA, action, Some("R-10")).unwrap();
        assert!(resolve(&c, "o", EXTRA, "credit_received", None).is_err());
        let after = order_facts_tx(&c, "o").unwrap();
        assert_eq!(after.updated_at, before.updated_at);
        assert_eq!(after.matched_transfer_id.as_deref(), Some(KEY));
        assert_eq!(after.status, "credited");
        if action == "credit_received" {
            receive(&c, "99887766", "10", "USDT", 0);
            assert!(resolve(&c, "o", "99887766", "credit_received", None).is_err());
            check(&c, 1960, 2);
        } else {
            check(&c, 980, 1);
        }
    }
}

#[test]
fn a_transfer_ignored_before_outcomes_does_not_trap_the_order() {
    let c = fixture();
    receive(&c, KEY, "5", "USDT", 0);
    c.execute(
        "UPDATE market_binance_pay_transfers SET status='ignored'",
        [],
    )
    .unwrap();
    assert!(resolve(&c, "o", KEY, "credit_received", None).is_err());
    resolve(&c, "o", KEY, "dismiss", None).unwrap();
    assert_eq!(read_topup(&c, "o", "buyer").unwrap().status, "expired");

    let c = fixture();
    receive(&c, KEY, "5", "USDT", 0);
    c.execute_batch(
        "UPDATE market_binance_pay_transfers SET status='ignored';
         UPDATE market_topup_orders SET status='pending';",
    )
    .unwrap();
    expire_orders_tx(&c, Utc::now() + chrono::Duration::days(1)).unwrap();
    assert_eq!(read_topup(&c, "o", "buyer").unwrap().status, "expired");
}
