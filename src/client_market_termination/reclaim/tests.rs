//! Money tests: every case ends with a balanced ledger and a clean audit.
use super::super::tests::{
    HOST, INSTALL, START, assert_clean, deliver, fixture, fixture_with_rate,
};
use super::*;
use crate::market_platform_contracts as contracts;
use crate::market_service_disputes as disputes;
use crate::market_wallet::wallet_snapshot_tx;

const NOTE: &str = "private seller note";

fn plus(at: &str, seconds: i64) -> String {
    (time(at).unwrap() + Duration::seconds(seconds)).to_rfc3339()
}
fn cents(minor: i64) -> i64 {
    minor * MONEY_UNITS_PER_MINOR
}
fn wallet(conn: &Connection) -> i64 {
    wallet_snapshot_tx(conn, "buyer").unwrap().available_units
}
fn pending(conn: &Connection) -> i64 {
    crate::market_finance::provider_summary_tx(conn, "provider")
        .unwrap()
        .pending_units
}
fn number(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}
fn fee_pending(conn: &Connection) -> i64 {
    number(
        conn,
        "SELECT COALESCE(-SUM(signed_units),0) FROM market_journal_postings
         WHERE account_kind='platform_commission_pending'",
    )
}
fn notices(conn: &Connection, kind: &str) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind=?1",
        params![kind],
        |r| r.get(0),
    )
    .unwrap()
}
fn row(conn: &Connection) -> ReclaimCompensation {
    let id: String = conn
        .query_row("SELECT id FROM client_market_terminations", [], |r| {
            r.get(0)
        })
        .unwrap();
    row_tx(conn, &id).unwrap().unwrap()
}
fn schedule(conn: &Connection, effective: &str, reason: &str) {
    let at = time(effective).unwrap().timestamp();
    conn.execute(
        "UPDATE online_client_leases SET reclaim_requested_at=?2,reclaim_effective_at=?3,
            reclaim_mode='notice',reclaim_reason=?4,reclaim_note=?5 WHERE id=?1",
        params![INSTALL, at - 86_400, at, reason, NOTE],
    )
    .unwrap();
}
/// End the rental the way an executed reclaim does.
fn end(conn: &Connection, at: &str) -> Termination {
    accept_tx(
        conn,
        INSTALL,
        Some("provider"),
        "provider_reclaim",
        None,
        at,
    )
    .unwrap();
    read_tx(conn, INSTALL).unwrap().unwrap()
}
fn reclaim(conn: &Connection, at: &str) -> Termination {
    schedule(conn, at, "need_machine");
    end(conn, at)
}
fn settle(conn: &Connection, at: &str) {
    record_cleanup_confirmed_tx(conn, INSTALL, HOST, at).unwrap();
}
fn resolve(conn: &Connection, dispute: &str, units: i64, at: &str) -> Result<(), AppError> {
    let version = conn
        .query_row(
            "SELECT version FROM market_service_disputes WHERE id=?1",
            params![dispute],
            |r| r.get(0),
        )
        .unwrap();
    disputes::resolve_dispute_tx(conn, dispute, "owner", version, "reviewed", units, at).map(drop)
}

/// A settled early reclaim of a $100 month at its half: $50 back and $10 paid.
pub(crate) fn paid_reclaim() -> Connection {
    let (conn, id) = fixture(10000, true, 0);
    let at = deliver(&conn, &id, 50);
    reclaim(&conn, &at);
    settle(&conn, &at);
    conn
}

