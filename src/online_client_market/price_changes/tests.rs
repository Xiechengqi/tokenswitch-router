use super::*;
use crate::market_common::MONEY_UNITS_PER_MINOR as UNIT;
use crate::market_wallet::{credit_verified_topup_tx, wallet_snapshot_tx};

const START: &str = "2026-01-01T00:00:00+00:00";
const END: &str = "2026-02-01T00:00:00+00:00";
const LEASE: &str = "installation-1";

fn seconds(s: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp()
}

fn paid() -> (Connection, String) {
    let c = crate::test_support::database().unwrap();
    let id = wallet::tests::client_monthly_fixture(&c, START, 0);
    c.execute("UPDATE online_client_quotes SET cycle_price_minor=1000", [])
        .unwrap();
    (c, id)
}

fn pending(c: &Connection, price: i64, agreed: bool) {
    c.execute("INSERT INTO online_client_price_changes(lease_id,price_minor,proposed_at,effective_sequence,version,agreed_at)
               VALUES(?1,?2,?3,2,'v1',CASE WHEN ?4 THEN ?3 END)",params![LEASE,price,seconds(START),agreed]).unwrap();
}

fn close(c: &Connection, id: &str) {
    wallet::settle_monthly_segment_tx(c, id, "served", START, END, true, END).unwrap();
}

fn funds(c: &Connection, amount: i64) {
    credit_verified_topup_tx(c, "buyer", "renewal", amount, "paid", END).unwrap();
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn check_exit(c: &Connection, reason: &str) {
    assert_eq!(c.query_row("SELECT reason FROM client_market_terminations WHERE compensation_cap_units=0 AND compensation_units=0",[],|r|r.get::<_,String>(0)).unwrap(),reason);
}

#[test]
fn suspended_workspace_is_kept_until_timeout_with_or_without_a_price_change() {
    for changed in [false, true] {
        let (c, id) = paid();
        if changed {
            pending(&c, 1200, true);
        }
        close(&c, &id);
        assert!(!wallet::renew_monthly_contract_tx(&c, &id, END).unwrap());
        let until = seconds(END) + 24 * 3600;
        assert!(!reconcile::lease_cycle_tx(&c, until - 1).unwrap());
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM online_client_leases WHERE state='active' AND cutoff_at IS NULL"
            ),
            1
        );
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM online_client_operations WHERE json_extract(request_json,'$.action.operation')='fence'"
            ),
            0
        );
        funds(&c, 1200);
        let at = reconcile::iso(until).unwrap();
        assert!(!wallet::resume_suspended_contract_tx(&c, &id, &at).unwrap());
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM market_platform_contracts WHERE status='ending' AND suspended_at IS NULL"
            ),
            1
        );
        assert!(reconcile::lease_cycle_tx(&c, until).unwrap());
        check_exit(&c, "insufficient_funds");
        crate::client_market_termination::cleanup_confirmed_tx(&c, LEASE, "host-1", &at).unwrap();
        assert_eq!(
            count(&c, "SELECT returned_units FROM client_market_terminations"),
            0
        );
        assert_eq!(
            wallet_snapshot_tx(&c, "buyer").unwrap().available_units,
            1200 * UNIT
        );
        crate::market_wallet::reconcile_wallet_tx(&c, "buyer").unwrap();
    }
}

#[test]
fn provider_can_reclaim_a_paused_client_without_a_penalty() {
    let (c, id) = paid();
    close(&c, &id);
    assert!(!wallet::renew_monthly_contract_tx(&c, &id, END).unwrap());
    let _ = reclaim(&c, "notice", seconds(END) + 1).unwrap();
    check_exit(&c, "provider_reclaim");
}

#[test]
fn agreed_price_is_charged_once_per_month_including_late_restart_and_resume() {
    for pause in [false, true] {
        let (c, id) = paid();
        pending(&c, 1200, true);
        close(&c, &id);
        let retry = "2026-02-01T23:59:00+00:00";
        if pause {
            assert!(!wallet::renew_monthly_contract_tx(&c, &id, END).unwrap());
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM market_platform_contracts WHERE status='suspended' AND cycle_price_minor=1000"
                ),
                1
            );
            assert_eq!(
                count(&c, "SELECT count(*) FROM online_client_price_changes"),
                1
            );
        }
        funds(&c, 2400);
        assert!(
            if pause {
                wallet::resume_suspended_contract_tx(&c, &id, retry)
            } else {
                wallet::renew_monthly_contract_tx(&c, &id, retry)
            }
            .unwrap()
        );
        assert!(!wallet::renew_monthly_contract_tx(&c, &id, retry).unwrap());
        assert_eq!(
            count(&c, "SELECT count(*) FROM online_client_price_changes"),
            0
        );
        assert_eq!(
            count(
                &c,
                "SELECT cycle_price_minor FROM market_platform_contracts"
            ),
            1200
        );
        assert_eq!(
            count(
                &c,
                "SELECT amount_units FROM market_platform_periods WHERE sequence=1"
            ),
            1000 * UNIT
        );
        let next = "2026-03-01T23:59:00+00:00";
        wallet::settle_monthly_segment_tx(&c, &id, "served2", retry, next, true, next).unwrap();
        assert!(wallet::renew_monthly_contract_tx(&c, &id, next).unwrap());
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM market_platform_periods WHERE amount_units=1200*86400"
            ),
            2
        );
        assert_eq!(wallet_snapshot_tx(&c, "buyer").unwrap().available_units, 0);
    }
}

