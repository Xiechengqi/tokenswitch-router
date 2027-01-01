//! Every ending goes through the same functions production uses; rows are only
//! written directly to set up a rental, never to say how it ended.
use super::*;
use crate::client_market_termination::accept_tx;
use crate::market_provider_rank as rank;

const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;
const TRIAL: i64 = 5 * DAY;
const NOTE: &str = "private reclaim note";

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Month,
    Trial(i64),
    Fixed(i64),
    Open,
}

fn iso(at: i64) -> String {
    reconcile::iso(at).unwrap()
}

/// A running rental on its own Client, with its own buyer.
fn rent(c: &Connection, lease: &str, seller: &str, kind: Kind, start: i64) {
    let host = format!("host-{lease}");
    crate::test_support::online_listing(c, &host, seller, &format!("{seller}@example.test"));
    rent_on(c, lease, &host, seller, kind, start);
}

fn rent_on(c: &Connection, lease: &str, host: &str, seller: &str, kind: Kind, start: i64) {
    let buyer = format!("buyer-{lease}");
    let at = iso(start);
    crate::test_support::online_lease(c, lease, host, seller, &buyer, &at);
    match kind {
        Kind::Open => return,
        Kind::Fixed(days) => {
            c.execute(
                "UPDATE online_client_quotes SET free_days=?2 WHERE id=?1",
                params![lease, days],
            )
            .unwrap();
            c.execute(
                "UPDATE online_client_leases SET grant_until=?2 WHERE id=?1",
                params![lease, start + days * DAY],
            )
            .unwrap();
            return;
        }
        Kind::Month | Kind::Trial(_) => {}
    }
    let trial = if let Kind::Trial(seconds) = kind {
        seconds
    } else {
        0
    };
    c.execute(
        "UPDATE online_client_quotes SET cycle_price_minor=1000 WHERE id=?1",
        params![lease],
    )
    .unwrap();
    crate::market_wallet::credit_verified_topup_tx(
        c,
        &buyer,
        &format!("fund-{lease}"),
        1000,
        &format!("receipt-{lease}"),
        &at,
    )
    .unwrap();
    crate::client_market_termination::freeze_quote_tx(c, lease).unwrap();
    let contract = wallet::prepare_contract_tx(
        c,
        &wallet::PrepareContract {
            trial_only: false,
            product_kind: "client_host",
            product_ref: lease,
            trial_scope_ref: host,
            quote_id: lease,
            buyer_user_id: &buyer,
            provider_user_id: seller,
            offer_revision: 1,
            billing_model: wallet::BillingModel::CalendarMonth,
            price_minor: 1000,
            auto_renew: true,
            trial_seconds: trial,
            trial_allowance_seconds: trial,
        },
        &at,
    )
    .unwrap();
    wallet::bind_client_installation_tx(c, &contract, lease, lease, &buyer, seller, &at).unwrap();
    wallet::activate_contract_tx(c, &contract, &at, &at).unwrap();
}

fn reclaim(c: &Connection, lease: &str, mode: &str, now: i64) {
    let reason = if mode == "immediate" {
        "tenant_violation"
    } else {
        "need_machine"
    };
    let request =
        serde_json::from_value(json!({"mode": mode, "reason": reason, "note": NOTE})).unwrap();
    let seller = text(
        c,
        "SELECT seller_id FROM online_client_leases WHERE id=?1",
        lease,
    );
    let _ = seller::schedule_tx(c, lease, &seller, &request, now).unwrap();
}

/// What the buyer's `end` request does while a reclaim is pending.
fn leave_during_notice(c: &Connection, lease: &str, now: i64) {
    let seller = text(
        c,
        "SELECT seller_id FROM online_client_leases WHERE id=?1",
        lease,
    );
    accept_tx(c, lease, Some(&seller), "provider_reclaim", None, &iso(now)).unwrap();
    fence(c, lease, now);
}

