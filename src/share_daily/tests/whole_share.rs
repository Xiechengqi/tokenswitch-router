//! One buyer rents the whole account behind a Share.
use super::*;

pub(super) const PRICE: offers::Terms = offers::Terms {
    total_daily_usd: whole::NOMINAL_USD,
    min_daily_usd: whole::NOMINAL_USD,
    // $1.50 a day.
    rate_milli: 150,
    allow_seven_days: None,
    allow_web_search: None,
    trial_enabled: false,
    whole: true,
};
const COST: i64 = 45 * USD;
const PRO: &str = "ChatGPT Pro 20x";

/// `pro` and `twin` run on one account; `share-a` is somebody else's.
fn account() -> (Connection, String) {
    let (c, _) = market();
    delivered(&c, "pro", PRO, T);
    delivered(&c, "twin", PRO, T);
    c.execute(
        "UPDATE shares SET capacity_pool_id='account' WHERE share_id IN ('pro','twin')",
        [],
    )
    .unwrap();
    let offer = atomic(&c, |c| offers::create(c, &seller(), "pro", &PRICE, T)).unwrap();
    (c, offer)
}

pub(super) fn rented() -> (Connection, String, String) {
    let (c, offer) = account();
    let id = subscribed(&c, &buyer("ann"), &offer, 10, T);
    (c, offer, id)
}

fn dollars(usd: f64) -> String {
    ((usd * 1_000_000.0) as i128 * 1_000_000).to_string()
}

fn report(c: &Connection, id: &str, own: f64, windows: Vec<whole::Window>, ts: i64) -> Value {
    let s = sub(c, id).unwrap();
    whole::self_use(
        c,
        "client-a",
        &whole::SelfUse {
            share_id: s.share,
            entitlement_id: s.entitlement,
            day: day_of(ts),
            self_picos: dollars(own),
            self_requests: 3,
            renter_picos: dollars(70.0),
            renter_requests: 12,
            windows,
        },
        ts,
    )
    .unwrap()
}

fn notes(c: &Connection, user: &str, kind: &str) -> i64 {
    c.query_row(
        "SELECT COUNT(*) FROM market_notification_outbox WHERE recipient_user_id=?1 AND event_kind=?2",
        params![user, kind],
        |r| r.get(0),
    )
    .unwrap()
}

fn seen(c: &Connection, id: &str, ts: i64) -> Value {
    views::detail(c, &sub(c, id).unwrap(), false, ts).unwrap()
}

#[test]
fn one_buyer_gets_everything_for_a_fixed_price() {
    let (c, offer) = account();
    let detail = views::selling_detail(&c, &super::offer(&c, &offer).unwrap(), T).unwrap();
    assert_eq!(detail.get("load"), Some(&Value::Null));
    let shop = views::catalog(&c, None, 200, None, T).unwrap();
    let item = shop["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == json!(offer))
        .unwrap();
    // Whatever amount was asked for, this one has a single price.
    assert_eq!(item["whole"], true);
    assert_eq!(item["blockedReason"], Value::Null);
    assert_eq!(item["monthlyUnits"], units(COST));
    assert_eq!(item["maxParallel"], 8, "the Share's own limit");
    assert_eq!(item["trial"], false);

    let id = buy(&c, &buyer("ann"), &offer, 10, T).unwrap();
    assert_eq!(client(&c, true, T), ["upsert unlimited"]);
    assert_eq!(status(&c, &id), "active");
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - COST, 0));
    assert_eq!(
        views::mine(&c, &buyer("ann"), T).unwrap()["renewalSummary"]["totalUnits"],
        units(COST)
    );
    let view = seen(&c, &id, T);
    assert_eq!(view["parallelLimit"], 8);
    assert_eq!(view["expansion"], Value::Null);
    assert_eq!(
        code(buy(&c, &buyer("bob"), &offer, 10, T)),
        "DAILY_CAPACITY_CHANGED"
    );
    assert_eq!(
        code(atomic(&c, |c| orders::trial(c, &buyer("bob"), &offer, T))),
        "DAILY_TRIAL_OFF"
    );
    // A month later it renews like any other subscription.
    for day in 1..=30 {
        pass(&c, (day_of(T) + day) * DAY_MS + HOUR_MS);
    }
    assert_eq!(sub(&c, &id).unwrap().seq, 2);
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - 2 * COST);
    assert_eq!(records::history(&c, T + 30 * DAY_MS)["deliveredDays"], 30);
    sound(&c);
}

