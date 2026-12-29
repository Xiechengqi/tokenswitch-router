use super::*;
use crate::market_platform_contracts::tests::{client_monthly_fixture, probe_client_fixture};
use crate::market_wallet::{reconcile_wallet_tx, wallet_snapshot_tx};
use chrono::Duration;

const START: &str = "2026-01-01T00:00:00+00:00";
const LEASE: &str = "installation-1";

fn at(seconds: i64) -> DateTime<Utc> {
    super::super::parse_time(START).unwrap() + Duration::seconds(seconds)
}

fn samples(c: &Connection, from: i64, slots: &str) {
    for (slot, state) in slots.bytes().enumerate() {
        if state != b'-' {
            probe_client_fixture(c, at(from + slot as i64 * 300), state == b'+');
        }
    }
}

fn restart(c: &Connection, started: i64, seen: i64) {
    c.execute(
        "INSERT INTO share_daily_events(subject,actor,kind,detail_json,created_ms)
        VALUES('router','router','router_started',json_object('lastSeenMs',?1),?2)",
        params![at(seen).timestamp_millis(), at(started).timestamp_millis()],
    )
    .unwrap();
}

#[test]
fn missing_probes_need_a_healthy_predecessor_for_each_gap() {
    for (slots, count) in [
        ("+++++++++---", 3),
        ("++++++++++--", 2),
        ("+++++++++xxx", 0),
        ("++++++++x---", 0),
        ("---+++++++++", 0),
        ("++--++++++xx", 2),
        ("++---++++xxx", 3),
        ("++--x--++--+", 4),
    ] {
        let c = crate::test_support::database().unwrap();
        client_monthly_fixture(&c, START, 0);
        samples(&c, 0, slots);
        assert_eq!(
            platform_probes_tx(&c, LEASE, at(0), at(3600)).unwrap(),
            count,
            "{slots}"
        );
    }
}

#[test]
fn recovery_uses_the_last_probe_before_restart_and_a_five_minute_window() {
    for (before, start, count) in [('+', 901, 3), ('+', 900, 2), ('x', 901, 0)] {
        let c = crate::test_support::database().unwrap();
        client_monthly_fixture(&c, START, 0);
        samples(&c, 0, &format!("+{before}--x+++++++"));
        restart(&c, start, 350);
        assert_eq!(
            platform_probes_tx(&c, LEASE, at(0), at(3600)).unwrap(),
            count
        );
    }
}

#[test]
fn partial_slots_do_not_turn_into_missing_checks_or_cross_a_resume_fence() {
    let c = crate::test_support::database().unwrap();
    client_monthly_fixture(&c, START, 0);
    samples(&c, 0, "+");
    let count = |from, to| platform_probes_tx(&c, LEASE, at(from), at(to)).unwrap();
    assert_eq!(count(420, 750), 0);
    assert_eq!(count(420, 1050), 1);
    assert_eq!(count(1050, 1560), 1);
    assert_eq!(
        platform_probes_tx(&c, LEASE, at(300), at(600) - Duration::milliseconds(1)).unwrap(),
        0
    );
    assert_eq!(count(3600, 7200), 12);
    c.execute(
        "UPDATE market_platform_contracts SET health_fence_at=?1",
        params![at(3600).to_rfc3339()],
    )
    .unwrap();
    assert_eq!(count(3600, 7200), 0);
}

#[test]
fn a_discarded_or_late_rpc_is_not_a_router_outage() {
    let c = crate::test_support::database().unwrap();
    client_monthly_fixture(&c, START, 0);
    samples(&c, 0, "+++++++++---");
    skipped_probe(&c, "host-1", at(2701).timestamp()).unwrap();
    assert_eq!(platform_probes_tx(&c, LEASE, at(0), at(3600)).unwrap(), 2);
}

fn posted(c: &Connection, user: &str) -> i64 {
    wallet_snapshot_tx(c, user).unwrap().posted_units
}

