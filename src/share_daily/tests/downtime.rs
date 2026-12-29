use super::*;

const START: i64 = T - 10 * HOUR_MS;
const END: i64 = START + DAY_MS;
const AT: i64 = END + HOUR_MS;
const UNLOCK: i64 = AT + WEEK_MS;
const FEE: i64 = MONTH / 30;

fn outage(c: &Connection, share: &str, reason: &str, from: i64, to: i64) {
    c.execute(
        "INSERT INTO share_daily_outages VALUES(?1,?2,?3,?4)",
        params![share, from, to, reason],
    )
    .unwrap();
}

fn first_day(reason: &str) -> (Connection, Lot) {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, START);
    outage(&c, SHARE, reason, START, START + 6 * HOUR_MS);
    used(&c, &id, day_of(START), 0, true);
    pass(&c, AT);
    let lot = lots(&c, &id).remove(0);
    (c, lot)
}

fn net(l: &Lot, back: i64) -> i64 {
    l.fee() - back - commission(l.fee() - back, l.commission_bps)
}

fn pay(c: &Connection, lot: &Lot, ts: i64) -> Result<()> {
    atomic(c, |c| settle::pay(c, &lot.id, lot.first_day, ts))
}

#[test]
fn rollout_preserves_old_offline_rows_and_every_column_of_settled_days() {
    let (c, _) = first_day(outage::OFFLINE);
    let history = || {
        [
            "SELECT * FROM share_daily_outages WHERE ended_ms IS NOT NULL AND started_ms<?1",
            "SELECT * FROM share_daily_settlements WHERE settled_ms<=?1",
        ]
        .map(|sql| {
            let data = rows(&c, sql, params![AT], |r| {
                (0..r.column_count())
                    .map(|i| r.get::<_, crate::db::types::Value>(i))
                    .collect::<crate::db::Result<Vec<_>>>()
            })
            .unwrap();
            assert_eq!(data.len(), 1);
            data
        })
    };
    let before = history();
    let now = AT + MINUTE_MS;
    outage::judge_for_test(&c, SHARE, Some(outage::OFFLINE), None, 0, AT + 1);
    c.execute(
        "INSERT INTO share_health_checks(share_id,checked_at,is_healthy,status,reason)
        VALUES(?1,?2,0,'unhealthy','probe_public_transport')",
        params![SHARE, now / 1000],
    )
    .unwrap();
    outage::evaluate(&c, SHARE, now).unwrap();
    assert_eq!(history(), before);
    assert_eq!(
        outage::current(&c, SHARE).unwrap(),
        Some((now, outage::ROUTER_ENTRY.into()))
    );
    assert_eq!(
        c.query_row(
            "SELECT ended_ms FROM share_daily_outages WHERE started_ms=?1 AND reason=?2",
            params![AT + 1, outage::OFFLINE],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        now
    );
}

#[test]
fn specific_share_limits_keep_the_same_outage_refund_and_seller_income() {
    let settled = |reason| {
        let (c, lot) = first_day(reason);
        let refund = total(&c, "SELECT refund_units FROM share_daily_settlements");
        pay(&c, &lot, UNLOCK).unwrap();
        assert_eq!(refund, FEE / 4);
        assert_eq!(wallet_of(&c, "seller").0, net(&lot, refund));
        (refund, wallet_of(&c, "ann").0, wallet_of(&c, "seller").0)
    };
    let before = settled("share_inactive");
    assert_eq!(settled("share_tokens_exhausted"), before);
    assert_eq!(settled("share_expired"), before);
}

#[test]
fn identical_buyer_refunds_only_platform_outages_restore_the_sellers_net() {
    for reason in outage::PLATFORM_REASONS
        .into_iter()
        .chain([outage::OFFLINE])
    {
        let (c, l) = first_day(reason);
        let platform = reason != outage::OFFLINE;
        assert_eq!(outage::is_platform(reason), platform);
        assert_eq!(
            outage::buyer_reason(reason),
            if platform { "platform" } else { "offline" }
        );
        assert_eq!(
            outage::uptime(&c, SHARE, START, END).unwrap(),
            Some(if platform { 1000 } else { 750 })
        );
        assert_eq!(
            outage::uptime_days(&c, SHARE, START, END).unwrap()[6],
            Some(if platform { 1000 } else { 750 })
        );
        assert_eq!(
            outage::seller_spans(&c, SHARE, START).unwrap().is_empty(),
            platform
        );
        let back = FEE / 4;
        let seller = if reason == outage::OFFLINE {
            net(&l, back)
        } else {
            net(&l, 0)
        };
        let cover = seller - net(&l, back);
        assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH + back);
        assert_eq!(
            total(&c, "SELECT refund_units FROM share_daily_settlements"),
            back
        );
        assert_eq!(
            total(&c, "SELECT commission_units FROM share_daily_settlements"),
            commission(FEE - back, l.commission_bps)
        );
        assert_eq!(
            total(&c, "SELECT count(*) FROM share_daily_covers"),
            i64::from(cover > 0)
        );
        let s = sub(&c, &l.sub).unwrap();
        let listing = || views::selling_detail(&c, &offer(&c, &s.offer).unwrap(), AT).unwrap();
        assert_eq!(listing()["escrowUnits"], units(seller));
        assert_eq!(listing()["coverUnits"], units(cover));
        let detail = |seller| views::detail(&c, &s, seller, AT).unwrap()["days"][0].clone();
        assert_eq!(detail(true)["coverUnits"], units(cover));
        assert!(detail(false).get("coverUnits").is_none());
        pay(&c, &l, UNLOCK - 1).unwrap();
        assert_eq!(wallet_of(&c, "seller").0, 0);
        pay(&c, &l, UNLOCK).unwrap();
        pay(&c, &l, UNLOCK + 1).unwrap();
        assert_eq!(wallet_of(&c, "seller").0, seller);
        assert_eq!(listing()["creditedUnits"], units(seller));
        assert_eq!(listing()["escrowUnits"], "0");
        assert_eq!(
            total(
                &c,
                "SELECT coalesce(sum(signed_units),0) FROM market_journal_postings WHERE account_kind='owner_loss'"
            ),
            cover
        );
        sound(&c);
    }
}

