use super::*;

fn detail(c: &Connection, id: &str, ts: i64) -> Value {
    views::selling_detail(c, &offer(c, id).unwrap(), ts).unwrap()
}

fn capacity(c: &Connection, usd: i64, ts: i64) {
    c.execute(
        "INSERT OR REPLACE INTO share_daily_capacity(share_id,window_days,used_milli,metered_picos,observed_ms)
         VALUES(?1,1,1000,?2,?3)",
        params![SHARE, quota_picos(usd).to_string(), ts],
    ).unwrap();
}

#[test]
fn one_read_for_every_buyer_and_the_card_counts_paid_dates_only() {
    let (mut c, id) = market();
    let day = day_of(T);
    let ann = subscribed(&c, &buyer("ann"), &id, 60, T);
    let bob = subscribed(&c, &buyer("bob"), &id, 30, T + 2 * DAY_MS);
    used(&c, &ann, day, 50, true); // before the seven days
    used(&c, &ann, day + 1, 14, true);
    used(&c, &bob, day + 2, 12, true);
    used(&c, &ann, day + 4, 16, true);
    used(&c, &ann, day + 8, 40, false);
    used(&c, &bob, day + 8, 25, false);
    let ts = T + 8 * DAY_MS;
    c.query_log = Some(Default::default());
    let log = c.query_log.clone().unwrap();
    let view = detail(&c, &id, ts);
    c.query_log = None;
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|s| s.contains("share_daily_usage"))
            .count(),
        1
    );
    let load = &view["load"];
    assert_eq!(load["days"], 7);
    assert_eq!(load["todayPicos"], quota_picos(65).to_string());
    assert_eq!(load["avgPicos"], quota_picos(6).to_string());
    assert_eq!(load["peakPicos"], quota_picos(16).to_string());
    assert!(load["advice"].is_null());
    assert_eq!(
        views::selling(&c, "seller", ts).unwrap()["items"][0]["load"],
        *load
    );
    let buyers = view["subscriptions"].as_array().unwrap();
    let row = |id: &str| buyers.iter().find(|b| b["id"] == id).unwrap();
    assert_eq!(row(&ann)["usedTodayPicos"], quota_picos(40).to_string());
    assert_eq!(
        row(&ann)["usage"],
        json!({"avgPicos":(quota_picos(30)/7).to_string(),"days":7,"idleDays":3})
    );
    assert_eq!(
        row(&bob)["usage"],
        json!({"avgPicos":quota_picos(2).to_string(),"days":6,"idleDays":5})
    );
    let next = detail(&c, &id, ts + 8 * DAY_MS);
    assert_eq!(next["subscriptions"][0]["usage"]["idleDays"], 7);
}

#[test]
fn trials_add_usage_and_expansions_do_not_add_days() {
    let (c, id) = market();
    let trial = orders::trial(&c, &buyer("bob"), &id, T).unwrap();
    client(&c, true, T);
    used(&c, &trial, day_of(T), 1, true);
    assert_eq!(detail(&c, &id, T)["load"]["days"], 0);
    let ann = buyer("ann");
    let paid = subscribed(&c, &ann, &id, 30, T);
    let q = orders::expansion_quote(&c, &ann, &paid, 60, T).unwrap();
    orders::expand(&c, &ann, &paid, &q.id, "extra-key", None, T).unwrap();
    client(&c, true, T);
    used(&c, &paid, day_of(T), 12, true);
    let first = detail(&c, &id, T);
    assert_eq!(first["load"]["todayPicos"], quota_picos(13).to_string());
    assert_eq!(first["load"]["days"], 0);
    let next = detail(&c, &id, T + DAY_MS);
    assert_eq!(next["load"]["days"], 1);
    assert_eq!(next["load"]["avgPicos"], quota_picos(13).to_string());
}

