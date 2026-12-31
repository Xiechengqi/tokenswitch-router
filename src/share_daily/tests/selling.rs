use super::*;

#[test]
fn live_paid_buyers_count_once_even_before_the_first_settlement() {
    let (c, first) = market();
    let second = another(&c, T);
    subscribed(&c, &buyer("ann"), &first, 30, T);
    subscribed(&c, &buyer("ann"), &second, 30, T);
    orders::trial(&c, &buyer("bob"), &first, T).unwrap();
    client(&c, true, T);
    offers::set_status(&c, "seller", &second, "closed", T).unwrap();
    assert_eq!(
        views::selling(&c, "seller", T).unwrap()["summary"],
        json!({"monthNetUnits":"0","pendingUnits":"0","refunded30dUnits":"0","buyers":1})
    );
    assert_eq!(
        views::selling(&c, "bob", T).unwrap()["summary"]["buyers"],
        0
    );
}

// One paid lot with days either side of both UTC cutoffs. T is 15 Jan 2027.
#[test]
fn summary_keeps_closed_income_and_treats_disputes_and_covers_like_the_card() {
    let (c, first) = market();
    let id = subscribed(&c, &buyer("ann"), &first, 30, T);
    let lot = lots(&c, &id).remove(0);
    let today = day_of(T);
    for (ago, payout, back, cover) in [
        (30, "pending", 5, None),
        (29, "credited", 3, None),
        (15, "credited", 2, None),
        (14, "credited", 20, Some("credited")),
        (4, "disputed", 20, Some("pending")),
        (3, "none", 100, Some("pending")),
        (2, "refunded", 20, Some("void")),
        (1, "pending", 0, None),
    ] {
        c.execute(
            "INSERT INTO share_daily_settlements(lot_id,subscription_id,day,fee_units,service_seconds,
             down_seconds,quota_usd,usage_source,refund_units,commission_units,payout,unlock_ms,settled_ms)
             VALUES(?1,?2,?3,100,86400,100,30,'none',?4,?5,?6,?7,?7)",
            params![lot.id, id, today-ago, back, if back==100 {0} else {10}, payout, T],
        ).unwrap();
        if let Some(state) = cover {
            c.execute(
                "INSERT INTO share_daily_covers VALUES(?1,?2,'seller',12,100,?3,?4,?5)",
                params![
                    lot.id,
                    today - ago,
                    state,
                    T,
                    (state == "credited").then_some(T)
                ],
            )
            .unwrap();
        }
    }
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended',ended_ms=?1",
        params![T],
    )
    .unwrap();
    offers::set_status(&c, "seller", &first, "closed", T).unwrap();
    let view = views::selling(&c, "seller", T).unwrap();
    let card = &view["items"][0];
    assert_eq!(card["creditedUnits"], "257");
    assert_eq!(card["escrowUnits"], "269");
    assert_eq!(card["refundedUnits"], "250");
    assert_eq!(
        view["summary"],
        json!({
            "monthNetUnits":"266","pendingUnits":card["escrowUnits"],"refunded30dUnits":"245","buyers":0
        })
    );
    assert!(
        views::selling_detail(&c, &offer(&c, &first).unwrap(), T)
            .unwrap()
            .get("summary")
            .is_none()
    );

    // Force it outside the page without creating 200 Shares.
    c.execute(
        "WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<200)
         INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
           app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
         SELECT 'other-'||n,?1,'client-a','seller','seller@example.org','codex','p',300,30,50,'closed',?2+n,?2+n FROM seq",
        params![SHARE,T],
    ).unwrap();
    let next = views::selling(&c, "seller", T).unwrap();
    assert_eq!(next["items"].as_array().unwrap().len(), 200);
    assert!(
        next["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["id"] != first)
    );
    assert_eq!(next["summary"], view["summary"]);
}