#[test]
fn daily_rounding_conserves_every_unit_at_all_commission_extremes() {
    for fee in [1, 2, 19, 101, FEE, day_fee(100_000, 1000)] {
        for bps in [0, 1, 1000, 3333, 9999, 10000] {
            for seller in 0..=12 {
                for down in seller..=12 {
                    for used in 0..=13 {
                        let back = refund(fee, 12, down, used, 12);
                        let seller_back = refund(fee, 12, seller, used, 12);
                        let cover = covers::amount(fee, bps, back, seller_back);
                        let cut = commission(fee - back, bps);
                        let earned = fee - seller_back - commission(fee - seller_back, bps);
                        assert!((0..=fee).contains(&cover));
                        assert_eq!(back + earned + cut - cover, fee);
                        if seller == down || used >= 12 {
                            assert_eq!(cover, 0);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn mixed_outages_share_an_unused_quota_cap_but_settle_each_expansion_separately() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, START);
    let q = orders::expansion_quote(&c, &ann, &id, 75, START).unwrap();
    orders::expand(&c, &ann, &id, &q.id, "grow-for-cover", None, START).unwrap();
    client(&c, true, START);
    down(&c, START, Some(START + 6 * HOUR_MS));
    outage(
        &c,
        SHARE,
        outage::ROUTER_GAP,
        START + 6 * HOUR_MS,
        START + 18 * HOUR_MS,
    );
    // 75% down, 40% unused, 25% down on the seller's side.
    used(&c, &id, day_of(START), 45, true);
    pass(&c, AT);
    let lots = lots(&c, &id);
    assert_eq!(lots.len(), 2);
    let mut expected = 0;
    for l in lots {
        let (back, cover, seconds): (i64, i64, i64) = c
            .query_row(
                "SELECT refund_units,cover_units,platform_down_seconds FROM share_daily_settlements
             JOIN share_daily_covers USING(lot_id,day) WHERE lot_id=?1",
                params![l.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((back, seconds), (l.fee() * 2 / 5, 43_200));
        assert_eq!(cover, net(&l, l.fee() / 4) - net(&l, back));
        expected += net(&l, l.fee() / 4);
        pay(&c, &l, UNLOCK).unwrap();
    }
    assert_eq!(wallet_of(&c, "seller").0, expected);
    sound(&c);
}

#[test]
fn whole_share_uses_service_time_and_overlapping_seconds_belong_to_the_seller() {
    let (c, _, id) = whole_share::rented();
    // The first day starts at 10 UTC. Only seven of the fourteen hours were down.
    outage(&c, "pro", outage::ROUTER_RESTART, START, T + 7 * HOUR_MS);
    pass(&c, AT);
    let l = lots(&c, &id).remove(0);
    assert_eq!(
        total(&c, "SELECT refund_units FROM share_daily_settlements"),
        l.fee() / 2
    );
    assert_eq!(
        total(&c, "SELECT cover_units FROM share_daily_covers"),
        net(&l, 0) - net(&l, l.fee() / 2)
    );
    pay(&c, &l, UNLOCK).unwrap();
    assert_eq!(wallet_of(&c, "seller").0, net(&l, 0));
    sound(&c);

    outage(&c, SHARE, outage::ROUTER_GAP, START, START + 6 * HOUR_MS);
    down(&c, START + 4 * HOUR_MS, Some(START + 8 * HOUR_MS));
    let spans = outage::spans(&c, SHARE, START).unwrap();
    assert_eq!(
        covers::platform_seconds(&c, SHARE, &spans, START, END).unwrap(),
        4 * 3600
    );
}

#[test]
fn full_refund_closes_the_lot_before_the_cover_and_a_crash_can_be_retried() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, START);
    outage(&c, SHARE, outage::ROUTER_GAP, START, END);
    used(&c, &id, day_of(START), 0, true);
    atomic(&c, |c| settle::stop(c, &sub(c, &id)?, "exit", END)).unwrap();
    pass(&c, AT);
    let l = lots(&c, &id).remove(0);
    assert_eq!(l.status, "closed");
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD);
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM share_daily_settlements WHERE payout='none'"
        ),
        PERIOD_DAYS
    );
    assert_eq!(total(&c, "SELECT count(*) FROM share_daily_covers"), 1);
    assert!(settle::unlocked(&c, UNLOCK - 1).unwrap().is_empty());
    assert_eq!(
        settle::unlocked(&c, UNLOCK).unwrap(),
        [(l.id.clone(), l.first_day)]
    );
    assert!(c.execute("DELETE FROM share_daily_covers", []).is_err());
    assert!(
        c.execute("UPDATE share_daily_covers SET cover_units=1", [])
            .is_err()
    );
    c.execute_batch(
        "CREATE TEMP TRIGGER crash BEFORE UPDATE ON share_daily_covers
        BEGIN SELECT RAISE(ABORT,'after journal, before status'); END;",
    )
    .unwrap();
    assert!(pay(&c, &l, UNLOCK).is_err());
    assert_eq!(wallet_of(&c, "seller").0, 0);
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM market_journal_transactions WHERE action='platform_cover'"
        ),
        0
    );
    c.execute_batch("DROP TRIGGER crash;").unwrap();
    pass(&c, UNLOCK);
    assert!(settle::unlocked(&c, UNLOCK).unwrap().is_empty());
    pay(&c, &l, UNLOCK + 1).unwrap();
    assert_eq!(wallet_of(&c, "seller").0, net(&l, 0));
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM market_journal_transactions WHERE action='platform_cover'"
        ),
        1
    );
    sound(&c);
}

