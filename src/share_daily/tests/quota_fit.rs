use super::*;

fn purchase(daily: i64) -> (Connection, String) {
    let (c, offer) = market();
    c.execute("UPDATE share_daily_offers SET min_daily_usd=15", [])
        .unwrap();
    let id = subscribed(&c, &buyer("ann"), &offer, daily, T);
    (c, id)
}

fn card(c: &Connection, days: i64) -> Value {
    views::mine(c, &buyer("ann"), T + days * DAY_MS).unwrap()["items"][0].take()
}

#[test]
fn counts_only_finished_paid_days_and_keeps_the_peak_on_interrupted_days() {
    let (c, id) = purchase(30);
    let day = day_of(T);
    let start = (day + 1) * DAY_MS;
    down(&c, start, Some(start + 2 * HOUR_MS));
    used(&c, &id, day + 7, 12, true);
    assert!(card(&c, 6)["recentUsage"].is_null());
    assert_eq!(
        card(&c, 7)["fit"],
        json!({"days":7,"peakPicos":"0","unused":true})
    );
    let at = (day + 7) * DAY_MS;
    down(&c, at, Some(at + HOUR_MS));
    down(&c, at + 2 * HOUR_MS, Some(at + 3 * HOUR_MS + 1));
    let s = card(&c, 8);
    assert_eq!(
        s["fit"],
        json!({"days":7,"peakPicos":quota_picos(12).to_string(),
        "dailyUsd":15,"savingUnits":units(MONTH / 2),"unused":false})
    );
    assert_eq!(
        s["recentUsage"]["usedPicos"],
        json!([quota_picos(12).to_string()])
    );
    down(&c, start + DAY_MS, Some(start + DAY_MS + 3 * HOUR_MS));
    assert!(card(&c, 8)["fit"].is_null());
}

#[test]
fn exact_peak_and_both_minimums_constrain_a_submittable_next_period() {
    let (c, id) = purchase(30);
    let peak = quota_picos(25) / 2;
    for (i, (amount, daily)) in [(peak, 15), (peak + 1, 20), (quota_picos(2185) / 100, 0)]
        .into_iter()
        .enumerate()
    {
        snapshot(&c, &id, amount, T, i as u64 + 1);
        assert_eq!(card(&c, 7)["fit"]["dailyUsd"].as_i64().unwrap_or(0), daily);
    }
    snapshot(&c, &id, quota_picos(1), T, 4);
    c.execute("UPDATE share_daily_offers SET min_daily_usd=20", [])
        .unwrap();
    let s = card(&c, 7);
    assert_eq!(s["fit"]["dailyUsd"], 20);
    orders::set_next(
        &c,
        &buyer("ann"),
        &id,
        20,
        None,
        s["revision"].as_i64().unwrap(),
        T + 7 * DAY_MS,
    )
    .unwrap();
    assert!(card(&c, 7)["fit"].is_null());
    c.execute("UPDATE share_daily_offers SET min_daily_usd=15", [])
        .unwrap();
    assert_eq!(
        card(&c, 7)["fit"]["savingUnits"],
        units(day_fee(5, 50) * PERIOD_DAYS)
    );
    c.execute("UPDATE share_daily_subscriptions SET period_min_usd=20", [])
        .unwrap();
    assert!(card(&c, 7)["fit"].is_null());
}