#[test]
fn unapproved_increase_expires_even_after_restart_without_debit_or_refund() {
    let (c, id) = paid();
    pending(&c, 1200, false);
    funds(&c, 1200);
    close(&c, &id);
    for _ in 0..2 {
        assert!(!wallet::renew_monthly_contract_tx(&c, &id, "2026-02-01T00:10:00Z").unwrap());
    }
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM market_platform_contracts WHERE status='ending'"
        ),
        1
    );
    assert!(reconcile::lease_cycle_tx(&c, seconds(END) + 600).unwrap());
    check_exit(&c, "client_price_unconfirmed");
    assert_eq!(count(&c, "SELECT count(*) FROM market_platform_periods"), 1);
    assert_eq!(
        count(&c, "SELECT refunded_units FROM market_platform_periods"),
        0
    );
    assert_eq!(
        wallet_snapshot_tx(&c, "buyer").unwrap().available_units,
        1200 * UNIT
    );
}

#[test]
fn claims_forecast_and_shortfall_follow_only_the_next_authorized_debit() {
    for (price, agreed, due) in [(1200, false, 0), (1200, true, 1200), (600, false, 600)] {
        let (c, _) = paid();
        pending(&c, price, agreed);
        let at = chrono::DateTime::from_timestamp(seconds(END) - 3600, 0).unwrap();
        let plan = crate::share_daily::renewal_plan::next_month(&c, "buyer", at.timestamp_millis())
            .unwrap();
        assert_eq!(
            plan.charges.iter().map(|x| x.amount).sum::<i64>(),
            due * UNIT
        );
        wallet::queue_funding_reminders_tx(&c, at).unwrap();
        assert_eq!(
            count(
                &c,
                "SELECT coalesce(sum(json_extract(payload_json,'$.amountMinor')),0) FROM market_notification_outbox WHERE event_kind='renewal_upcoming_shortfall'"
            ),
            due
        );
    }
}

fn offer(c: &Connection, price: i64, now: i64) -> Seen {
    let t = terms_tx(c, LEASE).unwrap().unwrap();
    let change = Proposal {
        lease_id: LEASE.into(),
        expected_version: t.pending.as_ref().map(|x| x.version.clone()),
        effective_at: t.date(price, now).0,
    };
    propose_tx(c, "host-1", "provider", &change, price, now).unwrap();
    let p = terms_tx(c, LEASE).unwrap().unwrap().pending.unwrap();
    Seen {
        version: p.version,
        price_minor: p.price_minor,
    }
}

#[test]
fn seven_days_inclusive_and_late_discount() {
    let end = seconds(END);
    for (price, left, sequence) in [(1200, 604800, 2), (1200, 604799, 3), (600, 1, 2)] {
        let (c, id) = paid();
        offer(&c, price, end - left);
        assert_eq!(
            count(
                &c,
                "SELECT effective_sequence FROM online_client_price_changes"
            ),
            sequence
        );
        if sequence == 3 {
            funds(&c, 2000);
            close(&c, &id);
            assert!(wallet::renew_monthly_contract_tx(&c, &id, END).unwrap());
            assert_eq!(
                count(
                    &c,
                    "SELECT amount_units FROM market_platform_periods WHERE sequence=2"
                ),
                1000 * UNIT
            );
            assert_eq!(
                count(&c, "SELECT count(*) FROM online_client_price_changes"),
                1
            );
        }
    }
}