fn leave(c: &Connection, lease: &str, now: i64) {
    c.execute(
        "INSERT INTO client_termination_previews(id,installation_id,buyer_user_id,period_id,policy_version,expires_at)
         SELECT 'preview-'||r.id,r.id,r.buyer_id,p.id,coalesce(t.policy_version,0),?2 FROM online_client_leases r
           LEFT JOIN market_platform_contracts c ON c.product_ref=r.id
           LEFT JOIN market_platform_periods p ON p.contract_id=c.id AND p.sequence=c.current_period_sequence
           LEFT JOIN client_termination_period_terms t ON t.period_id=p.id WHERE r.id=?1",
        params![lease, iso(now + 60)],
    )
    .unwrap();
    let request = serde_json::from_value(
        json!({"previewId": format!("preview-{lease}"), "reason": "voluntary", "claim": ""}),
    )
    .unwrap();
    let buyer = format!("buyer-{lease}");
    accept_tx(
        c,
        lease,
        Some(&buyer),
        "client_release",
        Some(&request),
        &iso(now),
    )
    .unwrap();
    fence(c, lease, now);
}

fn fence(c: &Connection, lease: &str, now: i64) {
    let host = text(
        c,
        "SELECT installation_id FROM online_client_leases WHERE id=?1",
        lease,
    );
    reconcile::fence(c, &host, lease, now).unwrap();
}

fn text(c: &Connection, sql: &str, id: &str) -> String {
    c.query_row(sql, params![id], |r| r.get(0)).unwrap()
}

fn number(c: &Connection, sql: &str, id: &str) -> i64 {
    c.query_row(sql, params![id], |r| r.get(0)).unwrap()
}

fn period_end(c: &Connection, lease: &str) -> i64 {
    number(
        c,
        "SELECT unixepoch(p.period_end) FROM market_platform_periods p
           JOIN market_platform_contracts c ON c.id=p.contract_id WHERE c.product_ref=?1",
        lease,
    )
}

fn ended_as(c: &Connection, lease: &str) -> String {
    text(
        c,
        "SELECT reason FROM client_market_terminations WHERE installation_id=?1",
        lease,
    )
}

fn record(c: &Connection, seller: &str, now: i64) -> RentalRecord {
    of(c, [seller], now).remove(seller).unwrap()
}

/// The compensation uses the record's own test: an early reclaim of a paid month
/// owes it, and nothing else does.
fn assert_owed(c: &Connection, kind: Kind, reclaimed: i64) {
    let owed: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM client_reclaim_compensations",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(owed, if kind == Kind::Month { reclaimed } else { 0 });
}

/// `(rentals, active, reclaimed)` after one rental ran through `ending`.
fn after(kind: Kind, start: i64, now: i64, ending: impl Fn(&Connection)) -> (i64, i64, i64) {
    let c = crate::test_support::database().unwrap();
    rent(&c, "a", "seller", kind, start);
    ending(&c);
    let record = record(&c, "seller", now);
    assert!(record.ever_rented);
    assert_owed(&c, kind, record.reclaimed);
    (record.rentals, record.active, record.reclaimed)
}

#[test]
fn only_activated_rentals_to_someone_else_count() {
    let now = stamp();
    let c = crate::test_support::database().unwrap();
    assert_eq!(record(&c, "seller", now), RentalRecord::default());
    rent(&c, "own", "seller", Kind::Open, now - DAY);
    c.execute("UPDATE online_client_leases SET buyer_id=seller_id", [])
        .unwrap();
    rent(&c, "opening", "seller", Kind::Open, now - DAY);
    c.execute(
        "UPDATE online_client_leases SET state='starting',activated_at=NULL WHERE id='opening'",
        [],
    )
    .unwrap();
    assert_eq!(record(&c, "seller", now), RentalRecord::default());
    // An order cancelled before it opened took nothing from a tenant.
    reclaim(&c, "opening", "notice", now);
    assert_eq!(ended_as(&c, "opening"), "provider_reclaim");
    assert_eq!(record(&c, "seller", now), RentalRecord::default());
    rent(&c, "live", "seller", Kind::Open, now - DAY);
    let record = record(&c, "seller", now);
    assert_eq!((record.rentals, record.active, record.reclaimed), (1, 1, 0));
}