#[test]
fn overflowing_only_the_total_does_not_hide_the_list() {
    let (c, first) = market();
    let second = another(&c, T);
    for offer in [first, second] {
        subscribed(&c, &buyer("ann"), &offer, 30, T);
    }
    c.execute(
        "INSERT INTO share_daily_settlements(lot_id,subscription_id,day,fee_units,service_seconds,
         down_seconds,quota_usd,usage_source,refund_units,commission_units,payout,unlock_ms,settled_ms)
         SELECT id,subscription_id,?1,?2,86400,0,30,'none',0,0,'pending',?3,?3 FROM share_daily_lots",
        params![day_of(T)-1, i64::MAX/2+1, T],
    ).unwrap();
    let view = views::selling(&c, "seller", T).unwrap();
    assert!(view.get("summary").is_none());
    assert_eq!(view["items"].as_array().unwrap().len(), 2);
    assert_eq!(view["items"][0]["escrowUnits"], units(i64::MAX / 2 + 1));
}

#[test]
fn totals_follow_the_seller_subscription_day_and_cover_indexes() {
    let (c, _) = market();
    let plan = rows(
        &c,
        &format!("EXPLAIN QUERY PLAN {}", views::selling_summary_sql()),
        params!["seller", day_of(T)],
        |r| r.get::<_, String>(3),
    )
    .unwrap()
    .join("\n");
    for name in [
        "share_daily_record_seller",
        "idx_share_daily_settled_day",
        "sqlite_autoindex_share_daily_covers_1",
    ] {
        assert!(plan.contains(name), "{plan}");
    }
    assert!(!plan.contains("SCAN "), "{plan}");
}

#[test]
fn listing_uses_the_shop_uptime_threshold_without_changing_the_detail() {
    let (c, id) = market();
    let listed = |ts| views::selling(&c, "seller", ts).unwrap()["items"][0].clone();
    assert_eq!(listed(T)["steady"], true);
    let later = T + 3 * DAY_MS;
    alive(&c, later);
    down(&c, later - 12 * HOUR_MS, Some(later - 6 * HOUR_MS));
    let shop = views::catalog(&c, None, 30, None, later).unwrap();
    assert_eq!(listed(later)["steady"], false);
    assert_eq!(listed(later)["steady"], shop["items"][0]["steady"]);
    let detail = views::selling_detail(&c, &offer(&c, &id).unwrap(), later).unwrap();
    assert!(detail.get("steady").is_none());
}

#[test]
fn a_whole_rental_shows_its_paid_end_on_the_list_only() {
    let (c, id, sub_id) = whole_share::rented();
    let page = views::selling(&c, "seller", T).unwrap();
    let row = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap();
    assert_eq!(
        row["rentedUntilMs"],
        sub(&c, &sub_id).unwrap().period_end().unwrap() * DAY_MS
    );
    let detail = views::selling_detail(&c, &offer(&c, &id).unwrap(), T).unwrap();
    assert!(detail.get("rentedUntilMs").is_none());
}

#[test]
fn buyer_links_use_only_live_paid_subscription_ids_for_that_offer() {
    let (c, first) = market();
    let sub_id = subscribed(&c, &buyer("ann"), &first, 30, T);
    orders::trial(&c, &buyer("bob"), &first, T).unwrap();
    client(&c, true, T);
    offers::set_status(&c, "seller", &first, "closed", T).unwrap();
    let other = another(&c, T);
    let page = views::selling(&c, "seller", T).unwrap();
    let rows = page["items"].as_array().unwrap();
    let ids =
        |id: &str| rows.iter().find(|row| row["id"] == id).unwrap()["subscriptionIds"].clone();
    assert_eq!(ids(&first), json!([sub_id]));
    assert_eq!(ids(&other), json!([]));
    assert!(!page.to_string().contains("ann@example.org"));
    let detail = views::selling_detail(&c, &offer(&c, &first).unwrap(), T).unwrap();
    assert!(detail.get("subscriptionIds").is_none());
}