#[test]
fn a_reclaim_returns_the_unused_rent_and_pays_the_agreed_rate_once() {
    let (conn, id) = fixture(10000, true, 0);
    let at = deliver(&conn, &id, 50);
    let estimate = estimates_tx(&conn, &[&id]).unwrap().remove(&id).unwrap();
    assert_eq!(estimate.payable_units, cents(1000));
    assert_eq!(
        (pending(&conn), fee_pending(&conn)),
        (cents(4500), cents(500))
    );
    let t = reclaim(&conn, &at);
    assert_eq!(row(&conn).state, "pending");
    assert_eq!(wallet(&conn), 0);
    // Replayed cleanup receipts settle nothing twice.
    for _ in 0..3 {
        settle(&conn, &at);
    }
    let paid = row(&conn);
    assert_eq!(
        (paid.state.as_str(), paid.cap_units, paid.paid_units),
        ("paid", cents(1000), cents(1000))
    );
    let t = by_id_tx(&conn, &t.id).unwrap();
    assert_eq!(
        (t.status.as_str(), t.returned_units, t.compensation_units),
        ("completed", cents(5000), 0)
    );
    // $50 unused rent and $10, of which the platform fee gives back its 10%.
    assert_eq!(wallet(&conn), cents(6000));
    assert_eq!(
        (pending(&conn), fee_pending(&conn)),
        (cents(3600), cents(400))
    );
    assert_eq!(
        number(&conn, "SELECT COUNT(*) FROM market_service_disputes"),
        1
    );
    // One settlement notice each; no passing hold is announced.
    assert_eq!(notices(&conn, "client_termination_settled"), 2);
    assert_eq!(notices(&conn, "earnings_held"), 0);
    assert_eq!(notices(&conn, "earnings_released"), 0);
    let payload: String = conn
        .query_row(
            "SELECT payload_json FROM market_notification_outbox
             WHERE event_kind='client_termination_settled' AND audience='provider'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["reclaimState"], "paid");
    assert_eq!(payload["reclaimPaidUnits"], cents(1000).to_string());
    assert!(!payload.to_string().contains(NOTE));
    assert_eq!(recover_isolated(&conn, &plus(&at, 60), 50).unwrap(), 0);
    assert_eq!(wallet(&conn), cents(6000));
    assert_clean(&conn, &at);
}

#[test]
fn compensation_stops_at_what_this_rental_still_has_to_refund() {
    for (percent, paid) in [(0, 0), (3, 300), (9, 900), (11, 1000)] {
        let (conn, id) = fixture(10000, true, 0);
        let at = deliver(&conn, &id, percent);
        let earned = pending(&conn);
        reclaim(&conn, &at);
        settle(&conn, &at);
        let r = row(&conn);
        assert_eq!((r.state.as_str(), r.paid_units), ("paid", cents(paid)));
        assert_eq!(r.cap_units, cents(1000));
        assert_eq!(wallet(&conn), cents(10000 - percent * 100 + paid));
        assert_eq!(pending(&conn), earned - cents(paid) * 9 / 10);
        // The seller's wallet is never touched and never owes anything.
        assert_eq!(
            wallet_snapshot_tx(&conn, "provider")
                .unwrap()
                .available_units,
            0
        );
        // With nothing to refund there is no dispute that could block a later one.
        assert_eq!(
            number(&conn, "SELECT COUNT(*) FROM market_service_disputes"),
            i64::from(paid > 0)
        );
        assert_clean(&conn, &at);
    }
}

#[test]
fn income_already_moved_to_the_balance_is_not_taken_back() {
    // Eight days of a 31-day $100 month are left: $25.80, above 10%, below 50%.
    for (rate, paid) in [(1000, 1000), (5000, 2580)] {
        let (conn, id) = fixture_with_rate(10000, true, 0, rate);
        let day = |n: i64| plus(START, n * 86_400);
        let deliver = |from: i64, to: i64| {
            contracts::settle_monthly_segment_tx(
                &conn,
                &id,
                &format!("delivered-{from}"),
                &day(from),
                &day(to),
                true,
                &day(to),
            )
            .unwrap();
        };
        deliver(0, 17);
        crate::market_finance::unlock_due_earnings_isolated(&conn, &day(24), 200).unwrap();
        crate::market_earning_conversions::credit_due_earnings_isolated(&conn, &day(24), 200)
            .unwrap();
        let balance = || {
            wallet_snapshot_tx(&conn, "provider")
                .unwrap()
                .available_units
        };
        let moved = balance();
        assert!(moved > cents(4900));
        deliver(17, 25);
        conn.execute(
            "UPDATE market_platform_contracts SET last_evaluated_at=?2 WHERE id=?1",
            params![id, day(25)],
        )
        .unwrap();
        let estimate = estimates_tx(&conn, &[&id]).unwrap().remove(&id).unwrap();
        let t = reclaim(&conn, &day(25));
        settle(&conn, &day(25));
        let r = row(&conn);
        assert_eq!(r.paid_units, cents(paid));
        assert_eq!(estimate.payable_units, r.paid_units);
        assert_eq!(balance(), moved);
        let t = by_id_tx(&conn, &t.id).unwrap();
        assert_eq!(wallet(&conn), t.returned_units + r.paid_units);
        assert_clean(&conn, &day(25));
    }
}

