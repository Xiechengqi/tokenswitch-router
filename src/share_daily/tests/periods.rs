use super::*;

const START: i64 = T / DAY_MS * DAY_MS;
const END: i64 = START + WEEK_MS;
const FEE: i64 = MONTH / 30;
const WEEK: i64 = FEE * 7;

pub(super) fn weekly(c: &Connection, name: &str, offer: &str, daily: i64) -> String {
    alive(c, START);
    let who = buyer(name);
    let q = orders::quote(c, &who, offer, daily, 7, false, START).unwrap();
    let price = day_fee(daily, TERMS.rate_milli) * 7;
    assert_eq!((q.days, q.amount_units), (7, units(price)));
    let id = atomic(c, |c| orders::purchase(c, &who, &q.id, "first-week", START)).unwrap();
    assert_eq!(wallet_of(c, name).1, price);
    client(c, true, START);
    assert_eq!(wallet_of(c, name).1, 0);
    id
}

fn disable(c: &Connection, id: &str, ts: i64) {
    let o = offer(c, id).unwrap();
    offers::update(
        c,
        "seller",
        id,
        &offers::Terms {
            allow_seven_days: Some(false),
            ..TERMS
        },
        o.revision,
        ts,
    )
    .unwrap();
}

#[test]
fn weekly_settles_at_the_same_daily_rate_and_renews_at_midnight() {
    let (c, offer) = market();
    let id = weekly(&c, "ann", &offer, 30);
    subscribed(&c, &buyer("bob"), &offer, 30, START);
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - WEEK);
    assert_eq!(wallet_of(&c, "bob").0, 1000 * USD - MONTH);
    let s = sub(&c, &id).unwrap();
    assert!(s.in_period(END - 1) && !s.in_period(END));
    assert_eq!(
        concurrency::remaining(&c, &s.entitlement, T).unwrap(),
        Some((END - T) as u64)
    );
    pass(&c, END - renewal::LOCK_MS - 1);
    assert_eq!(sub(&c, &id).unwrap().renewal_rate, None);
    pass(&c, END - renewal::LOCK_MS);
    assert_eq!(sub(&c, &id).unwrap().renewal_rate, Some(50));
    pass(&c, END - 1);
    assert_eq!(sub(&c, &id).unwrap().seq, 1);
    assert_eq!(
        total(
            &c,
            "SELECT count(DISTINCT fee_units) FROM share_daily_settlements"
        ),
        1
    );
    assert_eq!(
        total(&c, "SELECT min(fee_units) FROM share_daily_settlements"),
        FEE
    );
    pass(&c, END);
    let s = sub(&c, &id).unwrap();
    assert_eq!(
        (s.seq, s.days, s.next_days, renewal::end_ms(&s)),
        (2, 7, 7, END + WEEK_MS)
    );
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - 2 * WEEK);
    assert_eq!(wallet_of(&c, "bob").0, 1000 * USD - MONTH);
    sound(&c);
}

#[test]
fn change_quota_and_term_together_then_change_back_after_lock() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = weekly(&c, "ann", &offer, 60);
    pause_rentals(&c);
    let s = sub(&c, &id).unwrap();
    orders::set_next(&c, &ann, &id, 30, Some(30), s.revision, T).unwrap();
    let view = views::mine(&c, &ann, T).unwrap();
    let card = &view["items"][0];
    assert_eq!(card["periodDays"], 7);
    assert_eq!(card["nextPeriodDays"], 30);
    assert_eq!(card["renewal"]["amountUnits"], units(MONTH));
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - 2 * WEEK);
    pass(&c, END);
    client(&c, true, END);
    let end = END + 30 * DAY_MS;
    let lock = end - renewal::LOCK_MS;
    pass(&c, lock);
    let s = sub(&c, &id).unwrap();
    assert_eq!((s.days, s.current, renewal::end_ms(&s)), (30, 30, end));
    orders::set_next(&c, &ann, &id, 30, Some(7), s.revision, lock + 1).unwrap();
    c.execute("UPDATE share_daily_offers SET rate_milli=80", [])
        .unwrap();
    pass(&c, end);
    let s = sub(&c, &id).unwrap();
    assert_eq!((s.seq, s.days, s.locked_rate), (3, 7, Some(50)));
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - 3 * WEEK - MONTH);
    sound(&c);
}