fn covers(c: &Connection) -> i64 {
    c.query_row(
        "SELECT count(*) FROM market_journal_transactions
        WHERE source_kind='monthly_segment' AND action='platform_cover'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

pub(crate) fn covered_hour(c: &Connection) -> i64 {
    crate::market_commission::freeze_quote_tx(c, "quote-1", "provider", START).unwrap();
    client_monthly_fixture(c, START, 0);
    samples(c, 0, "+++++++++---");
    reconcile_platform_contracts_tx(c, at(3600)).unwrap();
    let net = posted(c, "provider");
    assert!(net > 0);
    net
}

#[test]
fn refund_and_platform_cost_are_balanced_and_idempotent() {
    let c = crate::test_support::database().unwrap();
    let net = covered_hour(&c);
    let gross = units_from_minor(1000).unwrap() / (31 * 24);
    assert_eq!(
        net,
        gross - crate::market_commission::cumulative_fee(gross, 1000).unwrap()
    );
    for time in [3600, 3605] {
        reconcile_platform_contracts_tx(&c, at(time)).unwrap();
        assert_eq!(covers(&c), 1);
        assert_eq!(posted(&c, "buyer"), gross);
        assert_eq!(
            wallet_snapshot_tx(&c, "provider").unwrap().available_units,
            net
        );
    }
    let journal: (i64,i64,i64,i64) = c.query_row(
        "SELECT count(*),sum(p.signed_units),sum(p.signed_units) FILTER (WHERE p.account_kind='owner_loss'),
                sum(p.signed_units) FILTER (WHERE p.account_kind='unfulfilled')
         FROM market_journal_transactions j JOIN market_journal_postings p ON p.journal_id=j.id
         JOIN market_platform_monthly_segments s ON s.id=j.source_id
         JOIN market_platform_service_evidence e ON e.id=s.source_id
         WHERE j.source_kind='monthly_segment' AND e.reason_code='platform_down' AND s.service_available=0",
        [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    assert_eq!(journal, (4, 0, net, gross));
    assert_eq!(
        c.query_row("SELECT count(*) FROM market_commission_splits", [], |r| r
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        0
    );
    for user in ["buyer", "provider"] {
        reconcile_wallet_tx(&c, user).unwrap();
    }
    let evidence: String = c
        .query_row(
            "SELECT id FROM market_platform_service_evidence WHERE reason_code='platform_down'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    samples(&c, 3600, "++++++++++++");
    reconcile_platform_contracts_tx(&c, at(7200)).unwrap();
    assert!(!mismatch_tx(&c, &evidence).unwrap());
}

#[test]
fn only_unavailable_hours_reaching_the_same_threshold_get_a_cover() {
    let gross = units_from_minor(1000).unwrap() / (31 * 24);
    for (slots, boot, refund, cover) in [
        ("++++++++++--", 0, 0, 0),
        ("+++++++++xxx", 0, gross, 0),
        ("++++++++x---", 0, gross, 0),
        ("++--++++++xx", 0, gross, gross),
        ("++---++++xxx", 0, gross, 0),
        // The failure after the start decides these two.
        ("++--x+++++xx", 901, gross, gross),
        ("++--x+++++xx", 900, gross, 0),
    ] {
        let c = crate::test_support::database().unwrap();
        let id = client_monthly_fixture(&c, START, 0);
        samples(&c, 0, slots);
        if boot > 0 {
            restart(&c, boot, 350);
        }
        for _ in 0..2 {
            settle_client_termination_tail_tx(&c, &id, &at(3600).to_rfc3339()).unwrap();
        }
        assert_eq!(posted(&c, "buyer"), refund, "{slots}");
        assert_eq!(posted(&c, "provider"), cover, "{slots}");
        assert_eq!(covers(&c), i64::from(cover > 0));
    }
}

#[test]
fn cover_matches_actual_delivery_with_cumulative_rounding_and_frozen_terms() {
    for rate in [0, 1000, 10000] {
        let run = |available| {
            let c = crate::test_support::database().unwrap();
            c.execute(
                "INSERT INTO market_commission_quote_terms VALUES ('quote-1','provider',1,?1,?2)",
                params![rate, START],
            )
            .unwrap();
            let id = client_monthly_fixture(&c, START, 0);
            // The sixth hour at 10% rounds one unit differently in isolation.
            let from = at(5 * 3600);
            settle_monthly_segment_tx(
                &c,
                &id,
                "earlier",
                START,
                &from.to_rfc3339(),
                true,
                &from.to_rfc3339(),
            )
            .unwrap();
            samples(
                &c,
                5 * 3600,
                if available {
                    "++++++++++++"
                } else {
                    "+++++++++---"
                },
            );
            settle_online_month_tx(&c, &id, LEASE, from, at(6 * 3600), false, at(6 * 3600))
                .unwrap();
            if available {
                c.query_row("SELECT net_amount_units FROM market_provider_earning_lots ORDER BY fulfilled_at DESC LIMIT 1",
                    [], |r| r.get::<_,i64>(0)).unwrap()
            } else {
                assert!(posted(&c, "provider") <= posted(&c, "buyer"));
                posted(&c, "provider")
            }
        };
        assert_eq!(run(true), run(false));
    }
}

#[test]
fn outage_spanning_a_paid_renewal_credits_each_period_once() {
    let c = crate::test_support::database().unwrap();
    let id = client_monthly_fixture(&c, START, 0);
    let boundary = 31 * 86400;
    let tail = at(boundary - 3600).to_rfc3339();
    settle_monthly_segment_tx(&c, &id, "earlier", START, &tail, false, &tail).unwrap();
    c.execute(
        "UPDATE market_platform_contracts SET last_evaluated_at=?1",
        params![tail],
    )
    .unwrap();
    crate::market_wallet::credit_verified_topup_tx(&c, "buyer", "renewal", 1000, "second", &tail)
        .unwrap();
    samples(&c, boundary - 3600, "+++++++++------+++++++++");
    for t in [boundary, boundary + 3600, boundary + 3600] {
        reconcile_platform_contracts_tx(&c, at(t)).unwrap();
    }
    assert_eq!(covers(&c), 2);
    let periods: i64 = c
        .query_row(
            "SELECT count(DISTINCT s.period_id) FROM market_platform_monthly_segments s
        JOIN market_journal_transactions j ON j.source_id=s.id AND j.action='platform_cover'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(periods, 2);
    reconcile_wallet_tx(&c, "provider").unwrap();
}

#[test]
fn holds_review_and_a_failed_cover_cannot_post_a_partial_settlement() {
    for block in [
        "INSERT INTO market_finance_reconciliation_cases(id,code,object_kind,object_id,status,created_at)
         VALUES ('case','provider_liability_mismatch','provider','provider','open','2026-01-01')",
        "UPDATE market_platform_contracts SET status='review_required'",
        "CREATE TRIGGER fail_cover BEFORE INSERT ON market_journal_transactions WHEN NEW.action='platform_cover'
         BEGIN SELECT RAISE(ABORT,'injected error'); END",
    ] {
        let c = crate::test_support::database().unwrap();
        client_monthly_fixture(&c, START, 0);
        samples(&c, 0, "+++++++++---");
        c.execute_batch(block).unwrap();
        reconcile_platform_contracts_tx(&c,at(3600)).unwrap();
        assert_eq!(covers(&c),0);
        assert_eq!(posted(&c,"buyer"),0);
        assert_eq!(c.query_row("SELECT count(*) FROM market_platform_monthly_segments",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    }
}

#[test]
fn a_hold_on_the_sellers_wallet_does_not_delay_the_buyers_refund() {
    let c = crate::test_support::database().unwrap();
    client_monthly_fixture(&c, START, 0);
    samples(&c, 0, "+++++++++---");
    c.execute_batch(
        "INSERT INTO market_finance_reconciliation_cases(id,code,object_kind,object_id,status,created_at)
         VALUES ('case','wallet_projection_mismatch','wallet','provider','open','2026-01-01')",
    )
    .unwrap();
    reconcile_platform_contracts_tx(&c, at(3600)).unwrap();
    let gross = units_from_minor(1000).unwrap() / (31 * 24);
    assert_eq!(
        (posted(&c, "buyer"), posted(&c, "provider")),
        (gross, gross)
    );
    reconcile_wallet_tx(&c, "provider").unwrap();
}

#[test]
fn a_period_without_a_commission_row_is_free_unless_terms_were_recorded() {
    let gross = units_from_minor(1000).unwrap() / (31 * 24);
    for recorded in [false, true] {
        let c = crate::test_support::database().unwrap();
        if recorded {
            crate::market_commission::freeze_quote_tx(&c, "quote-1", "provider", START).unwrap();
        }
        client_monthly_fixture(&c, START, 0);
        c.execute_batch(
            "CREATE TEMP VIEW market_commission_periods AS
             SELECT * FROM main.market_commission_periods WHERE 0",
        )
        .unwrap();
        samples(&c, 0, "+++++++++---");
        reconcile_platform_contracts_tx(&c, at(3600)).unwrap();
        assert_eq!(posted(&c, "buyer"), gross);
        assert_eq!(posted(&c, "provider"), if recorded { 0 } else { gross });
        let evidence: String = c
            .query_row(
                "SELECT id FROM market_platform_service_evidence WHERE reason_code='platform_down'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(mismatch_tx(&c, &evidence).unwrap(), recorded);
    }
}