#[test]
fn a_claim_holds_both_parts_then_voids_or_releases_the_cover() {
    for refund in [true, false] {
        let (c, l) = first_day(outage::ROUTER_GAP);
        let claim = atomic(&c, |c| {
            claims::open(c, &buyer("ann"), &l.sub, l.first_day, "slow", "", AT + 1)
        })
        .unwrap();
        assert_eq!(
            checked_holds(&c, "seller")[0]["heldUnits"],
            units(net(&l, 0))
        );
        atomic(&c, |c| {
            Share.respond(
                c,
                &claim,
                "seller",
                market_claims::Action::Decline,
                "service worked",
                AT + 2,
            )
        })
        .unwrap();
        assert!(settle::unlocked(&c, UNLOCK).unwrap().is_empty());
        pay(&c, &l, UNLOCK).unwrap();
        assert_eq!(wallet_of(&c, "seller").0, 0);
        sound(&c);
        atomic(&c, |c| {
            claims::resolve(
                c,
                "admin",
                &claim,
                refund,
                "checked",
                "declined",
                UNLOCK + 1,
            )
        })
        .unwrap();
        pay(&c, &l, UNLOCK + 2).unwrap();
        pay(&c, &l, UNLOCK + 3).unwrap();
        let state: String = c
            .query_row("SELECT status FROM share_daily_covers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, if refund { "void" } else { "credited" });
        assert_eq!(
            wallet_of(&c, "seller").0,
            if refund { 0 } else { net(&l, 0) }
        );
        assert_eq!(
            wallet_of(&c, "ann").0,
            1000 * USD - MONTH + if refund { FEE } else { FEE / 4 }
        );
        sound(&c);
    }
}

#[test]
fn a_midnight_restart_waits_for_classification_only_on_the_affected_day() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, START);
    let l = lots(&c, &id).remove(0);
    let midnight = END + DAY_MS;
    let start = midnight - 30_000;
    used(&c, &id, l.first_day + 1, 0, true);
    c.execute("UPDATE share_daily_policy SET outage_minutes=1", [])
        .unwrap();
    crate::market_provider_rank::tests::daily_listing(&c, "second-seller", "second");
    for share in [SHARE, "second"] {
        outage::judge_for_test(&c, share, None, None, 0, start - 10_000);
    }
    let mut tracker = restart::Tracker::new(start);
    tracker.before_evaluation(&c, start).unwrap();
    let now = midnight + MINUTE_MS;
    for share in [SHARE, "second"] {
        outage::judge_for_test(&c, share, Some(outage::OFFLINE), None, 0, start);
        outage::judge_for_test(&c, share, None, None, 0, now);
    }
    tracker.after_evaluation(&c, now).unwrap();
    let settle = |ts| atomic(&c, |c| settle::lot_days(c, &l.id, ts)).unwrap();
    settle(now);
    assert_eq!(
        total(&c, "SELECT max(day) FROM share_daily_settlements"),
        l.first_day
    );
    let finish = start + 5 * MINUTE_MS;
    assert_eq!(covers::known_until(&c, finish).unwrap(), finish);
    tracker.after_evaluation(&c, finish).unwrap();
    settle(finish);
    assert_eq!(
        total(&c, "SELECT platform_down_seconds FROM share_daily_covers"),
        30
    );
    assert_eq!(total(&c, "SELECT count(*) FROM share_daily_settlements"), 2);
    sound(&c);
}