#[test]
fn a_reclaim_counts_only_when_it_cuts_the_tenants_time_short() {
    let now = stamp();
    let start = now - 10 * DAY;
    for kind in [Kind::Month, Kind::Trial(TRIAL), Kind::Fixed(30), Kind::Open] {
        // With notice: pending first, then carried out by the regular cycle.
        let pending = after(kind, start, now, |c| reclaim(c, "a", "notice", now));
        assert_eq!(pending, (1, 1, 0));
        let notice = after(kind, start, now + DAY, |c| {
            reclaim(c, "a", "notice", now);
            assert!(!reconcile::lease_cycle_tx(c, now + DAY - 1).unwrap());
            assert!(reconcile::lease_cycle_tx(c, now + DAY).unwrap());
            assert_eq!(ended_as(c, "a"), "provider_reclaim");
        });
        assert_eq!(notice, (1, 0, 1));
        let immediate = after(kind, start, now, |c| reclaim(c, "a", "immediate", now));
        assert_eq!(immediate, (1, 0, 1));
        let escalated = after(kind, start, now + HOUR, |c| {
            reclaim(c, "a", "notice", now);
            reclaim(c, "a", "immediate", now + HOUR);
        });
        assert_eq!(escalated, (1, 0, 1));
        let left_first = after(kind, start, now + HOUR, |c| {
            reclaim(c, "a", "notice", now);
            leave_during_notice(c, "a", now + HOUR);
        });
        assert_eq!(left_first, (1, 0, 1));
        let cancelled = after(kind, start, now + 2 * DAY, |c| {
            reclaim(c, "a", "notice", now);
            let _ = seller::cancel_tx(c, "a", "seller", now + HOUR).unwrap();
            reconcile::lease_cycle_tx(c, now + 2 * DAY).unwrap();
        });
        assert_eq!(cancelled, (1, 1, 0));
        // The tenant leaving after a cancelled reclaim is their own choice.
        let left_after_cancel = after(kind, start, now + 2 * HOUR, |c| {
            reclaim(c, "a", "notice", now);
            let _ = seller::cancel_tx(c, "a", "seller", now + HOUR).unwrap();
            leave(c, "a", now + 2 * HOUR);
        });
        assert_eq!(left_after_cancel, (1, 0, 0));
        let left = after(kind, start, now, |c| leave(c, "a", now));
        assert_eq!(left, (1, 0, 0));
    }
}

#[test]
fn a_month_end_reclaim_never_counts() {
    let now = stamp();
    let start = now - 10 * DAY;
    let kept = after(Kind::Month, start, now + 40 * DAY, |c| {
        reclaim(c, "a", "period_end", now);
        let end = period_end(c, "a");
        assert!(reconcile::lease_cycle_tx(c, end).unwrap());
        assert_eq!(ended_as(c, "a"), "provider_reclaim");
    });
    assert_eq!(kept, (1, 0, 0));
    // Leaving early under it is recorded as the reclaim, yet took nothing away.
    let left_early = after(Kind::Month, start, now + HOUR, |c| {
        reclaim(c, "a", "period_end", now);
        leave_during_notice(c, "a", now + HOUR);
        assert_eq!(ended_as(c, "a"), "provider_reclaim");
    });
    assert_eq!(left_early, (1, 0, 0));
    let taken_after_all = after(Kind::Month, start, now + HOUR, |c| {
        reclaim(c, "a", "period_end", now);
        reclaim(c, "a", "immediate", now + HOUR);
    });
    assert_eq!(taken_after_all, (1, 0, 1));
}

#[test]
fn a_notice_that_outlasts_the_rental_does_not_count() {
    let now = stamp();
    let month = after(Kind::Month, now - 10 * DAY, now + 40 * DAY, |c| {
        let end = period_end(c, "a");
        reclaim(c, "a", "notice", end - HOUR);
        assert!(reconcile::lease_cycle_tx(c, end).unwrap());
        assert_eq!(ended_as(c, "a"), "provider_reclaim");
    });
    assert_eq!(month, (1, 0, 0));
    let fixed = after(Kind::Fixed(7), now - 7 * DAY + HOUR, now + HOUR, |c| {
        reclaim(c, "a", "notice", now);
        assert!(reconcile::lease_cycle_tx(c, now + HOUR).unwrap());
    });
    assert_eq!(fixed, (1, 0, 0));
    // Trial time stops while the Client is down, so some can be left over.
    let trial = after(Kind::Trial(10 * HOUR), now - HOUR, now + 11 * HOUR, |c| {
        reclaim(c, "a", "notice", now);
        assert!(reconcile::lease_cycle_tx(c, now + 11 * HOUR).unwrap());
        assert_eq!(ended_as(c, "a"), "provider_reclaim");
        assert!(
            number(
                c,
                "SELECT trial_seconds_remaining FROM market_platform_contracts WHERE product_ref=?1",
                "a"
            ) > 0
        );
    });
    assert_eq!(trial, (1, 0, 0));
}