#[test]
fn only_a_whole_price_is_accepted_and_the_mode_stays() {
    let (c, offer) = account();
    assert_eq!(
        code(orders::quote(
            &c,
            &buyer("ann"),
            &offer,
            whole::NOMINAL_USD,
            7,
            false,
            T
        )),
        "DAILY_PERIOD_INVALID"
    );
    for wrong in [
        offers::Terms {
            total_daily_usd: 15,
            ..PRICE
        },
        offers::Terms {
            trial_enabled: true,
            ..PRICE
        },
        offers::Terms {
            rate_milli: 0,
            ..PRICE
        },
        offers::Terms {
            rate_milli: 1001,
            ..PRICE
        },
    ] {
        assert_eq!(
            code(offers::update(&c, "seller", &offer, &wrong, 1, T)),
            "DAILY_TERMS_INVALID"
        );
    }
    assert_eq!(
        code(offers::update(&c, "seller", &offer, &TERMS, 1, T)),
        "DAILY_MODE_FIXED"
    );
    let mut input = group();
    input.terms = PRICE;
    assert_eq!(
        code(pools::create(&c, &seller(), &input, T)),
        "DAILY_POOL_TERMS_INVALID"
    );
}

#[test]
fn the_account_has_no_second_use_while_it_is_rented_out() {
    let (c, offer, id) = rented();
    let blocked =
        |share: &str, whole: bool| offers::obstacle(&c, share, "client-a", None, whole).unwrap();
    assert_eq!(blocked("twin", false), Some("account_rented"));
    assert_eq!(blocked("twin", true), Some("account_rented"));
    assert!(
        occupies_share_tx(&c, "twin").unwrap(),
        "seats and Token Market"
    );
    // `share-a` has another account and sells on.
    assert_eq!(blocked(SHARE, false), None);
    let refused = |share: &str, who: &str| {
        whole::refused_tx(&c, share, &format!("{who}@example.org")).unwrap()
    };
    assert!(!refused("pro", "ann") && !refused("pro", "seller") && !refused("twin", "seller"));
    assert!(refused("pro", "bob") && refused("twin", "bob"));
    assert!(refused("twin", "ann"), "the renter uses the rented Share");
    assert!(!refused(SHARE, "bob"));
    // Pausing the listing does not lock its own seller out of resuming it.
    offers::set_status(&c, "seller", &offer, "paused", T).unwrap();
    offers::set_status(&c, "seller", &offer, "active", T).unwrap();
    // It is over once the access is gone.
    offers::set_status(&c, "seller", &offer, "closed", T).unwrap();
    assert_eq!(blocked("twin", false), Some("account_rented"));
    atomic(&c, |c| {
        settle::stop(c, &sub(c, &id).unwrap(), "share_deleted", T)
    })
    .unwrap();
    client(&c, true, T);
    assert_eq!(blocked("twin", false), None);
    assert!(!refused("twin", "bob"));
    sound(&c);
}

#[test]
fn an_account_in_use_cannot_be_rented_out_as_a_whole() {
    let (c, offer) = account();
    offers::set_status(&c, "seller", &offer, "closed", T).unwrap();
    let quota = atomic(&c, |c| offers::create(c, &seller(), "twin", &TERMS, T)).unwrap();
    let error = atomic(&c, |c| offers::create(c, &seller(), "pro", &PRICE, T)).unwrap_err();
    assert_eq!(error.code(), Some("DAILY_SHARE_NOT_SELLABLE"));
    offers::set_status(&c, "seller", &quota, "closed", T).unwrap();
    // An older Client cannot say what else runs on the account.
    usage::supported_tx(&c, "client-a", false, None, T).unwrap();
    assert_eq!(
        offers::obstacle(&c, "pro", "client-a", None, true).unwrap(),
        Some("client_upgrade_required")
    );
    assert_eq!(
        offers::obstacle(&c, "pro", "client-a", None, false).unwrap(),
        None
    );
}

#[test]
fn the_whole_share_renter_is_notified_of_a_real_outage() {
    let (c, _, _) = rented();
    assert!(whole::limit_reached(&c, "pro", "quota_blocked", T).unwrap());
    pass(&c, T);
    assert_eq!(notes(&c, "ann", "share_daily_down"), 0);
    outage::judge_for_test(&c, "pro", Some("requests_failing"), None, 0, T + 1);
    pass(&c, T + 1 + 10 * MINUTE_MS);
    for user in ["seller", "ann"] {
        assert_eq!(notes(&c, user, "share_daily_down"), 1);
    }
}