#[test]
fn immediate_exit_uses_known_causes_and_loses_only_seller_downtime_and_future_days() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, START);
    let s = sub(&c, &id).unwrap();
    let l = lots(&c, &id).remove(0);
    let now = START + 12 * HOUR_MS;
    outage(&c, SHARE, outage::ROUTER_GAP, START, START + 6 * HOUR_MS);
    down(&c, START + 6 * HOUR_MS, Some(START + 9 * HOUR_MS));
    event(
        &c,
        ROUTER,
        ROUTER,
        "router_started",
        json!({"lastSeenMs":START}),
        now - 1,
    )
    .unwrap();
    let loss = settle::exit_cost(&c, &s, now).unwrap();
    assert_eq!(loss, PERIOD_DAYS * net(&l, 0) - net(&l, FEE / 4));
    atomic(&c, |c| settle::stop(c, &s, "exit", now)).unwrap();
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - FEE / 4);
    assert_eq!(total(&c, "SELECT count(*) FROM share_daily_covers"), 1);
    assert_eq!(
        total(&c, "SELECT cover_units FROM share_daily_covers"),
        net(&l, FEE / 4) - net(&l, 3 * FEE / 4)
    );
    pay(&c, &l, now + WEEK_MS).unwrap();
    assert_eq!(wallet_of(&c, "seller").0, net(&l, FEE / 4));
    sound(&c);
}