#[test]
fn endings_the_seller_did_not_cause_never_count() {
    let now = stamp();
    let expired = after(Kind::Fixed(7), now - 7 * DAY, now, |c| {
        assert!(reconcile::lease_cycle_tx(c, now).unwrap());
        assert_eq!(ended_as(c, "a"), "workspace_expired");
    });
    assert_eq!(expired, (1, 0, 0));
    let trial_over = after(Kind::Trial(HOUR), now - HOUR, now, |c| {
        c.execute(
            "UPDATE market_platform_contracts SET after_trial='end',renewal_policy='manual'",
            [],
        )
        .unwrap();
        let contract = text(
            c,
            "SELECT id FROM market_platform_contracts WHERE product_ref=?1",
            "a",
        );
        let (from, to) = (iso(now - HOUR), iso(now));
        wallet::advance_trial_interval_tx(
            c,
            &contract,
            "client_host_health",
            "hour",
            &from,
            &to,
            true,
            &to,
        )
        .unwrap();
        assert!(reconcile::lease_cycle_tx(c, now).unwrap());
        assert_eq!(ended_as(c, "a"), "trial_completed");
    });
    assert_eq!(trial_over, (1, 0, 0));
    let unfunded = |reclaimed: bool| {
        after(Kind::Month, now - 40 * DAY, now, |c| {
            let contract = text(
                c,
                "SELECT id FROM market_platform_contracts WHERE product_ref=?1",
                "a",
            );
            let end = period_end(c, "a");
            let (from, to) = (iso(now - 40 * DAY), iso(end));
            wallet::settle_monthly_segment_tx(c, &contract, "served", &from, &to, true, &to)
                .unwrap();
            assert!(!wallet::renew_monthly_contract_tx(c, &contract, &to).unwrap());
            if reclaimed {
                reclaim(c, "a", "notice", end + HOUR);
                assert_eq!(ended_as(c, "a"), "provider_reclaim");
            } else {
                let until = iso(end + DAY);
                assert!(!wallet::resume_suspended_contract_tx(c, &contract, &until).unwrap());
                assert!(reconcile::lease_cycle_tx(c, end + DAY).unwrap());
                assert_eq!(ended_as(c, "a"), "insufficient_funds");
            }
        })
    };
    assert_eq!(unfunded(false), (1, 0, 0));
    // Paused for an unpaid month: the paid one had already run out.
    assert_eq!(unfunded(true), (1, 0, 0));
}

#[test]
fn a_reclaim_whose_accounting_is_deferred_still_counts() {
    let now = stamp();
    let c = crate::test_support::database().unwrap();
    rent(&c, "a", "seller", Kind::Month, now - 10 * DAY);
    // The fence stands even when the wallet refuses the termination record.
    let service = text(
        &c,
        "SELECT service_ref FROM market_platform_contracts WHERE product_ref=?1",
        "a",
    );
    let refer = |to: &str| {
        c.execute(
            "UPDATE market_platform_contracts SET service_ref=?1",
            params![to],
        )
        .unwrap();
    };
    refer("someone-else");
    reclaim(&c, "a", "immediate", now);
    let ended = "SELECT count(*) FROM client_market_terminations WHERE installation_id=?1";
    let counts = |c: &Connection| {
        let record = record(c, "seller", now);
        (record.rentals, record.active, record.reclaimed)
    };
    assert_eq!(number(&c, ended, "a"), 0);
    assert_eq!(counts(&c), (1, 0, 1));
    assert_owed(&c, Kind::Month, 0);
    // The retry records it at the same cutoff, compensation included.
    refer(&service);
    reconcile::automatic_exit_tx(&c, "a", now).unwrap();
    assert_eq!(number(&c, ended, "a"), 1);
    assert_eq!(counts(&c), (1, 0, 1));
    assert_owed(&c, Kind::Month, 1);
}