#[test]
fn a_day_under_two_overlapping_terms_counts_once() {
    let (c, id) = market();
    let paid = subscribed(&c, &buyer("ann"), &id, 30, T);
    // Everything but the row's own identity, as a second term for the same days.
    let same: String = c
        .query_row(
            "SELECT group_concat(name) FROM pragma_table_info('share_daily_lots')
             WHERE name NOT IN ('id','period_seq','request_key','quote_id','hold_id')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    c.execute_batch(&format!(
        "INSERT INTO share_daily_lots(id,period_seq,request_key,{same})
           SELECT 'again',period_seq+1,'again-key',{same} FROM share_daily_lots"
    ))
    .unwrap();
    used(&c, &paid, day_of(T), 12, true);
    let load = detail(&c, &id, T + DAY_MS)["load"].take();
    assert_eq!(load["avgPicos"], quota_picos(12).to_string());
    assert_eq!(load["peakPicos"], quota_picos(12).to_string());
}

#[test]
fn same_seller_pools_by_utc_day_and_never_sums_individual_peaks() {
    let (c, id) = market();
    let other = another(&c, T);
    let a = subscribed(&c, &buyer("ann"), &id, 60, T);
    let b = subscribed(&c, &buyer("bob"), &other, 60, T);
    c.execute("UPDATE shares SET capacity_pool_id='pool'", [])
        .unwrap();
    used(&c, &a, day_of(T), 50, true);
    used(&c, &b, day_of(T), 40, true);
    used(&c, &b, day_of(T) + 1, 60, true);
    let ts = T + 2 * DAY_MS;
    capacity(&c, 100, ts);
    let load = || detail(&c, &id, ts)["load"].take();
    assert_eq!(
        load()["account"],
        json!({"shares":2,"soldDailyUsd":120,"listedDailyUsd":600,
        "peakPicos":quota_picos(90).to_string()})
    );
    assert_eq!(load()["advice"], json!({"kind":"full"})); // 90%, even when oversold
    assert_eq!(detail(&c, &other, ts)["load"]["advice"], load()["advice"]);
    capacity(&c, 101, ts);
    assert_eq!(load()["advice"], json!({"kind":"over"}));
    capacity(&c, 120, ts);
    assert!(load()["advice"].is_null());
    c.execute("UPDATE shares SET capacity_pool_id=''", [])
        .unwrap();
    assert_eq!(load()["account"]["shares"], 1);
    c.execute("UPDATE shares SET capacity_pool_id='pool'", [])
        .unwrap();
    c.execute(
        "UPDATE share_daily_offers SET provider_user_id='bob' WHERE id=?1",
        params![other],
    )
    .unwrap();
    assert_eq!(load()["account"]["soldDailyUsd"], 60);
}

#[test]
fn room_respects_both_thresholds_the_price_step_and_the_listing_limit() {
    let (c, id) = market();
    subscribed(&c, &buyer("ann"), &id, 240, T);
    let advice = |usd, ts| {
        capacity(&c, usd, ts);
        detail(&c, &id, ts)["load"]["advice"].take()
    };
    assert!(advice(329, T).is_null());
    for usd in [330, 334, 335, 100_010] {
        let result = advice(usd, T);
        let add = result["addDailyUsd"].as_i64().unwrap();
        assert_eq!(result["kind"], "room");
        assert_eq!(300 + add, (usd / 5 * 5).min(offers::MAX_TOTAL_USD));
        assert!(300 + add <= usd);
    }
    c.execute("UPDATE share_daily_offers SET total_daily_usd=305", [])
        .unwrap();
    assert!(advice(400, T).is_null()); // below 80%
    c.execute(
        "UPDATE share_daily_offers SET total_daily_usd=300,min_daily_usd=5",
        [],
    )
    .unwrap();
    c.execute("UPDATE share_daily_policy SET min_daily_usd=5", [])
        .unwrap();
    assert!(advice(309, T).is_null());
    assert_eq!(advice(310, T)["addDailyUsd"], 10);
    let ts = T + listing_advice::IDLE_MS;
    alive(&c, ts);
    assert!(advice(400, ts).is_null());
    assert!(!detail(&c, &id, ts)["advice"].is_null());
}

#[test]
fn load_and_buyer_averages_are_seller_only() {
    let (c, id) = market();
    let who = buyer("ann");
    let sub_id = subscribed(&c, &who, &id, 30, T);
    used(&c, &sub_id, day_of(T), 10, false);
    for value in [
        views::catalog(&c, None, 30, None, T).unwrap(),
        views::catalog(&c, Some(&who), 30, None, T).unwrap(),
        views::mine(&c, &who, T).unwrap(),
    ] {
        let item = value["items"][0].as_object().unwrap();
        assert!(!item.contains_key("load") && !item.contains_key("usage"));
    }
    let buyer = views::detail(&c, &sub(&c, &sub_id).unwrap(), false, T).unwrap();
    assert!(buyer.get("load").is_none());
    assert!(buyer["usage"].is_array()); // existing daily history
}

#[test]
fn usage_plan_probes_the_subscription_day_key() {
    let (c, _) = market();
    let plan = rows(
        &c,
        &format!("EXPLAIN QUERY PLAN {}", load::HISTORY),
        params![
            json!([SHARE]).to_string(),
            day_of(T) - 7,
            day_of(T),
            DAY_MS,
            "seller"
        ],
        |r| r.get::<_, String>(3),
    )
    .unwrap()
    .join("\n");
    assert!(
        plan.contains("SEARCH u USING") && plan.contains("subscription_id=? AND day=?"),
        "{plan}"
    );
}