#[test]
fn tiny_and_zero_rates_pay_nothing_and_leave_no_row() {
    for (price, rate) in [(10000, 0), (9, 1000)] {
        let (conn, id) = fixture_with_rate(price, true, 0, rate);
        let at = deliver(&conn, &id, 50);
        assert!(estimates_tx(&conn, &[&id]).unwrap().is_empty());
        let t = reclaim(&conn, &at);
        assert!(t.reclaim_compensation.is_none());
        settle(&conn, &at);
        assert_eq!(
            by_id_tx(&conn, &t.id).unwrap().returned_units,
            t.remaining_units
        );
        assert_clean(&conn, &at);
    }
}

#[test]
fn only_a_reclaim_that_cuts_the_paid_period_short_owes_anything() {
    let count = "SELECT COUNT(*) FROM client_reclaim_compensations";
    // The paid month ends first, whether set for its end or by a late notice.
    let (conn, id) = fixture(10000, true, 0);
    let at = deliver(&conn, &id, 50);
    schedule(&conn, &deliver_end(&conn, &id), "need_machine");
    end(&conn, &at);
    settle(&conn, &at);
    assert_eq!(number(&conn, count), 0);
    assert_clean(&conn, &at);
    // Still in the trial: nothing was paid yet.
    let (conn, _) = fixture(10000, true, 86_400);
    reclaim(&conn, &plus(START, 3_600));
    assert_eq!(number(&conn, count), 0);
    // The rental ended for another reason.
    for reason in [
        "client_price_unconfirmed",
        "workspace_expired",
        "insufficient_funds",
        "client_unreachable",
    ] {
        let (conn, id) = fixture(10000, true, 0);
        let at = deliver(&conn, &id, 50);
        accept_tx(&conn, INSTALL, None, reason, None, &at).unwrap();
        settle(&conn, &at);
        assert_eq!(number(&conn, count), 0, "{reason}");
        assert_clean(&conn, &at);
    }
    // A cancelled reclaim leaves the tenant's own exit as it always was.
    let (conn, id) = fixture(10000, true, 0);
    let at = deliver(&conn, &id, 50);
    schedule(&conn, &at, "need_machine");
    conn.execute(
        "UPDATE online_client_leases SET reclaim_cancelled_at=reclaim_requested_at",
        [],
    )
    .unwrap();
    let t = super::super::tests::accept(&conn, &at, "voluntary");
    assert_eq!(t.compensation_cap_units, cents(1000));
    settle(&conn, &at);
    assert_eq!(number(&conn, count), 0);
    assert_clean(&conn, &at);
}
fn deliver_end(conn: &Connection, id: &str) -> String {
    conn.query_row(
        "SELECT period_end FROM market_platform_periods WHERE contract_id=?1",
        params![id],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn a_tenant_who_leaves_during_the_notice_is_still_paid() {
    let (conn, id) = fixture(10000, true, 0);
    let at = deliver(&conn, &id, 50);
    schedule(&conn, &plus(&at, 12 * 3_600), "need_machine");
    let mut notice = json!({});
    upcoming_tx(&conn, INSTALL, &mut notice).unwrap();
    assert_eq!(notice, json!({"reclaimPayUnits":cents(1000).to_string()}));
    // The confirmation the tenant reads before leaving names the same amount.
    let preview = json!(preview_tx(&conn, INSTALL, "buyer", &at).unwrap());
    assert_eq!(preview["reclaiming"], true);
    assert_eq!(preview["reclaimPayUnits"], cents(1000).to_string());
    assert_eq!(preview["compensationUnits"], "0");
    end(&conn, &at);
    settle(&conn, &at);
    assert_eq!(row(&conn).paid_units, cents(1000));
    assert_clean(&conn, &at);
}

#[test]
fn rentals_signed_before_the_change_keep_their_terms() {
    for renewed in [false, true] {
        let (conn, id) = fixture(10000, true, 0);
        conn.execute_batch(
            "DROP TRIGGER trg_client_termination_quote_immutable_update;
             UPDATE client_termination_quote_terms SET reclaim_compensation=0;",
        )
        .unwrap();
        let mut at = deliver(&conn, &id, if renewed { 100 } else { 50 });
        if renewed {
            renew(&conn, &id, &at);
            at = plus(&at, 86_400);
        }
        assert!(estimates_tx(&conn, &[&id]).unwrap().is_empty());
        let t = reclaim(&conn, &at);
        assert!(t.reclaim_compensation.is_none());
        // A day without evidence went back when the rental ended.
        let before = wallet(&conn);
        settle(&conn, &at);
        let t = by_id_tx(&conn, &t.id).unwrap();
        assert_eq!(wallet(&conn), before + t.returned_units);
        assert_clean(&conn, &at);
    }
}
fn renew(conn: &Connection, id: &str, at: &str) {
    crate::market_wallet::credit_verified_topup_tx(conn, "buyer", "second", 10000, "second", at)
        .unwrap();
    assert!(contracts::renew_monthly_contract_tx(conn, id, at).unwrap());
}

#[test]
fn a_renewed_month_pays_at_its_own_frozen_rate() {
    let (conn, id) = fixture(10000, true, 0);
    conn.execute(
        "INSERT INTO client_termination_policies VALUES (2,725,'owner',?1)",
        params![START],
    )
    .unwrap();
    let start = deliver(&conn, &id, 100);
    renew(&conn, &id, &start);
    // The rate changes again; the running month keeps 7.25%.
    conn.execute(
        "INSERT INTO client_termination_policies VALUES (3,5000,'owner',?1)",
        params![plus(&start, 1)],
    )
    .unwrap();
    let at = plus(&start, 86_400);
    let t = reclaim(&conn, &at);
    assert_eq!(row(&conn).cap_units, cents(725));
    let before = wallet(&conn);
    settle(&conn, &at);
    // Last month's income is still refundable, so it covers the full amount.
    assert_eq!(row(&conn).paid_units, cents(725));
    let t = by_id_tx(&conn, &t.id).unwrap();
    assert_eq!(wallet(&conn), before + t.returned_units + cents(725));
    assert_clean(&conn, &at);
}

#[test]
fn an_offline_settlement_and_its_late_receipt_pay_once() {
    let (conn, id) = fixture(10000, true, 0);
    let at = deliver(&conn, &id, 50);
    reclaim(&conn, &at);
    let later = plus(&at, 86_400);
    assert!(settle_unconfirmed_cleanup_tx(&conn, INSTALL, HOST, &later).unwrap());
    assert_eq!(wallet(&conn), cents(6000));
    settle(&conn, &plus(&later, 3_600));
    assert!(!settle_unconfirmed_cleanup_tx(&conn, INSTALL, HOST, &plus(&later, 7_200)).unwrap());
    recover_isolated(&conn, &plus(&later, 7_200), 50).unwrap();
    assert_eq!(wallet(&conn), cents(6000));
    assert_eq!(
        number(&conn, "SELECT COUNT(*) FROM market_service_disputes"),
        1
    );
    assert_clean(&conn, &later);
}

#[test]
fn a_settlement_held_for_finance_pays_once_when_it_recovers() {
    let (conn, id) = fixture(10000, true, 0);
    let at = deliver(&conn, &id, 50);
    reclaim(&conn, &at);
    let shift = |n: i64| {
        conn.execute(
            "UPDATE market_platform_periods SET refunded_units=refunded_units+?1",
            params![n],
        )
        .unwrap();
    };
    shift(1);
    settle(&conn, &at);
    assert_eq!((row(&conn).state.as_str(), wallet(&conn)), ("pending", 0));
    // The worker leaves it alone until the unused rent has gone back.
    assert_eq!(recover_isolated(&conn, &at, 50).unwrap(), 0);
    shift(-1);
    conn.execute(
        "UPDATE online_client_leases SET state='released',released_at=unixepoch()",
        [],
    )
    .unwrap();
    assert_eq!(recover_cleanup_isolated(&conn, &at).unwrap(), 1);
    assert_eq!(recover_cleanup_isolated(&conn, &at).unwrap(), 0);
    assert_eq!(
        (row(&conn).state.as_str(), wallet(&conn)),
        ("paid", cents(6000))
    );
    assert_clean(&conn, &at);
}

#[test]
fn a_failed_compensation_never_blocks_the_refund_and_is_retried() {
    // Fail before any posting, and again after the first one.
    for trigger in [
        "BEFORE INSERT ON market_service_disputes",
        "BEFORE INSERT ON market_commission_refunds",
    ] {
        let (conn, id) = fixture(10000, true, 0);
        let at = deliver(&conn, &id, 50);
        let t = reclaim(&conn, &at);
        conn.execute_batch(&format!(
            "CREATE TRIGGER fail {trigger} BEGIN SELECT RAISE(ABORT,'injected'); END"
        ))
        .unwrap();
        settle(&conn, &at);
        let settled = by_id_tx(&conn, &t.id).unwrap();
        assert_eq!(
            (settled.status.as_str(), settled.returned_units),
            ("completed", cents(5000))
        );
        assert_eq!((wallet(&conn), pending(&conn)), (cents(5000), cents(4500)));
        assert_eq!(row(&conn).state, "pending");
        assert_eq!(
            number(&conn, "SELECT COUNT(*) FROM market_service_disputes"),
            0
        );
        let open = "SELECT COUNT(*) FROM market_finance_reconciliation_cases WHERE status='open'
            AND code='client_cleanup_finalization_failed' AND object_kind='client_termination'";
        assert_eq!(number(&conn, open), 1);
        // It freezes nothing: the audit is clean and other money still moves.
        assert_clean(&conn, &at);
        crate::market_reconcile::ensure_contract_finance_safe_tx(&conn, &id).unwrap();
        assert_eq!(recover_isolated(&conn, &plus(&at, 60), 50).unwrap(), 0);
        assert_eq!(number(&conn, open), 1);
        conn.execute_batch("DROP TRIGGER fail").unwrap();
        for expected in [1, 0] {
            assert_eq!(
                recover_isolated(&conn, &plus(&at, 120), 50).unwrap(),
                expected
            );
        }
        assert_eq!(row(&conn).paid_units, cents(1000));
        assert_eq!((wallet(&conn), pending(&conn)), (cents(6000), cents(3600)));
        assert_eq!(number(&conn, open), 0);
        // Settlement told both sides it was pending; the payment tells them again.
        assert_eq!(notices(&conn, "client_termination_settled"), 4);
        assert_clean(&conn, &plus(&at, 120));
    }
}

#[test]
fn another_open_dispute_is_kept_and_decided_first() {
    for refund in [0, 2000] {
        let (conn, id) = fixture(10000, true, 0);
        let at = deliver(&conn, &id, 50);
        let other =
            disputes::open_dispute_tx(&conn, &id, "buyer", "service_unavailable", &at).unwrap();
        reclaim(&conn, &at);
        settle(&conn, &at);
        assert_eq!(
            (row(&conn).state.as_str(), wallet(&conn)),
            ("pending", cents(5000))
        );
        assert_eq!(recover_isolated(&conn, &at, 50).unwrap(), 0);
        // The Owner sees what still follows this dispute, uncapped by it.
        let view = serde_json::to_value(
            disputes::open_dispute_tx(&conn, &id, "buyer", "service_unavailable", &at).unwrap(),
        )
        .unwrap();
        assert_eq!(view["reclaim"]["state"], "waiting");
        assert_eq!(view["reclaim"]["capUnits"], cents(1000).to_string());
        assert_eq!(view["refundableUnits"], cents(5000).to_string());
        let decided = plus(&at, 3_600);
        resolve(&conn, &other.id, cents(refund), &decided).unwrap();
        // A reviewed 0 closes that complaint, not the agreed compensation.
        assert_eq!(recover_isolated(&conn, &decided, 50).unwrap(), 1);
        assert_eq!(row(&conn).paid_units, cents(1000));
        assert_eq!(wallet(&conn), cents(6000 + refund));
        assert_eq!(pending(&conn), cents(3600) - cents(refund) * 9 / 10);
        assert_clean(&conn, &decided);
    }
}

fn violation(percent: i64) -> (Connection, Termination, String) {
    let (conn, id) = fixture(10000, true, 0);
    let at = deliver(&conn, &id, percent);
    schedule(&conn, &at, "tenant_violation");
    let t = end(&conn, &at);
    settle(&conn, &at);
    (conn, t, at)
}

#[test]
fn a_claimed_violation_pays_only_what_the_owner_awards() {
    for award in [0, 400, 1000] {
        let (conn, t, at) = violation(50);
        assert_eq!((wallet(&conn), pending(&conn)), (cents(5000), cents(4500)));
        assert_eq!(recover_isolated(&conn, &at, 50).unwrap(), 0);
        let before = view_tx(&conn, &t.id, &at).unwrap().unwrap();
        assert_eq!(
            (before.state.as_str(), before.cap_units),
            ("contestable", cents(1000))
        );
        assert_eq!(
            before.contest_until.as_deref(),
            Some(&*plus(&at, 72 * 3_600))
        );
        for other in ["provider", "stranger"] {
            assert!(matches!(
                contest_tx(&conn, &t.id, other, &at),
                Err(AppError::Forbidden(_))
            ));
        }
        let asked = plus(&at, 72 * 3_600 - 1);
        for _ in 0..3 {
            contest_tx(&conn, &t.id, "buyer", &asked).unwrap();
        }
        assert_eq!(
            number(&conn, "SELECT COUNT(*) FROM market_service_disputes"),
            1
        );
        let dispute = row(&conn).dispute.unwrap();
        let view = serde_json::to_value(
            dispute_context_tx(&conn, &dispute, t.contract_id.as_deref().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(view["state"], "deciding");
        assert_eq!(view["sellerNote"], NOTE);
        assert_eq!(view["violation"], true);
        // Never above the agreed amount, although more could be refunded.
        assert!(resolve(&conn, &dispute, cents(1001), &asked).is_err());
        assert_eq!(wallet(&conn), cents(5000));
        resolve(&conn, &dispute, cents(award), &asked).unwrap();
        let after = row(&conn);
        assert_eq!(
            (after.state.as_str(), after.paid_units),
            ("resolved", cents(award))
        );
        assert_eq!(wallet(&conn), cents(5000 + award));
        assert_eq!(pending(&conn), cents(4500) - cents(award) * 9 / 10);
        // Asking again changes nothing.
        contest_tx(&conn, &t.id, "buyer", &asked).unwrap();
        assert_eq!(recover_isolated(&conn, &asked, 50).unwrap(), 0);
        assert_eq!(wallet(&conn), cents(5000 + award));
        // It still counts as an early reclaim.
        assert!(crate::online_client_market::reclaimed_early_tx(&conn, INSTALL).unwrap());
        assert_clean(&conn, &asked);
    }
}

#[test]
fn the_objection_window_closes_after_exactly_72_hours() {
    let (conn, t, at) = violation(50);
    let closed = plus(&at, 72 * 3_600);
    assert_eq!(
        view_tx(&conn, &t.id, &closed).unwrap().unwrap().state,
        "expired"
    );
    let error = contest_tx(&conn, &t.id, "buyer", &closed).unwrap_err();
    assert!(error.to_string().contains("72 hours"), "{error}");
    assert_eq!(recover_isolated(&conn, &closed, 50).unwrap(), 0);
    assert_eq!(wallet(&conn), cents(5000));
    assert_clean(&conn, &closed);
}

#[test]
fn an_objection_without_refundable_income_opens_nothing() {
    let (conn, t, at) = violation(0);
    // Nobody is told to ask for $10 that cannot be paid.
    let view = view_tx(&conn, &t.id, &at).unwrap().unwrap();
    assert_eq!((view.state.as_str(), view.cap_units), ("contestable", 0));
    let mut notice = json!({});
    notice_tx(&conn, &t.id, &mut notice).unwrap();
    assert_eq!(notice["reclaimCapUnits"], "0");
    assert!(contest_tx(&conn, &t.id, "buyer", &at).is_err());
    assert_eq!(row(&conn).state, "contestable");
    assert_eq!(
        number(&conn, "SELECT COUNT(*) FROM market_service_disputes"),
        0
    );
    assert_clean(&conn, &at);
}

#[test]
fn an_objection_waits_for_another_dispute_and_is_not_lost() {
    let (conn, t, at) = violation(50);
    let id = t.contract_id.clone().unwrap();
    let other = disputes::open_dispute_tx(&conn, &id, "buyer", "service_unavailable", &at).unwrap();
    contest_tx(&conn, &t.id, "buyer", &at).unwrap();
    let waiting = row(&conn);
    assert_eq!(
        (waiting.state.as_str(), waiting.dispute),
        ("contested", None)
    );
    assert_eq!(recover_isolated(&conn, &at, 50).unwrap(), 0);
    resolve(&conn, &other.id, 0, &plus(&at, 60)).unwrap();
    // Past the 72 hours, too: the tenant asked in time.
    let late = plus(&at, 80 * 3_600);
    assert_eq!(recover_isolated(&conn, &late, 50).unwrap(), 1);
    let dispute = row(&conn).dispute.unwrap();
    resolve(&conn, &dispute, cents(1000), &late).unwrap();
    assert_eq!(
        (row(&conn).state.as_str(), wallet(&conn)),
        ("resolved", cents(6000))
    );
    assert_clean(&conn, &late);
}

#[test]
fn a_reclaim_without_a_violation_claim_cannot_be_contested() {
    let (conn, id) = fixture(10000, true, 0);
    let at = deliver(&conn, &id, 50);
    let t = reclaim(&conn, &at);
    assert!(contest_tx(&conn, &t.id, "buyer", &at).is_err());
    settle(&conn, &at);
    assert!(contest_tx(&conn, &t.id, "buyer", &at).is_err());
    assert_clean(&conn, &at);
}

#[test]
fn the_audit_compares_the_payment_with_its_dispute() {
    let (conn, id) = fixture(10000, true, 0);
    let at = deliver(&conn, &id, 50);
    let t = reclaim(&conn, &at);
    settle(&conn, &at);
    assert!(super::super::evidence_valid_tx(&conn, &t.id).unwrap());
    // A paid row is final.
    let change = "UPDATE client_reclaim_compensations SET paid_units=paid_units-86400";
    assert!(conn.execute(change, []).is_err());
    assert!(
        conn.execute("DELETE FROM client_reclaim_compensations", [])
            .is_err()
    );
    conn.execute_batch("DROP TRIGGER trg_client_reclaim_compensation_immutable")
        .unwrap();
    conn.execute(change, []).unwrap();
    assert!(!super::super::evidence_valid_tx(&conn, &t.id).unwrap());
    assert_eq!(
        crate::market_reconcile::audit_finance_tx(&conn, &at).unwrap(),
        1
    );
}