#[test]
fn each_page_reads_what_a_reclaim_costs_and_only_where_it_applies() {
    let now = stamp();
    let c = crate::test_support::database().unwrap();
    rent(&c, "month", "seller", Kind::Month, now - 10 * DAY);
    rent(&c, "trial", "seller", Kind::Trial(TRIAL), now - DAY);
    rent(&c, "open", "seller", Kind::Open, now - DAY);
    let seller = || {
        let scope = SellerInventoryScope {
            seller_id: "seller",
            ..Default::default()
        };
        let rows = super::super::seller_items(&c, &scope, -1, 0).unwrap();
        json!(rows)
    };
    let of = |rows: &Value, key: &str, id: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|row| row[key] == id)
            .unwrap()
            .clone()
    };
    let dollar = (100 * 86_400).to_string();
    let rows = seller();
    let cost = &of(&rows, "id", "month")["reclaimCompensation"];
    assert_eq!(cost["rateBps"], 1000);
    assert_eq!(cost["capUnits"], dollar);
    // Nothing has been earned yet, so nothing could be paid.
    assert_eq!(cost["payableUnits"], "0");
    for id in ["trial", "open"] {
        assert!(of(&rows, "id", id).get("reclaimCompensation").is_none());
    }
    let config = crate::store::tests::test_config("client-reclaim-cost");
    let tenant = |user: &str| {
        let query = LeaseListQuery {
            current: false,
            focus: None,
            lease_id: None,
        };
        json!(super::super::buyer_leases(&c, &config, user, &query).unwrap())
    };
    let month = || of(&tenant("buyer-month"), "leaseId", "month");
    assert!(month().get("reclaimCompensation").is_none());
    reclaim(&c, "month", "notice", now);
    assert_eq!(month()["reclaimCompensation"]["capUnits"], dollar);
    // Once it is over the seller reads what was taken from the income instead.
    fence(&c, "month", now + DAY);
    c.execute_batch(
        "DROP TRIGGER trg_client_reclaim_compensation_immutable;
         PRAGMA ignore_check_constraints=ON;",
    )
    .unwrap();
    c.execute(
        "UPDATE client_reclaim_compensations SET paid_units=86400",
        [],
    )
    .unwrap();
    let ended = of(&seller(), "id", "month");
    assert!(ended.get("reclaimCompensation").is_none());
    assert_eq!(ended["reclaimPaidUnits"], "86400");
}

#[test]
fn the_window_is_ninety_days_and_never_rented_stays_distinct() {
    let now = stamp();
    let c = crate::test_support::database().unwrap();
    rent(&c, "old", "seller", Kind::Open, now - 100 * DAY);
    reclaim(&c, "old", "immediate", now - 91 * DAY);
    assert_eq!(
        record(&c, "seller", now),
        RentalRecord {
            ever_rented: true,
            ..Default::default()
        }
    );
    rent(&c, "edge", "seller", Kind::Open, now - 200 * DAY);
    reclaim(&c, "edge", "immediate", now - 90 * DAY);
    rent(&c, "long", "seller", Kind::Open, now - 300 * DAY);
    let record = record(&c, "seller", now);
    assert_eq!((record.rentals, record.active, record.reclaimed), (2, 1, 1));
}

#[test]
fn lengths_need_enough_rentals_to_not_describe_one_buyer() {
    let now = stamp();
    let c = crate::test_support::database().unwrap();
    let lengths = |c: &Connection| {
        let r = record(c, "seller", now);
        (r.longest_days, r.median_days, r.median_reclaim_hours)
    };
    let end = |lease: &str, used: i64, mode: &str| {
        rent(&c, lease, "seller", Kind::Open, now - used);
        if mode == "leave" {
            leave(&c, lease, now);
        } else {
            reclaim(&c, lease, mode, now);
        }
    };
    end("a", 10 * HOUR, "immediate");
    assert_eq!(lengths(&c), (None, None, None));
    end("b", 20 * HOUR, "immediate");
    assert_eq!(lengths(&c), (Some(0), None, Some(15)));
    end("c", 40 * DAY, "leave");
    end("d", 6 * DAY, "leave");
    // 10 h, 20 h, 6 d and 40 d: the middle two average 3 days 10 hours.
    assert_eq!(lengths(&c), (Some(40), Some(3), Some(15)));
    end("e", 3 * DAY, "immediate");
    assert_eq!(lengths(&c), (Some(40), Some(3), Some(20)));
    let record = record(&c, "seller", now);
    assert_eq!((record.reclaimed, record.violation_claimed), (3, 3));
}

#[test]
fn frequent_means_two_reclaims_and_a_third_of_the_ended_rentals() {
    let frequent = |reclaimed: usize, ended: usize| {
        Tally {
            ended: vec![DAY; ended],
            reclaimed: vec![DAY; reclaimed],
            ..Default::default()
        }
        .finish()
        .frequent_reclaims
    };
    assert!(!frequent(0, 0));
    assert!(!frequent(1, 1));
    assert!(frequent(2, 2));
    assert!(frequent(2, 6));
    assert!(!frequent(2, 7));
    assert!(frequent(3, 9));
}