#[test]
fn spent_credits_open_a_whole_rental_outage_without_a_full_official_window() {
    let (c, _, id) = rented();
    let apps = crate::account_credits::spent(T);
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1 WHERE share_id='pro'",
        params![serde_json::to_string(&apps).unwrap()],
    )
    .unwrap();
    outage::evaluate(&c, "pro", T + 1).unwrap();
    assert_eq!(
        outage::current(&c, "pro").unwrap().unwrap().1,
        "quota_blocked"
    );

    let window = whole::Window {
        name: "seven_day".into(),
        used_milli: 1000,
        resets_at_ms: Some(T + DAY_MS),
    };
    report(&c, &id, 0.0, vec![window], T + 2);
    outage::evaluate(&c, "pro", T + 2).unwrap();
    assert!(outage::current(&c, "pro").unwrap().is_none());
}

#[test]
fn a_client_quota_block_still_exempts_a_whole_rental_without_window_data() {
    let (c, _, _) = rented();
    let apps = json!({"codex":{"app":"codex","kind":"official","quotaBlocked":true}});
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1 WHERE share_id='pro'",
        params![apps.to_string()],
    )
    .unwrap();
    outage::evaluate(&c, "pro", T + 1).unwrap();
    assert!(outage::current(&c, "pro").unwrap().is_none());
}

#[test]
fn only_lost_time_is_refunded_and_the_providers_limit_is_not_lost_time() {
    let (c, _, id) = rented();
    let day = day_of(T) + 1;
    pass(&c, day * DAY_MS + HOUR_MS);
    // Six hours down on a full day are a quarter of $1.50, whatever was used.
    c.execute(
        "INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason) VALUES('pro',?1,?2,'test')",
        params![day * DAY_MS + 6 * HOUR_MS, day * DAY_MS + 12 * HOUR_MS],
    )
    .unwrap();
    pass(&c, (day + 1) * DAY_MS + HOUR_MS);
    let refund = total(
        &c,
        &format!("SELECT refund_units FROM share_daily_settlements WHERE day={day}"),
    );
    assert_eq!(refund, 150 * USD / 100 / 4);
    sound(&c);
    let ts = (day + 1) * DAY_MS + 2 * HOUR_MS;
    let limit = |reason: &str| whole::limit_reached(&c, "pro", reason, ts).unwrap();
    assert!(limit("quota_blocked"));
    assert!(!limit("model_unavailable") && !limit("share_offline"));
    let window = whole::Window {
        name: "seven_day".into(),
        used_milli: 1000,
        resets_at_ms: Some(ts + DAY_MS),
    };
    report(&c, &id, 0.0, vec![window], ts);
    assert!(
        limit("model_unavailable"),
        "probes fail as well when nothing is left"
    );
    assert!(!whole::limit_reached(&c, SHARE, "quota_blocked", ts).unwrap());
}