#[test]
fn weekly_opt_out_rejects_new_and_stale_quotes_but_honors_reserved_start() {
    let (c, offer) = market();
    let bob = buyer("bob");
    assert_eq!(
        code(orders::quote(&c, &bob, &offer, 30, 14, false, T)),
        "DAILY_PERIOD_INVALID"
    );
    let q = orders::quote(&c, &buyer("ann"), &offer, 30, 7, true, T).unwrap();
    let id = orders::purchase(&c, &buyer("ann"), &q.id, "scheduled", T).unwrap();
    let stale = orders::quote(&c, &bob, &offer, 30, 7, false, T).unwrap();
    disable(&c, &offer, T + 1);
    let shop = views::catalog(&c, None, 30, None, T + 2).unwrap();
    assert_eq!(shop["items"][0]["allowSevenDays"], false);
    assert_eq!(
        code(orders::quote(&c, &bob, &offer, 30, 7, false, T + 2)),
        "DAILY_PERIOD_INVALID"
    );
    assert_eq!(
        code(orders::purchase(&c, &bob, &stale.id, "stale-quote", T + 2)),
        "DAILY_QUOTE_STALE"
    );
    assert_eq!(wallet_of(&c, "bob"), (1000 * USD, 0));
    pass(&c, START + DAY_MS);
    client(&c, true, START + DAY_MS);
    let s = sub(&c, &id).unwrap();
    assert_eq!((s.days, renewal::end_ms(&s)), (7, END + DAY_MS));
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - WEEK, 0));
    sound(&c);
}

#[test]
fn seller_can_stop_weekly_even_after_lock_but_cannot_authorize_a_larger_debit() {
    for accept in [false, true] {
        let (c, offer) = market();
        let ann = buyer("ann");
        let id = weekly(&c, "ann", &offer, 30);
        let lock = END - renewal::LOCK_MS;
        pass(&c, lock);
        let old = sub(&c, &id).unwrap();
        disable(&c, &offer, lock + 1);
        pass(&c, lock + 2);
        assert_eq!(note_count(&c, "ann", "share_daily_renewal"), 2);
        let card = &views::mine(&c, &ann, lock + 2).unwrap()["items"][0];
        assert_eq!(card["periodDays"], 7);
        assert_eq!(card["renewal"]["termChanged"], true);
        assert_eq!(card["renewal"]["needsConfirmation"], true);
        let todo = || crate::market_todos::find(&c, "ann", false, lock + 3, "daily_confirm");
        assert_eq!(todo()["amountUnits"], units(MONTH));
        assert_eq!(card["renewal"]["amountUnits"], units(MONTH));
        assert!(
            renewal_plan::next_month(&c, "ann", lock + 2)
                .unwrap()
                .charges
                .is_empty()
        );
        let s = sub(&c, &id).unwrap();
        for stale in [None, Some((7, s.revision)), Some((30, old.revision))] {
            assert_eq!(
                code(orders::confirm_renewal(
                    &c,
                    &ann,
                    &id,
                    50,
                    &[],
                    stale,
                    lock + 3
                )),
                "DAILY_REVISION_CHANGED"
            );
        }
        if accept {
            orders::confirm_renewal(&c, &ann, &id, 50, &[], Some((30, s.revision)), lock + 3)
                .unwrap();
            assert!(todo().is_null());
        }
        pass(&c, END);
        let s = sub(&c, &id).unwrap();
        if accept {
            assert_eq!((s.seq, s.days, s.next_days), (2, 30, 30));
            assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - WEEK - MONTH);
        } else {
            assert_eq!(s.end_reason.as_deref(), Some("price_not_confirmed"));
            assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - WEEK);
        }
        sound(&c);
    }
}