#[test]
fn a_running_rental_does_not_soften_frequent_reclaims() {
    let now = stamp();
    let c = crate::test_support::database().unwrap();
    for (index, lease) in ["a", "b", "c", "d", "e", "f"].into_iter().enumerate() {
        rent(&c, lease, "seller", Kind::Open, now - DAY);
        if index < 2 {
            reclaim(&c, lease, "immediate", now);
        } else {
            leave(&c, lease, now);
        }
    }
    rent(&c, "live", "seller", Kind::Open, now - DAY);
    let first = record(&c, "seller", now);
    assert_eq!((first.rentals, first.reclaimed), (7, 2));
    assert!(first.frequent_reclaims);
    leave(&c, "live", now);
    assert!(!record(&c, "seller", now).frequent_reclaims);
}

#[test]
fn sellers_are_read_together_and_kept_apart_through_the_index() {
    let now = stamp();
    let c = crate::test_support::database().unwrap();
    rent(&c, "a", "seller", Kind::Open, now - DAY);
    reclaim(&c, "a", "immediate", now);
    rent(&c, "b", "other", Kind::Open, now - DAY);
    READS.set(0);
    let records = of(&c, ["seller", "other", "seller", "new"], now);
    assert_eq!(READS.get(), 1);
    assert_eq!(records.len(), 3);
    assert_eq!(records["seller"].reclaimed, 1);
    assert_eq!(records["seller"].active, 0);
    assert_eq!(records["other"].reclaimed, 0);
    assert_eq!(records["other"].active, 1);
    assert_eq!(records["new"], RentalRecord::default());

    let sql = format!("EXPLAIN QUERY PLAN {}", history_sql());
    let mut stmt = c.prepare(&sql).unwrap();
    let plan = stmt
        .query_map(params![json!(["seller", "other"]).to_string(), DAY], |r| {
            r.get::<_, String>(3)
        })
        .unwrap()
        .collect::<crate::db::Result<Vec<_>>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|step| step.contains("online_client_seller") && step.contains("seller_id=?")),
        "{plan:?}"
    );
    for table in ["r", "c", "p", "q", "t"] {
        assert!(
            !plan.iter().any(|step| step == &format!("SCAN {table}")),
            "{plan:?}"
        );
    }
}

#[test]
fn provider_reclaims_leave_v5_scores_and_tied_positions_unchanged() {
    let c = crate::test_support::database().unwrap();
    let now = rank::tests::tied_sellers(&c);
    for seller in ["a", "b"] {
        crate::test_support::online_listing(
            &c,
            &format!("listed-{seller}"),
            seller,
            &format!("{seller}@example.com"),
        );
    }
    let publish = |second, reads| {
        READS.set(0);
        assert_eq!(
            rank::generate_conn(&c, now + Duration::seconds(second), None).unwrap(),
            2
        );
        assert_eq!(READS.get(), reads);
        rank::latest_rank_projections(&c).unwrap()
    };
    let before = publish(0, 1);
    assert_eq!(rank::ALGORITHM_VERSION, "provider-rank-v5");
    assert!(before["mp_a"].score_bps.is_some());
    assert_eq!(before["mp_a"].rank_position, Some(1));
    assert_eq!(before["mp_b"].rank_position, Some(2));

    // Only the ending is recent. Keep new orders and changes to current stock
    // out of the comparison so that the only new signal is the rental record.
    for lease in ["past-1", "past-2"] {
        rent(&c, lease, "a", Kind::Open, now.timestamp() - 91 * DAY);
        reclaim(&c, lease, "immediate", now.timestamp());
    }
    c.execute("UPDATE online_client_listings SET state='unlisted' WHERE installation_id LIKE 'host-past-%'", []).unwrap();
    let summary = || {
        let metrics = text(
            &c,
            "SELECT metrics_json FROM market_provider_rank_entries e
            JOIN market_provider_rank_generations g ON g.id=e.generation_id
            WHERE market_provider_id=?1 ORDER BY g.published_at DESC LIMIT 1",
            "mp_a",
        );
        serde_json::from_str::<Value>(&metrics).unwrap()
    };
    assert_eq!(publish(1, 1), before);
    assert_eq!(
        summary()["clientReclaims"],
        json!({"reclaimed":2,"rentals":2})
    );
    // Both sellers still list Shares, but neither lists a Client.
    c.execute("UPDATE online_client_listings SET state='unlisted'", [])
        .unwrap();
    publish(2, 0);
    assert!(summary().get("clientReclaims").is_none());
}

