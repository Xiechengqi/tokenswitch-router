use super::*;
use listing_notices::{current_tx, scan};

const AT: i64 = T + 3 * DAY_MS;
const IDLE: &str = "share_daily_listing_idle";

fn advice(c: &Connection, id: &str, ts: i64) -> Value {
    alive(c, ts);
    listing_advice::review(c, &offer(c, id).unwrap(), ts).unwrap()
}

pub(super) fn peer(
    c: &Connection,
    name: &str,
    terms: offers::Terms,
    level: Option<&str>,
) -> String {
    match level {
        Some(level) => delivered(c, name, level, T),
        None => share(c, name),
    }
    let other = offers::Seller {
        id: "bob".into(),
        email: buyer("bob").email,
    };
    c.execute(
        "UPDATE shares SET owner_email=?2 WHERE share_id=?1",
        params![name, other.email],
    )
    .unwrap();
    alive(c, T);
    offers::create(c, &other, name, &terms, T).unwrap()
}

#[test]
fn three_days_from_listing_edit_resume_or_first_charge_but_not_renewal() {
    let (c, id) = market();
    assert!(advice(&c, &id, AT - 1).is_null());
    let empty = json!({"idleDays":3,"everSold":false,"rank":1,"peers":0,"reasons":[]});
    assert_eq!(advice(&c, &id, AT), empty);
    assert_eq!(
        views::selling(&c, "seller", AT).unwrap()["items"][0]["advice"],
        empty
    );
    offers::update(
        &c,
        "seller",
        &id,
        &offers::Terms {
            rate_milli: 40,
            ..TERMS
        },
        1,
        AT,
    )
    .unwrap();
    assert!(advice(&c, &id, AT + DAY_MS).is_null());
    offers::set_status(&c, "seller", &id, "paused", AT + DAY_MS).unwrap();
    assert!(advice(&c, &id, AT + 4 * DAY_MS).is_null());
    let resume = AT + 4 * DAY_MS;
    offers::set_status(&c, "seller", &id, "active", resume).unwrap();
    assert!(advice(&c, &id, resume + 3 * DAY_MS - 1).is_null());
    let start = resume + 3 * DAY_MS;
    assert_eq!(advice(&c, &id, start), empty);
    let sub_id = subscribed(&c, &buyer("ann"), &id, 30, start);
    assert!(advice(&c, &id, start + 3 * DAY_MS - 1).is_null());
    assert_eq!(advice(&c, &id, start + 3 * DAY_MS)["everSold"], true);
    let next = start + PERIOD_DAYS * DAY_MS;
    atomic(&c, |c| renewal::turn(c, &sub_id, next)).unwrap();
    assert_eq!(sub(&c, &sub_id).unwrap().seq, 2);
    assert_eq!(advice(&c, &id, next)["idleDays"], 30);
    scan(&c, next).unwrap();
    assert_eq!(note_count(&c, "seller", IDLE), 0);
}

#[test]
fn a_trial_and_a_failed_purchase_are_not_sales() {
    let (c, id) = market();
    orders::trial(&c, &buyer("ann"), &id, T).unwrap();
    client(&c, true, T);
    buy(&c, &buyer("bob"), &id, TERMS.min_daily_usd, T).unwrap();
    client(&c, false, T);
    client(&c, true, T);
    assert_eq!(advice(&c, &id, AT)["everSold"], false);
}

#[test]
fn no_advice_for_a_closed_shop_outage_or_no_room_for_a_new_buyer() {
    let (c, id) = market();
    subscribed(&c, &buyer("ann"), &id, 30, T);
    for sql in [
        "UPDATE share_daily_policy SET sales_enabled=0",
        "UPDATE share_daily_policy SET sales_enabled=1,max_buyers=1",
        "UPDATE share_daily_policy SET max_buyers=10; UPDATE share_daily_offers SET total_daily_usd=30",
        "UPDATE share_daily_offers SET total_daily_usd=45",
    ] {
        c.execute_batch(sql).unwrap();
        assert!(advice(&c, &id, AT).is_null());
    }
    c.execute("UPDATE share_daily_offers SET total_daily_usd=300", [])
        .unwrap();
    down(&c, AT - HOUR_MS, None);
    assert!(advice(&c, &id, AT).is_null());
}