#[test]
fn forecast_lists_each_week_but_the_card_only_uses_the_first_gap() {
    let (c, offer) = market();
    user(&c, "cat", T);
    fund(&c, "cat", 32);
    let id = weekly(&c, "cat", &offer, 30);
    for (now, n) in [(T, 4), (END - DAY_MS, 5)] {
        let plan = renewal_plan::next_month(&c, "cat", now).unwrap();
        assert_eq!(plan.charges.len(), n);
        for (i, d) in plan.charges.iter().enumerate() {
            assert_eq!(d.at.timestamp_millis(), END + i as i64 * WEEK_MS);
            assert_eq!(d.amount, WEEK);
            assert_eq!(d.remaining, 32 * USD - (i as i64 + 2) * WEEK);
        }
        assert_eq!(plan.get(&id).unwrap().shortfall(), 0);
        assert_eq!(plan.totals()["totalUnits"], units(n as i64 * WEEK));
        assert_eq!(plan.totals()["firstShortfallMs"], END + 2 * WEEK_MS);
    }
    pass(&c, END - DAY_MS);
    assert_eq!(note_count(&c, "cat", "share_daily_renewal_short"), 0);
}

#[test]
fn a_new_term_releases_the_paused_retry_before_charging_again() {
    let (c, offer) = market();
    user(&c, "cat", T);
    fund(&c, "cat", 11);
    let cat = buyer("cat");
    let id = weekly(&c, "cat", &offer, 30);
    pause_rentals(&c);
    pass(&c, END - DAY_MS);
    assert_eq!(note_count(&c, "cat", "share_daily_renewal_short"), 1);
    pass(&c, END);
    client(&c, true, END);
    fund(&c, "cat", 60);
    pass(&c, END + HOUR_MS);
    assert_eq!(wallet_of(&c, "cat").1, WEEK);
    let s = sub(&c, &id).unwrap();
    orders::set_next(&c, &cat, &id, 30, Some(30), s.revision, END + HOUR_MS + 1).unwrap();
    assert_eq!(wallet_of(&c, "cat"), (71 * USD - WEEK, 0));
    pass(&c, END + 2 * HOUR_MS);
    assert_eq!(wallet_of(&c, "cat").1, MONTH);
    client(&c, true, END + 2 * HOUR_MS);
    assert_eq!(wallet_of(&c, "cat"), (71 * USD - WEEK - MONTH, 0));
    assert_eq!(sub(&c, &id).unwrap().days, 30);
    sound(&c);
}

#[test]
fn weekly_outage_claim_and_expansion_use_only_the_actual_days() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = weekly(&c, "ann", &offer, 30);
    down(&c, START, Some(START + 6 * HOUR_MS));
    used(&c, &id, day_of(T), 0, true);
    let at = START + 2 * DAY_MS + HOUR_MS;
    pass(&c, at);
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - WEEK + FEE / 4);
    let claim = atomic(&c, |c| {
        claims::open(c, &ann, &id, day_of(T), "unavailable", "", at)
    })
    .unwrap();
    atomic(&c, |c| {
        Share.respond(
            c,
            &claim,
            "seller",
            market_claims::Action::Refund,
            "",
            at + 1,
        )
    })
    .unwrap();
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - WEEK + FEE);
    let q = orders::expansion_quote(&c, &ann, &id, 60, at + 2).unwrap();
    assert_eq!((q.days, q.amount_units), (5, units(FEE * 5)));
    atomic(&c, |c| {
        orders::expand(c, &ann, &id, &q.id, "grow-week", Some(30), at + 3)
    })
    .unwrap();
    client(&c, true, at + 4);
    let s = sub(&c, &id).unwrap();
    assert_eq!((s.days, s.next_days, s.next()), (7, 30, 60));
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - WEEK - 4 * FEE);
    sound(&c);
}

#[test]
fn free_exit_and_switch_default_to_the_old_week() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = weekly(&c, "ann", &offer, 30);
    down(&c, START, None);
    let at = START + 2 * DAY_MS;
    let better = another(&c, at);
    let q = switch::quote(&c, &ann, &id, &better, 30, None, at).unwrap();
    assert_eq!(q.quote.days, 7);
    assert_eq!(q.refund_units, units(FEE * 5));
    let monthly = switch::quote(&c, &ann, &id, &better, 30, Some(30), at).unwrap();
    assert_eq!(monthly.quote.amount_units, units(36 * USD));
    let new = atomic(&c, |c| {
        switch::order(c, &ann, &id, &q.quote.id, "switch-week", at)
    })
    .unwrap();
    client(&c, true, at);
    assert_eq!(sub(&c, &new).unwrap().days, 7);
    assert_eq!(
        wallet_of(&c, "ann").0,
        1000 * USD - 2 * FEE - 7 * day_fee(30, 40)
    );
    sound(&c);
}