#[test]
fn historical_quota_and_overflow_veto_even_after_growing_or_revoking_the_key() {
    let (c, id) = purchase(30);
    let day = day_of(T);
    used(&c, &id, day, 27, true);
    let at = T + DAY_MS;
    alive(&c, at);
    let who = buyer("ann");
    let quote = orders::expansion_quote(&c, &who, &id, 60, at).unwrap();
    orders::expand(&c, &who, &id, &quote.id, "expand-for-fit", None, at).unwrap();
    client(&c, true, at);
    assert_eq!(card(&c, 7)["currentDailyUsd"], 60);
    assert!(card(&c, 7)["fit"].is_null());
    used(&c, &id, day + 1, 28, true);
    pass(&c, T + 30 * DAY_MS);
    assert!(card(&c, 30)["fit"].is_null());
    assert_eq!(card(&c, 31)["fit"]["dailyUsd"], 35);
    c.execute(
        "INSERT INTO token_market_audit(actor,action,subject,details_json,created_ms)
        VALUES ('ann','share_daily_overflow','old',json_object('subscriptionId',?1),?2)",
        params![id, T],
    )
    .unwrap();
    c.execute("INSERT INTO token_market_daily VALUES('key','old','','model',?1,?1,1,1,0,0,0,NULL,0,1,0,1,0,1,0,0)",
        params![day+2]).unwrap();
    assert!(card(&c, 31)["fit"].is_null());
    assert_eq!(card(&c, 33)["fit"]["unused"], true);
}

#[test]
fn one_dollar_floor_and_confirmed_locked_price_use_the_planned_quota() {
    let (c, id) = purchase(30);
    used(&c, &id, day_of(T), 12, true);
    c.execute("UPDATE share_daily_subscriptions SET next_daily_usd=20", [])
        .unwrap();
    for (rate, enough) in [(6, false), (7, true)] {
        c.execute("UPDATE share_daily_offers SET rate_milli=?1", params![rate])
            .unwrap();
        assert_eq!(card(&c, 7)["fit"].is_object(), enough);
    }
    c.execute(
        "UPDATE share_daily_subscriptions SET renewal_rate_milli=60",
        [],
    )
    .unwrap();
    assert!(card(&c, 7)["fit"].is_null());
    c.execute(
        "UPDATE share_daily_subscriptions SET renewal_confirmed=1",
        [],
    )
    .unwrap();
    assert_eq!(card(&c, 7)["fit"]["savingUnits"], units(9 * USD));
    for change in ["next_daily_usd=0", "next_daily_usd=NULL,seller_declined=1"] {
        c.execute(
            &format!("UPDATE share_daily_subscriptions SET {change}"),
            [],
        )
        .unwrap();
        let s = card(&c, 7);
        assert!(s["fit"].is_null());
        assert_eq!(s["recentUsage"]["days"], 7);
    }
}

#[test]
fn the_one_price_notice_freezes_the_card_fit_and_retires_it_after_a_change() {
    let (c, id) = purchase(30);
    let kind = "share_daily_renewal";
    let at = (day_of(T) + PERIOD_DAYS) * DAY_MS - renewal::LOCK_MS;
    used(&c, &id, day_of(T), 12, true);
    renewal::lock_price(&c, &id, at).unwrap();
    renewal::lock_price(&c, &id, at + 1).unwrap();
    assert_eq!(note_count(&c, "ann", kind), 1);
    let raw: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox
        WHERE recipient_user_id='ann' AND event_kind=?1",
            params![kind],
            |r| r.get(0),
        )
        .unwrap();
    let p: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(p["fit"], card(&c, 27)["fit"]);
    assert_eq!(p["fit"]["dailyUsd"], 15);
    assert!(renewal_plan::current_tx(&c, "ann", kind, &p, at).unwrap());
    for daily in [15, 0] {
        let revision = sub(&c, &id).unwrap().revision;
        orders::set_next(&c, &buyer("ann"), &id, daily, None, revision, at + 2).unwrap();
        assert!(!renewal_plan::current_tx(&c, "ann", kind, &p, at + 3).unwrap());
        let mut feed = p.clone();
        renewal_plan::filter_fit_tx(&c, "ann", &mut feed).unwrap();
        let copy = crate::market_notifications::localized_copy(kind, &feed).unwrap();
        assert!(feed["fit"].is_null() && !copy.zh.contains("下期省"));
        let s = card(&c, 27);
        assert!(s["fit"].is_null());
        let expected = day_fee(daily, 50) * PERIOD_DAYS;
        assert_eq!(s["renewal"]["amountUnits"], units(expected));
        let plan = renewal_plan::next_month(&c, "ann", at).unwrap();
        assert_eq!(plan.get(&id).map_or(0, |d| d.amount), expected);
    }
}
