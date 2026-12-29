use super::*;
use crate::market_payments::payment_report::{dismiss_tx, submit_tx};

const HASH: &str = "0x123456789abcdef0";
const MERCHANT: &str = "router-00000000000000000000000000000001";

fn orders(n: usize) -> Connection {
    let c = memory();
    fixture_revision(&c, 1);
    for i in 1..=n {
        fixture_topup(&c, &i.to_string(), &format!("router-{i:032}"), "expired", 1);
    }
    c.execute(
        "UPDATE market_topup_orders SET created_at=?1,next_reconcile_at='2099-01-01'",
        params![now()],
    )
    .unwrap();
    c
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn only_recent_unsettled_orders_can_be_reported_by_their_buyer() {
    let c = orders(5);
    assert!(matches!(
        submit_tx(&c, "1", "other", HASH),
        Err(AppError::NotFound(_))
    ));
    for bad in [
        "short",
        "0123456789abcdef-",
        "0123456789abcdef中文",
        &"A".repeat(129),
    ] {
        assert!(submit_tx(&c, "1", "buyer", bad).is_err());
    }
    c.execute(
        "UPDATE market_topup_orders SET created_at=?1 WHERE id='1'",
        params![(Utc::now() - chrono::Duration::days(31)).to_rfc3339()],
    )
    .unwrap();
    c.execute(
        "UPDATE market_topup_orders SET refund_reference='r',refunded_at=?1 WHERE id='2'",
        params![now()],
    )
    .unwrap();
    correction::create_tx(&c, "3", "tron", "tron-usdt", "1.00", 100, 0, &now()).unwrap();
    c.execute(
        "UPDATE market_topup_orders SET status='pending' WHERE id='4'",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE market_topup_orders SET status='credited' WHERE id='5'",
        [],
    )
    .unwrap();
    for id in ["1", "2", "3", "4", "5"] {
        assert!(submit_tx(&c, id, "buyer", HASH).is_err());
    }
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM market_topup_orders WHERE payment_reported_at IS NOT NULL"
        ),
        0
    );
}

#[test]
fn a_report_only_wakes_lookup_and_real_confirmation_credits_once() {
    let c = orders(3);
    c.execute(
        "UPDATE market_topup_orders SET user_id='other',status='cancelled' WHERE id='2'",
        [],
    )
    .unwrap();
    submit_tx(&c, "1", "buyer", HASH).unwrap();
    submit_tx(&c, "2", "other", HASH).unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM market_topup_orders WHERE status IN ('expired','cancelled') AND next_reconcile_at<'2099' AND reconcile_hint_pending=1"
        ),
        2
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM market_finance_reconciliation_cases"
        ),
        0
    );
    for user in ["buyer", "other"] {
        assert_eq!(wallet_snapshot_tx(&c, user).unwrap().posted_units, 0);
    }
    let g = paid_order(MERCHANT, HASH);
    for _ in 0..2 {
        apply_paid_order_tx(&c, "1", "channel", 1, &loaded(), &event(&g), &g).unwrap();
    }
    assert_eq!(
        wallet_snapshot_tx(&c, "buyer").unwrap().posted_units,
        8_640_000
    );
    assert_eq!(wallet_snapshot_tx(&c, "other").unwrap().posted_units, 0);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM market_topup_orders WHERE id='1' AND payment_report_result='credited' AND payment_report_ended_at IS NOT NULL"
        ),
        1
    );
    // The same transfer in capitals or without 0x is still the same transfer.
    for same in [HASH.to_uppercase(), HASH[2..].to_owned()] {
        let err = submit_tx(&c, "3", "buyer", &same).unwrap_err();
        assert!(
            matches!(err,AppError::Coded{code:"TOPUP_PAYMENT_ALREADY_CREDITED",details,..} if details==serde_json::json!({}))
        );
    }
    assert!(submit_tx(&c, "1", "buyer", HASH).is_err());
}

#[test]
fn pending_limit_does_not_block_edits_and_edits_do_not_repeat_alerts() {
    let c = orders(6);
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at) VALUES('buyer','payer@example.org',?1,?1)",
        params![now()],
    )
    .unwrap();
    c.execute(
        "UPDATE market_topup_orders SET status='review_required' WHERE id='5'",
        [],
    )
    .unwrap();
    for id in ["1", "2", "3", "4", "5"] {
        submit_tx(&c, id, "buyer", HASH).unwrap();
    }
    assert!(submit_tx(&c, "6", "buyer", HASH).is_err());
    submit_tx(&c, "1", "buyer", "0123456789abcdef").unwrap();
    submit_tx(&c, "1", "buyer", "0123456789abcde1").unwrap();
    assert!(submit_tx(&c, "1", "buyer", "0123456789abcde2").is_err());
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM operator_alert_signal_outbox WHERE kind='market_topup_payment_reported' AND transition='firing'"
        ),
        5
    );
    // The owner sees who paid, not an internal ID.
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM operator_alert_signal_outbox WHERE kind='market_topup_payment_reported'
             AND details_json LIKE '%payer@example.org%'"
        ),
        5
    );
    let items = admin_topups_tx(&c, None).unwrap().items;
    assert_eq!(items.len(), 5);
    assert_eq!(items.last().unwrap().id, "1");
    assert!(dismiss_tx(&c, "1", "owner", 2).is_err());
    dismiss_tx(&c, "1", "owner", 3).unwrap();
    assert!(submit_tx(&c, "1", "buyer", HASH).is_err());
    submit_tx(&c, "6", "buyer", HASH).unwrap();
}

#[test]
fn simultaneous_dismissals_only_notify_once_and_resubmission_is_a_new_alert() {
    let c = orders(1);
    submit_tx(&c, "1", "buyer", HASH).unwrap();
    let c = Mutex::new(c);
    let won = std::thread::scope(|s| {
        let run = || {
            let c = c.lock().unwrap();
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            if dismiss_tx(&tx, "1", "owner", 1).is_err() {
                return false;
            }
            tx.commit().unwrap();
            true
        };
        let a = s.spawn(run);
        let b = s.spawn(run);
        a.join().unwrap() != b.join().unwrap()
    });
    assert!(won);
    let c = c.into_inner().unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM market_notification_outbox WHERE event_kind='topup_payment_not_found' AND recipient_user_id='buyer'"
        ),
        1
    );
    assert_eq!(read_topup(&c, "1", "buyer").unwrap().status, "expired");
    assert_eq!(wallet_snapshot_tx(&c, "buyer").unwrap().posted_units, 0);
    submit_tx(&c, "1", "buyer", HASH).unwrap();
    assert!(dismiss_tx(&c, "1", "owner", 1).is_err());
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM operator_alert_signal_outbox WHERE kind='market_topup_payment_reported' AND transition='firing'"
        ),
        2
    );
}