#[test]
fn compares_only_other_sellers_stable_buyable_shares_and_prioritizes_downtime() {
    let (c, id) = market();
    another(&c, T);
    c.execute(
        "UPDATE share_daily_offers SET trial_enabled=0 WHERE id=?1",
        params![id],
    )
    .unwrap();
    let cheap = offers::Terms {
        rate_milli: 20,
        min_daily_usd: 15,
        ..TERMS
    };
    peer(&c, "unstable", cheap.clone(), None);
    c.execute("INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason) VALUES('unstable',?1,?2,'test')",params![T,T+DAY_MS]).unwrap();
    let sold_out = peer(&c, "taken", cheap.clone(), None);
    subscribed(&c, &buyer("ann"), &sold_out, 300, T);
    peer(&c, "unavailable", cheap.clone(), None);
    c.execute(
        "UPDATE shares SET share_status='disabled' WHERE share_id='unavailable'",
        [],
    )
    .unwrap();
    peer(
        &c,
        "private-name",
        offers::Terms {
            rate_milli: 45,
            ..cheap
        },
        None,
    );
    peer(
        &c,
        "higher",
        offers::Terms {
            rate_milli: 60,
            trial_enabled: false,
            ..cheap
        },
        None,
    );
    let got = advice(&c, &id, AT);
    assert_eq!(got["peers"], 2);
    assert_eq!(got["rank"], 2);
    assert_eq!(got["reasons"][0]["cheapestRateMilli"], 45);
    assert_eq!(
        got["reasons"][1],
        json!({"kind":"minimum","minDailyUsd":30,"medianDailyUsd":15})
    );
    assert_eq!(got["reasons"][2]["kind"], "noTrial");
    assert!(!got.to_string().contains("private-name") && !got.to_string().contains("bob"));
    down(&c, T, Some(T + DAY_MS));
    let got = advice(&c, &id, AT);
    assert_eq!(
        got["reasons"][0],
        json!({"kind":"unsteady","uptimeMilli":667})
    );
    assert!(!got["reasons"].to_string().contains("price"));
    assert_eq!(got["reasons"][1]["kind"], "minimum");
}

#[test]
fn a_smaller_minimum_needs_a_majority_and_a_purchasable_smaller_block() {
    let (c, id) = market();
    peer(
        &c,
        "small",
        offers::Terms {
            min_daily_usd: 20,
            total_daily_usd: 30,
            ..TERMS
        },
        None,
    );
    // A $20 order would strand $10. Only the entire $30 is for sale.
    assert_eq!(advice(&c, &id, AT)["reasons"], json!([]));
    peer(&c, "large", TERMS, None);
    c.execute(
        "UPDATE share_daily_offers SET total_daily_usd=40 WHERE share_id='small'",
        [],
    )
    .unwrap();
    assert_eq!(advice(&c, &id, AT)["reasons"], json!([]));
}

#[test]
fn compares_take_home_on_the_unsold_block_and_only_unlocked_renewals() {
    let (c, id) = market();
    let other = peer(
        &c,
        "cheap",
        offers::Terms {
            rate_milli: 40,
            ..TERMS
        },
        None,
    );
    for (who, daily, next) in [("ann", 100, 60), ("bob", 50, 0)] {
        let buyer = buyer(who);
        let sid = subscribed(&c, &buyer, &id, daily, T);
        orders::set_next(
            &c,
            &buyer,
            &sid,
            next,
            None,
            sub(&c, &sid).unwrap().revision,
            T,
        )
        .unwrap();
    }
    let got = advice(&c, &id, AT);
    // $150 left at 4% for 30 days, and $60 renewing at 1% less. Both net of 10%.
    assert_eq!(
        got["reasons"][0],
        json!({"kind":"price","cheapestRateMilli":40,
        "monthlyGainUnits":units(162*USD),"renewalLossUnits":units(162*USD/10),"renewingBuyers":1,"worth":true})
    );
    c.execute(
        "UPDATE share_daily_offers SET rate_milli=1 WHERE id=?1",
        params![other],
    )
    .unwrap();
    assert_eq!(advice(&c, &id, AT)["reasons"][0]["worth"], false);
    c.execute(
        "UPDATE share_daily_subscriptions SET renewal_rate_milli=50",
        [],
    )
    .unwrap();
    assert_eq!(advice(&c, &id, AT)["reasons"][0]["renewalLossUnits"], "0");
}