#[test]
fn stale_price_version_and_consent_are_rejected_and_withdrawal_restores_price() {
    let (c, id) = paid();
    let now = seconds(START);
    let old = offer(&c, 1300, now);
    let accept = |seen: &Seen| decision_tx(&c, &id, "buyer", true, Some(seen), now);
    assert!(decision_tx(&c, &id, "other", true, Some(&old), now).is_err());
    assert!(
        accept(&Seen {
            price_minor: 1200,
            version: old.version.clone()
        })
        .is_err()
    );
    accept(&old).unwrap();
    let request = Proposal {
        lease_id: LEASE.into(),
        expected_version: Some(old.version.clone()),
        effective_at: seconds(END),
    };
    assert!(propose_tx(&c, "host-1", "provider", &request, 1400, now).is_err());
    let low = offer(&c, 1200, now);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM online_client_price_changes WHERE agreed_at IS NOT NULL"
        ),
        0
    );
    assert!(accept(&old).is_err());
    assert!(
        accept(&Seen {
            price_minor: 1200,
            version: old.version.clone()
        })
        .is_err()
    );
    assert!(withdraw_tx(&c, LEASE, "other", &low, now).is_err());
    withdraw_tx(&c, LEASE, "provider", &low, now).unwrap();
    assert!(accept(&low).is_err());
    funds(&c, 1000);
    close(&c, &id);
    assert!(wallet::renew_monthly_contract_tx(&c, &id, END).unwrap());
    assert_eq!(
        count(
            &c,
            "SELECT cycle_price_minor FROM market_platform_contracts"
        ),
        1000
    );
}

#[test]
fn only_active_paid_non_self_rentals_can_change_price() {
    let now = seconds(START);
    let request = Proposal {
        lease_id: LEASE.into(),
        expected_version: None,
        effective_at: seconds(END),
    };
    for sql in [
        "UPDATE online_client_leases SET state='starting'",
        "UPDATE online_client_leases SET buyer_id=seller_id",
        "UPDATE online_client_leases SET cutoff_at=1,state='ending'",
        "UPDATE online_client_leases SET reclaim_mode='notice',reclaim_requested_at=1,reclaim_effective_at=2,reclaim_reason='other'",
    ] {
        let (c, _) = paid();
        let propose = |seller, price| propose_tx(&c, "host-1", seller, &request, price, now);
        assert!(propose("other", 1200).is_err());
        assert!(propose("provider", 0).is_err());
        c.execute(sql, []).unwrap();
        assert!(propose("provider", 1200).is_err());
    }
    let c = crate::test_support::database().unwrap();
    crate::test_support::online_listing(&c, "host-1", "provider", "provider@example.test");
    crate::test_support::online_lease(&c, LEASE, "host-1", "provider", "buyer", START);
    assert!(propose_tx(&c, "host-1", "provider", &request, 1200, now).is_err());
    let c = crate::test_support::database().unwrap();
    wallet::tests::client_monthly_fixture(&c, START, 3600);
    assert!(propose_tx(&c, "host-1", "provider", &request, 1200, now).is_err());
}

fn reclaim(c: &Connection, mode: &str, now: i64) -> Reply {
    let v = serde_json::from_value(json!({"mode":mode,"reason":"need_machine"})).unwrap();
    seller::schedule_tx(c, LEASE, "provider", &v, now)
}

#[test]
fn month_end_reclaim_enforces_notice_withdraws_offer_and_can_be_cancelled() {
    let (c, _) = paid();
    let now = seconds(START);
    offer(&c, 1200, now);
    assert!(reclaim(&c, "period_end", seconds(END) - 72 * 3600).is_err());
    let _ = reclaim(&c, "period_end", now).unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT reclaim_effective_at FROM online_client_leases WHERE reclaim_mode='notice'"
        ),
        seconds(END)
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM online_client_price_changes"),
        0
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM market_platform_contracts WHERE renewal_policy='manual'"
        ),
        1
    );
    let _ = seller::cancel_tx(&c, LEASE, "provider", now + 1).unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM market_platform_contracts WHERE renewal_policy='automatic' AND after_trial='continue'"
        ),
        1
    );
    let c = crate::test_support::database().unwrap();
    wallet::tests::client_monthly_fixture(&c, START, 3600);
    assert!(reclaim(&c, "period_end", now).is_err());
    let _ = reclaim(&c, "notice", now).unwrap();
    let _ = seller::cancel_tx(&c, LEASE, "provider", now + 1).unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM market_platform_contracts WHERE renewal_policy='automatic' AND after_trial='continue'"
        ),
        1
    );
}

#[test]
fn end_of_month_reclaim_flushes_the_last_hour_and_returns_no_rent() {
    let (c, id) = paid();
    let _ = reclaim(&c, "period_end", seconds(START)).unwrap();
    let last = seconds(END) - 3600;
    let cursor = reconcile::iso(last).unwrap();
    wallet::settle_monthly_segment_tx(&c, &id, "served", START, &cursor, true, &cursor).unwrap();
    c.execute(
        "UPDATE market_platform_contracts SET last_evaluated_at=?1",
        params![cursor],
    )
    .unwrap();
    for slot in 0..12 {
        let at = last + slot * 300;
        c.execute("INSERT INTO online_client_probes(lease_id,bucket,healthy,checked_at,installation_id,seller_id) VALUES(?1,?2,1,?3,'host-1','provider')",params![LEASE,at/300,at]).unwrap();
    }
    reconcile::fence(&c, "host-1", LEASE, seconds(END) + 2).unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM client_market_terminations WHERE reason='provider_reclaim' AND remaining_units=0 AND compensation_cap_units=0"
        ),
        1
    );
    assert_eq!(
        count(
            &c,
            "SELECT fulfilled_units FROM market_platform_periods WHERE refunded_units=0"
        ),
        1000 * UNIT
    );
}