async fn provider_json(state: &ServerState, path: &str) -> Value {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let mut request = Request::builder().uri(path);
    if path.starts_with("/v1/account/") {
        request = request.header("authorization", "Bearer seller-token");
    }
    let response = crate::market_providers::router()
        .with_state(state.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn providers_publish_only_frequent_reclaims_and_read_the_live_catalog_record_in_detail() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    let state = proxy_test_state(
        &proxy_test_config("provider-client-record"),
        Default::default(),
    );
    let now = Utc::now();
    let ts = now.timestamp();
    let expected = json!({"reclaimed":7,"rentals":12});
    {
        let c = state.store.conn.lock().await;
        inventory_tests::paid_client_fixture(&c, "private-host", "private-owner");
        c.execute(
            "UPDATE market_provider_profiles SET id='mp_live' WHERE user_id='private-owner'",
            [],
        )
        .unwrap();
        c.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE user_id='private-owner'",
            params![crate::store::hash_token("seller-token")],
        )
        .unwrap();
        for (profile, seller, rentals, taken) in [
            ("mp_live", "private-owner", 12, 7),
            ("mp_once", "private-once", 1, 1),
            ("mp_low", "private-low", 7, 2),
            ("mp_new", "private-new", 0, 0),
        ] {
            if profile != "mp_live" {
                rank::tests::insert_profile(&c, profile, Some(seller));
                crate::test_support::online_listing(
                    &c,
                    profile,
                    seller,
                    &format!("{seller}@example.com"),
                );
            }
            for i in 0..rentals {
                let lease = format!("lease-{profile}-{i}");
                rent(&c, &lease, seller, Kind::Open, ts - 9 * HOUR);
                if i < taken {
                    reclaim(&c, &lease, "immediate", ts);
                } else {
                    leave(&c, &lease, ts);
                }
            }
        }
        READS.set(0);
        assert_eq!(rank::generate_conn(&c, now, None).unwrap(), 4);
        assert_eq!(READS.get(), 1);
    }
    let list = provider_json(&state, "/v1/market-providers").await;
    let mine = provider_json(&state, "/v1/account/market-provider").await;
    assert_eq!(mine["standing"]["quality"]["clientReclaims"], expected);
    assert_eq!(READS.get(), 1);
    {
        let c = state.store.conn.lock().await;
        for row in list["providers"].as_array().unwrap() {
            let id = row["id"].as_str().unwrap();
            let metrics: Value = serde_json::from_str(&text(
                &c,
                "SELECT metrics_json FROM market_provider_rank_entries WHERE market_provider_id=?1",
                id,
            ))
            .unwrap();
            assert_eq!(
                metrics.get("clientReclaims"),
                (id == "mp_live").then_some(&expected)
            );
            assert_eq!(
                row["quality"].get("clientReclaims"),
                metrics.get("clientReclaims")
            );
            assert!(row.get("clientRecord").is_none());
        }
        rent(&c, "lease-latest", "private-owner", Kind::Open, ts - HOUR);
        reclaim(&c, "lease-latest", "immediate", ts);
    }
    let detail = provider_json(&state, "/v1/market-providers/mp_live").await;
    let catalog = public_listings_value(&state).await.unwrap();
    assert_eq!(
        detail["clientRecord"],
        catalog["listings"][0]["rentalRecord"]
    );
    assert_eq!(detail["clientRecord"]["reclaimed"], 8);
    assert_eq!(detail["quality"]["clientReclaims"], expected);
    for body in [list.to_string(), detail.to_string()] {
        for secret in [
            "@", "private-", "userId", "buyer-", "lease-", "leaseId", NOTE,
        ] {
            assert!(!body.contains(secret), "{secret}");
        }
    }

    // A failed history read leaves both the detail and a new generation usable.
    {
        let c = state.store.conn.lock().await;
        c.execute_batch("CREATE TEMP VIEW market_platform_periods AS SELECT 1 AS missing")
            .unwrap();
        assert_eq!(
            rank::generate_conn(&c, now + Duration::seconds(1), None).unwrap(),
            4
        );
    }
    let partial = provider_json(&state, "/v1/market-providers/mp_live").await;
    assert!(partial.get("clientRecord").is_none());
    assert!(partial["quality"].get("clientReclaims").is_none());
    {
        let c = state.store.conn.lock().await;
        c.execute_batch(
            "DROP VIEW temp.market_platform_periods;
            UPDATE online_client_listings SET state='unlisted' WHERE seller_id='private-owner'",
        )
        .unwrap();
    }
    READS.set(0);
    let gone = provider_json(&state, "/v1/market-providers/mp_live").await;
    assert!(gone.get("clientRecord").is_none());
    assert_eq!(READS.get(), 0);
}