#[test]
fn the_seller_may_check_the_account_but_not_work_with_it() {
    let (c, offer, id) = rented();
    let down = |from: i64, to: i64| {
        c.execute(
            "INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason) VALUES('pro',?1,?2,'test')",
            params![from, to],
        )
        .unwrap();
    };
    // Trouble before the rental, or a short drop, excuses nothing.
    down(T - 5 * HOUR_MS, T - 1);
    down(T + HOUR_MS / 2, T + HOUR_MS / 2 + 20_000);
    assert_eq!(
        report(&c, &id, 0.8, vec![], T + HOUR_MS)["countedPicos"],
        dollars(0.8)
    );
    let today = &seen(&c, &id, T + HOUR_MS)["account"]["today"];
    assert_eq!(today["selfPicos"], dollars(0.8));
    assert_eq!(today["renterPicos"], dollars(70.0));
    // What was needed to repair an outage does not count.
    down(T + 2 * HOUR_MS, T + 3 * HOUR_MS);
    assert_eq!(
        report(&c, &id, 6.8, vec![], T + 3 * HOUR_MS)["countedPicos"],
        dollars(0.8)
    );
    report(&c, &id, 10.2, vec![], T + 4 * HOUR_MS);
    report(&c, &id, 10.4, vec![], T + 5 * HOUR_MS);
    assert_eq!(notes(&c, "seller", "share_daily_self_use"), 1);
    let leave = |c: &Connection, ts: i64| atomic(c, |c| settle::exit(c, &buyer("ann"), &id, ts));
    assert_eq!(code(leave(&c, T + 5 * HOUR_MS)), "DAILY_EXIT_NOT_ALLOWED");
    // $5.10: over the allowance.
    report(&c, &id, 11.1, vec![], T + 6 * HOUR_MS);
    report(&c, &id, 19.0, vec![], T + 7 * HOUR_MS);
    assert_eq!(notes(&c, "seller", "share_daily_private_use"), 1);
    pass(&c, T + 7 * HOUR_MS);
    pass(&c, T + 8 * HOUR_MS);
    assert_eq!(notes(&c, "ann", "share_daily_exit_available"), 1);
    assert_eq!(
        seen(&c, &id, T + 8 * HOUR_MS)["exit"]["reason"],
        "private_use"
    );
    let shop = views::catalog(&c, None, 200, None, T + 8 * HOUR_MS).unwrap();
    let item = shop["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == json!(offer))
        .unwrap()
        .clone();
    assert_eq!(item["privateDays"], 1, "everyone sees it");
    leave(&c, T + 8 * HOUR_MS).unwrap();
    client(&c, true, T + 8 * HOUR_MS);
    assert_eq!(
        selling::exit_event(&c, &id),
        json!({"at":T + 8 * HOUR_MS, "cause":"private_use"})
    );
    let detail =
        views::selling_detail(&c, &super::offer(&c, &offer).unwrap(), T + 8 * HOUR_MS).unwrap();
    let left = &detail["departed"][0];
    assert_eq!(left["cause"], "private_use");
    assert_eq!(left["whole"], true);
    assert_eq!(left.get("dailyUsd"), Some(&Value::Null));
    // The 29 other days come back, and of today's 8 hours what it was down.
    let lost = HOUR_MS + 20_000;
    let refund = i128::from(COST / 30) * i128::from(lost) / i128::from(8 * HOUR_MS);
    assert_eq!(
        wallet_of(&c, "ann").0,
        1000 * USD - COST / 30 + i64::try_from(refund).unwrap()
    );
    sound(&c);
    // A stranger's Client, a finished rental or an old day change nothing.
    assert_eq!(report(&c, &id, 1.0, vec![], T + 9 * HOUR_MS)["ok"], false);
}

#[test]
fn use_outside_the_client_counts_only_after_an_administrator_agrees() {
    let (c, _, id) = rented();
    let reading = |used: i64, metered: i64, ts: i64| {
        whole::reconcile(&c, "pro", used, quota_picos(metered), ts).unwrap()
    };
    // $1 per thousandth. The first reading is where the rental starts.
    reading(300, 300, T + HOUR_MS);
    reading(500, 480, T + 2 * HOUR_MS);
    assert_eq!(
        total(&c, "SELECT COUNT(*) FROM share_daily_private_use"),
        0,
        "20 thousandths are noise"
    );
    reading(600, 490, T + 3 * HOUR_MS);
    let record: String = c
        .query_row(
            "SELECT id FROM share_daily_private_use WHERE status='suspected' AND gap_milli=110",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(notes(&c, "seller", "share_daily_private_use"), 0);
    assert_eq!(seen(&c, &id, T)["exit"]["allowed"], false);
    whole::decide(
        &c,
        "admin",
        &record,
        true,
        "asked the seller",
        T + 4 * HOUR_MS,
    )
    .unwrap();
    assert_eq!(notes(&c, "seller", "share_daily_private_use"), 1);
    assert_eq!(seen(&c, &id, T)["exit"]["allowed"], true);
    whole::decide(&c, "admin", &record, false, "a new device", T + 5 * HOUR_MS).unwrap();
    assert_eq!(seen(&c, &id, T)["exit"]["allowed"], false);
    // A new window starts from nothing and is explained by its own requests.
    reading(100, 95, T + 6 * HOUR_MS);
    assert_eq!(total(&c, "SELECT COUNT(*) FROM share_daily_private_use"), 1);
}

#[test]
fn a_corrected_meter_is_not_taken_for_private_use() {
    let (c, _, _) = rented();
    let reading = |used: i64, metered: i64, ts: i64| {
        whole::reconcile(&c, "pro", used, quota_picos(metered), ts).unwrap()
    };
    let records = || total(&c, "SELECT COUNT(*) FROM share_daily_private_use");
    // The old Client counted every request twice: $2 per thousandth.
    reading(300, 600, T + HOUR_MS);
    reading(500, 1000, T + 2 * HOUR_MS);
    c.execute_batch(include_str!(
        "../../../schema/0246_share_daily_account_meter.sql"
    ))
    .unwrap();
    reading(520, 520, T + 3 * HOUR_MS);
    reading(600, 600, T + 4 * HOUR_MS);
    assert_eq!(records(), 0);
    // Use that never passed through the Client is still noticed.
    reading(700, 610, T + 5 * HOUR_MS);
    assert_eq!(records(), 1);
    assert_eq!(
        total(&c, "SELECT gap_milli FROM share_daily_private_use"),
        90
    );
}

#[test]
fn a_smaller_plan_lets_the_renter_leave() {
    let (c, _, id) = rented();
    let level = |level: &str| {
        c.execute(
            "UPDATE shares SET app_providers_json=replace(app_providers_json,(SELECT json_extract(app_providers_json,
                '$.codex[0].subscriptionLevel')),?1) WHERE share_id='pro'",
            params![level],
        )
        .unwrap();
    };
    assert_eq!(seen(&c, &id, T)["exit"]["allowed"], false);
    level("ChatGPT Plus");
    let exit = seen(&c, &id, T)["exit"].clone();
    assert_eq!(
        (&exit["allowed"], &exit["reason"]),
        (&json!(true), &json!("downgraded"))
    );
    // An unknown name says nothing, and more is never less.
    level("Something new");
    assert_eq!(seen(&c, &id, T)["exit"]["allowed"], false);
    assert!(pools::smaller("chatgpt_plus", "chatgpt_pro_5x"));
    assert!(!pools::smaller("claude_pro", "chatgpt_pro_5x"));
    assert!(!pools::smaller("chatgpt_pro_20x", "chatgpt_pro_5x"));
    level("ChatGPT Plus");
    atomic(&c, |c| settle::exit(c, &buyer("ann"), &id, T)).unwrap();
    assert_eq!(
        selling::exit_event(&c, &id),
        json!({"at":T, "cause":"downgraded"})
    );
}