#[test]
fn whole_shares_compare_only_the_same_plan_and_only_while_vacant() {
    let (c, _) = market();
    let terms = offers::Terms {
        whole: true,
        total_daily_usd: 10,
        min_daily_usd: 10,
        allow_seven_days: None,
        allow_web_search: None,
        trial_enabled: false,
        rate_milli: 150,
    };
    delivered(&c, "whole", "ChatGPT Pro 20x", T);
    let id = offers::create(&c, &seller(), "whole", &terms, T).unwrap();
    peer(
        &c,
        "small",
        offers::Terms {
            rate_milli: 25,
            ..terms
        },
        Some("ChatGPT Plus"),
    );
    peer(&c, "quota", TERMS, Some("ChatGPT Pro 20x"));
    peer(
        &c,
        "same",
        offers::Terms {
            rate_milli: 100,
            ..terms
        },
        Some("ChatGPT Pro 20x"),
    );
    let got = advice(&c, &id, AT);
    assert_eq!(got["peers"], 1);
    assert_eq!(got["reasons"].as_array().unwrap().len(), 1);
    assert_eq!(got["reasons"][0]["cheapestRateMilli"], 100);
    assert_eq!(got["reasons"][0]["monthlyGainUnits"], units(27 * USD));
    subscribed(&c, &buyer("ann"), &id, 10, AT);
    assert!(advice(&c, &id, AT + 3 * DAY_MS).is_null());
}

fn notice(c: &Connection) -> Value {
    let raw: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox WHERE recipient_user_id='seller'
         AND event_kind=?1 ORDER BY rowid DESC LIMIT 1",
            params![IDLE],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn one_digest_on_rollout_and_no_replay_until_a_new_idle_revision() {
    let (c, id) = market();
    let other = another(&c, T + DAY_MS);
    let ts = T + 35 * DAY_MS;
    alive(&c, ts);
    scan(&c, ts).unwrap();
    let p = notice(&c);
    assert_eq!(p["role"], "provider");
    assert_eq!(p["shareId"], SHARE);
    assert_eq!(p["items"].as_array().unwrap().len(), 2);
    assert_eq!(p["items"][0]["idleDays"], 35);
    assert_eq!(p["items"][1]["idleDays"], 34);
    assert!(current_tx(&c, "bob", &p, ts).unwrap().is_none());
    scan(&c, ts).unwrap();
    offers::update(
        &c,
        "seller",
        &id,
        &offers::Terms {
            rate_milli: 40,
            ..TERMS
        },
        1,
        ts,
    )
    .unwrap();
    let remaining = current_tx(&c, "seller", &p, ts).unwrap().unwrap();
    assert_eq!(remaining["shareId"], "share-b");
    assert_eq!(remaining["items"].as_array().unwrap().len(), 1);
    alive(&c, ts + 3 * DAY_MS - 1);
    scan(&c, ts + 3 * DAY_MS - 1).unwrap();
    assert_eq!(note_count(&c, "seller", IDLE), 1);
    scan(&c, ts + 3 * DAY_MS).unwrap();
    assert_eq!(note_count(&c, "seller", IDLE), 2);
    let edited = notice(&c);
    assert_eq!(edited["items"].as_array().unwrap().len(), 1);
    assert_eq!(edited["items"][0]["offerId"], id);
    assert_eq!(edited["items"][0]["revision"], 2);
    offers::set_status(&c, "seller", &other, "paused", ts + 3 * DAY_MS).unwrap();
    assert!(
        current_tx(&c, "seller", &p, ts + 3 * DAY_MS)
            .unwrap()
            .is_none()
    );
    subscribed(&c, &buyer("ann"), &id, 30, ts + 3 * DAY_MS);
    assert!(
        current_tx(&c, "seller", &edited, ts + 3 * DAY_MS)
            .unwrap()
            .is_none()
    );
    alive(&c, ts + 10 * DAY_MS);
    scan(&c, ts + 10 * DAY_MS).unwrap();
    assert_eq!(note_count(&c, "seller", IDLE), 2);
}

#[test]
fn same_day_limit_opt_out_and_a_last_minute_outage() {
    let (c, id) = market();
    another(&c, T + HOUR_MS);
    alive(&c, AT);
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('seller',?1,0,?2)",
        params![IDLE, time(AT).unwrap()],
    )
    .unwrap();
    scan(&c, AT).unwrap();
    assert_eq!(note_count(&c, "seller", IDLE), 0);
    c.execute("UPDATE market_notification_preferences SET enabled=1", [])
        .unwrap();
    scan(&c, AT).unwrap();
    let p = notice(&c);
    assert!(current_tx(&c, "seller", &p, AT).unwrap().is_some());
    down(&c, AT, None);
    assert!(current_tx(&c, "seller", &p, AT).unwrap().is_none());
    offers::set_status(&c, "seller", &id, "closed", AT).unwrap();
    alive(&c, AT + HOUR_MS);
    scan(&c, AT + HOUR_MS).unwrap();
    assert_eq!(note_count(&c, "seller", IDLE), 1);
    alive(&c, AT + DAY_MS);
    scan(&c, AT + DAY_MS).unwrap();
    assert_eq!(note_count(&c, "seller", IDLE), 2);
    assert_eq!(notice(&c)["shareId"], "share-b");
}