#[test]
fn notices_follow_the_live_offer_and_decision_once() {
    let (c, id) = paid();
    let now = seconds(START);
    let read = |event: &str| -> Value {
        let raw:String=c.query_row("SELECT json_set(payload_json,'$.notificationObjectId',object_id,'$.notificationEventKey',dedupe_key)
            FROM market_notification_outbox WHERE event_kind=?1 ORDER BY rowid DESC LIMIT 1",params![event],|r|r.get(0)).unwrap();
        serde_json::from_str(&raw).unwrap()
    };
    let old = offer(&c, 1100, now);
    let first = read(INCREASE);
    assert!(current_tx(&c, "buyer", &first, now).unwrap());
    let second = offer(&c, 1200, now);
    let msg = read(INCREASE);
    assert!(!current_tx(&c, "buyer", &first, now).unwrap());
    assert!(current_tx(&c, "buyer", &msg, now).unwrap());
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM market_notification_outbox WHERE event_kind='client_price_increase' AND mandatory"
        ),
        2
    );
    for left in [72, 24] {
        let at = seconds(END) - left * 3600;
        assert_eq!(expiry::queue_tx(&c, at, None).unwrap(), 1);
        assert_eq!(expiry::queue_tx(&c, at, None).unwrap(), 0);
    }
    let warning = read("client_lease_expiring");
    let at = seconds(END) - 86400;
    assert_eq!(warning["term"], "price");
    assert!(expiry::current_tx(&c, at, "buyer", &warning).unwrap());
    assert!(decision_tx(&c, &id, "buyer", true, Some(&old), at).is_err());
    for _ in 0..2 {
        decision_tx(&c, &id, "buyer", true, Some(&second), at).unwrap();
    }
    assert!(!current_tx(&c, "buyer", &msg, at).unwrap());
    assert!(!expiry::current_tx(&c, at, "buyer", &warning).unwrap());
    assert_eq!(expiry::queue_tx(&c, at, None).unwrap(), 0);
    assert!(
        wallet::cancel_at_period_end_tx(&c, &id, "buyer", &reconcile::iso(at + 1).unwrap())
            .unwrap()
    );
    assert_eq!(read("client_lease_expiring")["term"], "monthly");
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM user_notification_events WHERE event_kind='client_price_decision'"
        ),
        2
    );
    assert!(decision_tx(&c, &id, "buyer", true, None, at + 2).is_err());
    let low = offer(&c, 600, at + 2);
    let discount = read(CHANGE);
    assert!(current_tx(&c, "buyer", &discount, at + 3).unwrap());
    withdraw_tx(&c, LEASE, "provider", &low, at + 3).unwrap();
    assert!(!current_tx(&c, "buyer", &discount, at + 4).unwrap());
    let withdrawal = read(CHANGE);
    assert!(current_tx(&c, "buyer", &withdrawal, at + 4).unwrap());
    c.execute(
        "UPDATE online_client_leases SET state='ending',cutoff_at=?1",
        params![at + 5],
    )
    .unwrap();
    assert!(!current_tx(&c, "buyer", &withdrawal, at + 6).unwrap());
}

#[test]
fn month_end_notice_is_immediate_then_two_windows_and_cancel_stops_delivery() {
    let (c, _) = paid();
    let now = seconds(START);
    let _ = reclaim(&c, "period_end", now).unwrap();
    let raw:String=c.query_row("SELECT json_set(payload_json,'$.notificationObjectId',object_id,'$.notificationEventKey',dedupe_key)
        FROM market_notification_outbox WHERE event_kind='client_lease_expiring'",[],|r|r.get(0)).unwrap();
    let p: Value = serde_json::from_str(&raw).unwrap();
    assert!(expiry::current_tx(&c, now, "buyer", &p).unwrap());
    for left in [72, 24] {
        assert_eq!(
            expiry::queue_tx(&c, seconds(END) - left * 3600, None).unwrap(),
            1
        );
    }
    let _ = seller::cancel_tx(&c, LEASE, "provider", now + 1).unwrap();
    assert!(!expiry::current_tx(&c, now + 1, "buyer", &p).unwrap());
}