#[test]
fn whole_day_explains_only_the_renters_meter_and_requests() {
    let (c, _, id) = rented();
    report(&c, &id, 0.8, vec![], T + HOUR_MS);
    day_usage::log(&c, "buyer", T, "mine", 1);
    day_usage::log(&c, "owner", T, "theirs", 1);
    c.execute_batch(
        "UPDATE share_request_logs SET share_id='pro';
        UPDATE share_request_logs SET user_email='seller@example.org' WHERE request_id='owner';",
    )
    .unwrap();
    let day = breakdown::Day::read(&c, Some("ann"), &id, day_of(T), T + HOUR_MS, 30).unwrap();
    let view = day.view(&c, |_, _| None).unwrap();
    assert_eq!(view["usedPicos"], dollars(70.0));
    assert_eq!(view["models"].as_array().unwrap().len(), 1);
    assert_eq!(view["models"][0]["model"], "mine");
}

#[test]
fn whole_share_shows_the_same_windows_before_and_after_checkout() {
    let (c, offer) = account();
    let quota = json!({"status":"ok","queriedAt":T,"tiers":[
        {"label":"30d","utilization":91,"resetsAt":time(T+DAY_MS).unwrap()}]});
    c.execute("UPDATE shares SET app_providers_json=json_set(app_providers_json,'$.codex[0].quota',json(?1)) WHERE share_id='pro'",
        params![quota.to_string()]).unwrap();
    let shop = views::catalog(&c, None, 30, None, T).unwrap();
    let item = shop["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == offer)
        .unwrap();
    let limits = &item["officialLimits"];
    assert_eq!(limits["state"], "tight");
    assert!(limits["runsOutMs"].is_null());
    assert_eq!(item["subscriptionLevel"], PRO);
    let quote = orders::quote(&c, &buyer("ann"), &offer, 10, 30, false, T).unwrap();
    assert_eq!(&quote.official_limits, limits);
    let id = subscribed(&c, &buyer("ann"), &offer, 10, T);
    assert_eq!(&seen(&c, &id, T)["officialLimits"], limits);
}

#[test]
fn unknown_grants_on_a_shared_account_cannot_open_a_second_sale_or_break_the_catalog() {
    let (c, offer) = account();
    for grants in ["{", r#"{"reader@example.com":"bad"}"#] {
        c.execute(
            "UPDATE shares SET user_grants_json=?1 WHERE share_id='twin'",
            params![grants],
        )
        .unwrap();
        let shop = views::catalog(&c, None, 30, None, T).unwrap();
        let rows = shop["items"].as_array().unwrap();
        assert_eq!(
            rows.iter().find(|v| v["id"] == offer).unwrap()["blockedReason"],
            "account_in_use"
        );
        assert!(rows.iter().find(|v| v["shareName"] == SHARE).unwrap()["blockedReason"].is_null());
    }
}

#[test]
fn a_whole_share_is_no_longer_available_to_an_approved_buyer_after_purchase() {
    let (c, id) = account();
    let p = json!({"targetKind":"share_daily_offer","targetId":id,"whole":true});
    let check = || crate::market_access::approved_rental_tx(&c, "bob", &p, T);
    assert_eq!(check(), Some(true));
    subscribed(&c, &buyer("ann"), &id, 10, T);
    assert_eq!(check(), Some(false));
}