#[test]
fn shop_and_quote_use_one_fresh_bound_observation_without_account_details() {
    let (c, id) = market();
    let reset = T + WEEK_MS / 2;
    let quota = |at: i64, used: i64| {
        json!({"status":"ok","plan":"Pro 20x","queriedAt":at,
        "tiers":[{"label":"1w","utilization":used,"resetsAt":time(reset).unwrap(),"limit":123456}]})
    };
    let providers = json!({"codex":[
        {"app":"codex","id":"somebody-else","name":"Other","enabled":true,"quotaBlocked":true,"quota":quota(T,100)},
        {"app":"codex","id":"private-id","name":"Official","enabled":true,"accountEmail":"private@example.org","quota":quota(T-1,42)}
    ]});
    c.execute(
        "UPDATE shares SET bindings_json='{\"codex\":\"private-id\"}',app_providers_json=?1",
        params![providers.to_string()],
    )
    .unwrap();
    c.execute("INSERT INTO share_daily_capacity(share_id,window_days,used_milli,metered_picos,observed_ms)
        VALUES(?1,7,500,'350000000000000',?2)",params![SHARE,T]).unwrap();
    let runtime = |at, used, blocked| {
        let value = json!({"codex":{"app":"codex","kind":"official","quota":quota(at,used),"quotaBlocked":blocked}});
        c.execute(
            "UPDATE shares SET app_runtimes_json=?1",
            params![value.to_string()],
        )
        .unwrap();
    };
    runtime(T - 2, 100, false);
    let item = || views::catalog(&c, None, 30, None, T).unwrap()["items"][0].clone();
    let before = item();
    assert_eq!(
        before["officialLimits"],
        json!({"state":"ok","observedMs":T-1,"runsOutMs":null,
        "windows":[{"name":"seven_day","usedMilli":420,"resetsAtMs":reset}]})
    );
    assert!(before["capacity"].is_null());
    assert_eq!(before["subscriptionLevel"], "Pro 20x");
    for private in ["@", "private-id", "somebody-else", "123456", "dailyUsd"] {
        assert!(!before.to_string().contains(private), "{private}");
    }
    runtime(T, 86, false);
    let quote = orders::quote(&c, &buyer("ann"), &id, 30, 7, false, T).unwrap();
    let tight = item();
    assert_eq!(tight["officialLimits"]["state"], "tight");
    assert_eq!(tight["officialLimits"], quote.official_limits);
    assert_eq!(tight["trial"], true);
    assert!(tight["blockedReason"].is_null());
    let seller = views::selling(&c, "seller", T).unwrap();
    assert_eq!(seller["items"][0]["officialLimits"], quote.official_limits);
    subscribed(&c, &buyer("ann"), &id, 30, T);
    assert_eq!(
        views::mine(&c, &buyer("ann"), T).unwrap()["items"][0]["officialLimits"],
        quote.official_limits
    );
    runtime(T, 100, true);
    let down = item();
    assert_eq!(down["blockedReason"], "quota_blocked");
    assert_eq!(down["officialLimits"]["state"], "full");
    assert_eq!(down["outageResetMs"], reset);
}

#[test]
fn a_usage_finding_moves_an_offer_by_its_actual_price_and_nothing_else() {
    use crate::token_market::usage_check::test_finding;
    let (c, id) = market();
    let cheap = offers::Terms {
        rate_milli: 22,
        ..TERMS
    };
    let low = peer(&c, "low", cheap.clone(), None);
    let shop = || views::catalog(&c, Some(&buyer("ann")), 30, None, T).unwrap();
    let ids = |shop: &Value| {
        let items = shop["items"].as_array().unwrap();
        items.iter().map(|i| i["id"].clone()).collect::<Vec<_>>()
    };
    let lowest = |shop: &Value| {
        let items: Vec<_> = shop["items"].as_array().unwrap().iter().collect();
        views::comparable(&items).0[0]["id"].clone()
    };
    let before = shop();
    assert_eq!(ids(&before), [json!(low), json!(id)]);
    assert!(before["items"][0]["burnMilli"].is_null());
    assert_eq!(lowest(&before), json!(low));

    // 0.22 at three times the use comes after an honest 0.5.
    test_finding(&c, "share", "bob", "low", "m", Some(3.));
    let found = shop();
    assert_eq!(ids(&found), [json!(id), json!(low)]);
    assert_eq!(
        found["items"][0], before["items"][1],
        "no finding, no change"
    );
    assert_eq!(lowest(&found), json!(id));
    let mut item = found["items"][1].clone();
    assert_eq!(item["burnMilli"], 3000);
    item["burnMilli"] = Value::Null;
    item["usageComparison"] = Value::Null;
    assert_eq!(item, before["items"][0], "price and quota stay");
    let own = supply::for_seller(&c, "bob", T, true).unwrap();
    assert_eq!((own[0].rate_milli, own[0].burn_milli), (22, Some(3000)));

    // Dearer, yet still cheaper than the other one: it leads, without the tag.
    test_finding(&c, "share", "bob", "low", "m", Some(1.5));
    assert_eq!(ids(&shop()), [json!(low), json!(id)]);
    assert_eq!(lowest(&shop()), json!(id));
    // With a finding on every offer all of them compare again.
    test_finding(&c, "share", "seller", SHARE, "m", Some(1.5));
    assert_eq!(lowest(&shop()), json!(low));

    // An offer that is often down stays behind the steady ones.
    test_finding(&c, "share", "seller", SHARE, "m", Some(9.));
    c.execute("INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason) VALUES('low',?1,?2,'test')",params![T-DAY_MS,T-HOUR_MS]).unwrap();
    c.execute(
        "UPDATE share_daily_offers SET created_ms=?1 WHERE id=?2",
        params![T - 7 * DAY_MS, low],
    )
    .unwrap();
    assert_eq!(ids(&shop()), [json!(id), json!(low)]);
    c.execute("DELETE FROM share_daily_outages", []).unwrap();
    c.execute(
        "UPDATE share_daily_offers SET created_ms=?1 WHERE id=?2",
        params![T, low],
    )
    .unwrap();

    // And everything is back once both have ended.
    test_finding(&c, "share", "bob", "low", "m", None);
    test_finding(&c, "share", "seller", SHARE, "m", None);
    let after = shop();
    assert_eq!(ids(&after), ids(&before));
    assert!(after["items"][0]["burnMilli"].is_null());
}

#[test]
fn advice_skips_peers_with_a_finding_and_tells_the_seller_about_their_own() {
    use crate::token_market::usage_check::test_finding;
    let (c, id) = market();
    for (name, rate_milli) in [("cheap", 20), ("fair", 45), ("dear", 60)] {
        peer(
            &c,
            name,
            offers::Terms {
                rate_milli,
                ..TERMS
            },
            None,
        );
    }
    assert_eq!(advice(&c, &id, AT)["reasons"][0]["cheapestRateMilli"], 20);
    test_finding(&c, "share", "bob", "cheap", "m", Some(9.));
    let got = advice(&c, &id, AT);
    assert_eq!((&got["peers"], &got["rank"]), (&json!(2), &json!(2)));
    assert_eq!(got["reasons"][0]["cheapestRateMilli"], 45);
    // 0.5 at 1.5 times the use sorts as 0.75. A lower price is not the answer.
    test_finding(&c, "share", "seller", SHARE, "m", Some(1.5));
    let got = advice(&c, &id, AT);
    assert_eq!(got["rank"], 3);
    assert_eq!(
        got["reasons"],
        json!([{"kind":"usage","rateMilli":50,"actualRateMilli":75}])
    );
}