#[tokio::test]
async fn buyers_visitors_and_the_seller_read_the_same_numbers() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    let state = proxy_test_state(&proxy_test_config("client-record"), Default::default());
    let now = stamp();
    {
        let c = state.store.conn.lock().await;
        for (host, seller) in [
            ("host-1", "seller"),
            ("host-2", "seller"),
            ("host-3", "other"),
        ] {
            inventory_tests::paid_client_fixture(&c, host, seller);
        }
        rent_on(
            &c,
            "lease-1",
            "host-1",
            "seller",
            Kind::Month,
            now - 9 * DAY,
        );
        reclaim(&c, "lease-1", "immediate", now);
        rent_on(
            &c,
            "lease-2",
            "host-2",
            "seller",
            Kind::Month,
            now - 9 * DAY,
        );
        let reader = crate::market_finance_auth::test_session(&c, "reader");
        for user in ["seller", "reader"] {
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE user_id=?2",
                params![crate::store::hash_token(&format!("token-{user}")), user],
            )
            .unwrap();
        }
        assert_eq!(reader.user_id, "reader");
    }
    // The page reads on a worker thread. Count on this one.
    READS.set(0);
    let c = state.store.conn.lock().await;
    listings_tx(&c, &state, ListingsQuery::default(), None).unwrap();
    drop(c);
    assert_eq!(READS.get(), 1);
    let public = public_listings_value(&state).await.unwrap();
    let rows = |value: &Value| -> HashMap<String, Value> {
        value["listings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["installationId"].as_str().unwrap().to_owned(),
                    row["rentalRecord"].clone(),
                )
            })
            .collect()
    };
    let records = rows(&public);
    assert_eq!(records.len(), 3);
    assert_eq!(
        records["host-1"],
        json!({"everRented": true, "rentals": 2, "active": 1, "reclaimed": 1, "violationClaimed": 1,
            "longestDays": null, "medianDays": null, "medianReclaimHours": null, "frequentReclaims": false})
    );
    assert_eq!(records["host-1"], records["host-2"]);
    assert_eq!(records["host-3"]["everRented"], json!(false));
    let raw = public.to_string();
    for private in ["buyer-lease", "lease-1", "lease-2", NOTE] {
        assert!(!raw.contains(private), "{private}");
    }
    let viewer = ListingViewer {
        user_id: "reader".into(),
        email: "reader@example.test".into(),
    };
    let signed_in = listings_value_for_viewer(&state, viewer).await.unwrap();
    assert_eq!(rows(&signed_in), records);

    for view in [
        None,
        Some(SellerInventoryView::Current),
        Some(SellerInventoryView::History),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer token-seller".parse().unwrap());
        let query = SellerInventoryQuery {
            installation_id: None,
            view,
            page: None,
            search: None,
        };
        let Json(own) = seller_inventory(State(state.clone()), Query(query), headers)
            .await
            .unwrap();
        assert_eq!(own["rentalRecord"], records["host-1"]);
    }
}

#[test]
fn unused_free_rentals_never_count_as_early_or_as_violations() {
    let c = crate::test_support::database().unwrap();
    let now = stamp();
    rent(&c, "unused", "seller", Kind::Open, now - DAY);
    c.execute("UPDATE online_client_quotes SET idle_release=1", [])
        .unwrap();
    let v = serde_json::from_value(json!({"reason":"idle","mode":"immediate"})).unwrap();
    let _ = seller::schedule_tx(&c, "unused", "seller", &v, now).unwrap();
    assert!(!reclaimed_early_tx(&c, "unused").unwrap());
    assert_eq!(ended_as(&c, "unused"), "unused");
    let r = record(&c, "seller", now);
    assert_eq!((r.rentals, r.reclaimed, r.violation_claimed), (1, 0, 0));
}