#[test]
fn the_audit_detects_an_orphan_a_wrong_amount_and_a_missing_journal() {
    let (c, l) = first_day(outage::ROUTER_GAP);
    pay(&c, &l, UNLOCK).unwrap();
    sound(&c);
    for (damage,code) in [
        ("DROP TRIGGER share_daily_cover_keep; DELETE FROM share_daily_covers;",
            "share_daily_orphan_journal"),
        ("DROP TRIGGER share_daily_cover_terms; DROP TRIGGER share_daily_cover_final;
          UPDATE share_daily_covers SET cover_units=cover_units-1;",
            "share_daily_mismatch"),
        ("DROP TRIGGER trg_market_journal_seals_no_delete;
          DROP TRIGGER trg_market_journal_postings_no_delete;
          DROP TRIGGER trg_market_journal_transactions_no_delete;
          DELETE FROM market_journal_seals WHERE journal_id IN (SELECT id FROM market_journal_transactions WHERE action='platform_cover');
          DELETE FROM market_journal_postings WHERE journal_id IN (SELECT id FROM market_journal_transactions WHERE action='platform_cover');
          DELETE FROM market_journal_transactions WHERE action='platform_cover';",
            "share_daily_mismatch"),
    ] {
        let tx=c.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        tx.execute_batch(damage).unwrap();
        crate::market_reconcile::audit_finance_tx(&tx,&time(UNLOCK+1).unwrap()).unwrap();
        assert!(exists(&tx,"SELECT EXISTS(SELECT 1 FROM market_finance_reconciliation_cases WHERE code=?1 AND status='open')",params![code]).unwrap());
        assert_eq!(lot_mismatched_tx(&tx,&l.id).unwrap(),code=="share_daily_mismatch");
        // Dropping the transaction restores both the evidence and its guards.
        drop(tx);
    }
}

#[test]
fn one_online_seller_recovers_in_forty_seconds_and_keeps_the_same_buyer_refund() {
    let run = |eligible: bool, seconds: i64| {
        let (c, offer) = market();
        let id = subscribed(&c, &buyer("ann"), &offer, 30, START);
        let start = T + HOUR_MS;
        let stop = start - 600_000;
        outage::judge_for_test(&c, SHARE, None, None, 0, stop);
        if eligible {
            c.execute("INSERT OR REPLACE INTO installation_notification_state
              (installation_id,last_heartbeat_at,created_at,updated_at) VALUES('client-a',?1,?1,?1)",
              params![time(stop-60_000).unwrap()]).unwrap();
        }
        let recovery = Recovery::load(&c, start).unwrap();
        let mut tracker = restart::Tracker::new(start);
        tracker.recovery = Some(std::sync::Arc::new(recovery));
        tracker.before_evaluation(&c, start).unwrap();
        outage(&c, SHARE, outage::OFFLINE, start, start + seconds * 1000);
        // A replacement worker reads the original eligibility, not current heartbeats.
        restart::Tracker::new(start + 1000)
            .after_evaluation(&c, start + 5 * MINUTE_MS)
            .unwrap();
        let reason: String = c
            .query_row(
                "SELECT reason FROM share_daily_outages WHERE started_ms=?1",
                params![start],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            reason,
            if eligible && seconds <= 90 {
                outage::ROUTER_RESTART
            } else {
                outage::OFFLINE
            }
        );
        used(&c, &id, day_of(START), 0, true);
        pass(&c, AT);
        let lot = lots(&c, &id).remove(0);
        let back = total(&c, "SELECT refund_units FROM share_daily_settlements");
        let cover = total(
            &c,
            "SELECT coalesce(sum(cover_units),0) FROM share_daily_covers",
        );
        pay(&c, &lot, UNLOCK).unwrap();
        assert_eq!(wallet_of(&c, "seller").0, net(&lot, back) + cover);
        assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH + back);
        sound(&c);
        (back, cover)
    };
    let (refund, cover) = run(true, 40);
    assert!(refund > 0 && cover > 0);
    assert_eq!(run(false, 40), (refund, 0));
    assert_eq!(run(true, 100).1, 0);
    assert!(run(true, 90).1 > 0);
}
