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

pub(super) fn exit_event(c: &Connection, id: &str) -> Value {
    let events = rows(
        c,
        "SELECT detail_json FROM share_daily_events WHERE subject=?1 AND kind='exit'",
        params![id],
        |r| r.get::<_, String>(0),
    )
    .unwrap();
    assert_eq!(events.len(), 1);
    serde_json::from_str(&events[0]).unwrap()
}

#[test]
fn exit_snapshots_the_qualifying_clock_and_only_its_platform_time() {
    const H: i64 = HOUR_MS;
    let start = T - 10 * H;
    let at = start + 72 * H;
    let gap = outage::ROUTER_GAP;
    let offline = outage::OFFLINE;
    let cases = [
        // A ten-minute recovery counts towards continuity but not the weekly sum.
        (
            vec![
                (24 * H, 40 * H, gap),
                (40 * H + 10 * MINUTE_MS, 72 * H, gap),
            ],
            json!({"window":"continuous","downMs":48*H,"platform":true}),
        ),
        // Both clocks qualify. The earlier platform outage isn't in this run.
        (
            vec![(0, 10 * H, gap), (24 * H, 72 * H, offline)],
            json!({"window":"continuous","downMs":48*H}),
        ),
        (
            vec![(0, 25 * H, offline), (30 * H, 55 * H, offline)],
            json!({"window":"week","downMs":50*H}),
        ),
        // Time before activation is excluded even inside the seven-day window.
        (
            vec![(-H, 25 * H, gap), (30 * H, 55 * H, offline)],
            json!({"window":"week","downMs":50*H,"platformMs":25*H}),
        ),
        (
            vec![(0, 25 * H, gap), (30 * H, 54 * H, outage::ROUTER_ENTRY)],
            json!({"window":"week","downMs":49*H,"platform":true}),
        ),
        (
            vec![
                (22 * H, 42 * H, offline),
                (42 * H, 72 * H, outage::ROUTER_RESTART),
            ],
            json!({"window":"continuous","downMs":50*H,"platformMs":30*H}),
        ),
    ];
    for (spans, mut facts) in cases {
        let (c, offer_id) = market();
        let ann = buyer("ann");
        let id = subscribed(&c, &ann, &offer_id, 30, start);
        for (from, to, reason) in spans {
            c.execute(
                "INSERT INTO share_daily_outages VALUES(?1,?2,?3,?4)",
                params![SHARE, start + from, start + to, reason],
            )
            .unwrap();
        }
        let before = wallet_of(&c, "ann").0;
        atomic(&c, |c| settle::exit(c, &ann, &id, at)).unwrap();
        settle::exit(&c, &ann, &id, at + 1).unwrap();
        let refund = 27 * (MONTH / 30);
        assert_eq!(wallet_of(&c, "ann").0 - before, refund);
        assert_paid_end(&c, "ann", "exit", refund);
        facts["at"] = json!(at);
        facts["cause"] = json!("outage");
        assert_eq!(exit_event(&c, &id), facts);
        let notice = "share_daily_ended";
        assert_eq!(
            interruptions::payload(&c, "ann", notice),
            json!({
                "role":"buyer","share":SHARE,"subscriptionId":id,"reason":"exit","refundUnits":units(refund)
            })
        );
        let seller = interruptions::payload(&c, "seller", notice);
        assert!(seller.get("at").is_none());
        client(&c, true, at + 2);
        let view = views::selling_detail(&c, &offer(&c, &offer_id).unwrap(), at + 2).unwrap();
        assert_eq!(view["subscriptions"], json!([]));
        let row = &view["departed"][0];
        assert_eq!(row["refundedUnits"], units(refund));
        assert_eq!(row["settling"], true);
        for key in ["cause", "window", "downMs", "platform", "platformMs"] {
            assert_eq!(seller.get(key), facts.get(key));
            assert_eq!(row.get(key), facts.get(key));
        }
    }
}

#[test]
fn only_the_original_seller_and_listing_can_read_a_departure() {
    let (c, first) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &first, 30, T);
    let ts = T + EXIT_MS;
    down(&c, T, Some(ts));
    atomic(&c, |c| settle::exit(c, &ann, &id, ts)).unwrap();
    client(&c, true, ts);
    alive(&c, ts);
    offers::set_status(&c, "seller", &first, "closed", ts).unwrap();
    let next = offers::create(&c, &seller(), SHARE, &TERMS, ts).unwrap();
    let page = views::selling(&c, "seller", ts).unwrap();
    let listed = |key: &str| {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == key)
            .unwrap()
    };
    assert_eq!(listed(&first)["departedIds"], json!([id]));
    assert_eq!(listed(&first)["departed30d"], 1);
    assert_eq!(listed(&next)["departedIds"], json!([]));
    assert_eq!(listed(&next)["departed30d"], 0);
    assert!(!page.to_string().contains(&ann.email));
    assert!(offers::owned(&c, "bob", &first).is_err());
    assert_eq!(views::selling(&c, "bob", ts).unwrap()["items"], json!([]));
    let own = offers::owned(&c, "seller", &first).unwrap();
    assert_eq!(
        views::selling_detail(&c, &own, ts).unwrap()["departed"][0]["id"],
        id
    );
    assert_eq!(
        views::selling_detail(&c, &offer(&c, &next).unwrap(), ts).unwrap()["departedTotal"],
        0
    );
    let candidate = &views::candidates(&c, "seller@example.org", None, ts).unwrap()[0];
    let evidence = views::evidence(&c, &id, ts).unwrap();
    let exit = evidence["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "exit")
        .unwrap();
    assert_eq!(
        exit["detail"],
        json!({"at":ts,"cause":"outage","window":"continuous","downMs":48 * HOUR_MS})
    );
    for view in [
        views::admin(&c).unwrap(),
        views::selling_offer(&c, &own, ts).unwrap(),
        views::client_sale(&c, candidate, &policy(&c).unwrap()).unwrap(),
        views::catalog(&c, Some(&ann), 30, None, ts).unwrap(),
        views::mine(&c, &ann, ts).unwrap(),
        views::buyer_detail(&c, "ann", &id, ts).unwrap(),
    ] {
        let text = view.to_string();
        for key in [
            "departed",
            "departedTotal",
            "departed30d",
            "departedIds",
            "cause",
            "platformMs",
            "earnedUnits",
            "settling",
        ] {
            assert!(!text.contains(&format!("\"{key}\":")), "{key}");
        }
    }
}

#[test]
fn an_old_exit_has_no_inferred_cause_and_only_applied_paid_orders_are_returned() {
    let (c, o) = market();
    let id = subscribed(&c, &buyer("ann"), &o, 30, T);
    orders::trial(&c, &buyer("bob"), &o, T).unwrap();
    client(&c, true, T);
    let end = T + HOUR_MS;
    event(&c, &id, "ann", "exit", json!({"at":end}), end).unwrap();
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended',ended_ms=?1,end_reason='exit'",
        params![end],
    )
    .unwrap();
    let failed = buy(&c, &buyer("bob"), &o, 30, end).unwrap();
    client(&c, false, end);
    client(&c, true, end);
    assert_eq!(status(&c, &failed), "ended");
    let detail = |ts| views::selling_detail(&c, &offer(&c, &o).unwrap(), ts).unwrap();
    let listed = |ts| views::selling(&c, "seller", ts).unwrap()["items"][0].clone();
    let old = detail(end + 90 * DAY_MS);
    assert_eq!(old["subscriptions"], json!([]));
    assert_eq!(old["departedTotal"], 1);
    assert_eq!(
        old["departed"],
        json!([{
            "id":id,"buyerEmail":"ann@example.org","startedMs":T,"endedMs":end,"dailyUsd":30,"whole":false,
            "reason":"exit","earnedUnits":"0","refundedUnits":"0","settling":true
        }])
    );
    assert_eq!(listed(end)["departed30d"], 1);
    assert_eq!(listed(end + 30 * DAY_MS + 1)["departed30d"], 0);
    assert_eq!(listed(end + 90 * DAY_MS)["departedIds"], json!([id]));
    assert_eq!(listed(end + 90 * DAY_MS + 1)["departedIds"], json!([]));
    let expired = detail(end + 90 * DAY_MS + 1);
    assert_eq!(expired["departed"], json!([]));
    assert!(!expired.to_string().contains("ann@example.org"));
}

#[test]
fn departures_count_people_before_limiting_and_keep_the_same_newest_fifty_ids() {
    let (c, o) = market();
    c.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<52)
        INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,
        buyer_email,provider_user_id,entitlement_id,status,created_ms,updated_ms,ended_ms,end_reason,current_daily_usd)
        SELECT 'sub'||i,'paid',?1,?2,'client-a',CASE i WHEN 1 THEN 'bob' ELSE 'ann' END,
          i||'@example.org','seller','ent'||i,'ended',?3,?4+i,?4+i,'cancelled',30 FROM n",
        params![o,SHARE,T-DAY_MS,T-100]).unwrap();
    c.execute("INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,period_seq,kind,
        daily_usd,rate_milli,first_day,days,amount_units,commission_bps,commission_version,request_key,status,
        created_ms,updated_ms,applied_ms,debit_journal_id)
        SELECT id,id,buyer_user_id,'seller',1,'base',30,50,?1,30,?2,0,1,id,'active',?3,?3,?3,id FROM share_daily_subscriptions",
        params![day_of(T)-1, MONTH,T-DAY_MS]).unwrap();
    let page = views::selling(&c.page(), "seller", T).unwrap();
    let detail = views::selling_detail(&c, &offer(&c, &o).unwrap(), T).unwrap();
    let ids: Vec<_> = detail["departed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["id"])
        .collect();
    assert_eq!(detail["departedTotal"], 52);
    assert_eq!(ids.len(), 50);
    assert_eq!(ids[0], "sub52");
    assert_eq!(ids[49], "sub3");
    assert_eq!(page["items"][0]["departed30d"], 2);
    assert_eq!(page["items"][0]["departedIds"], json!(ids));
}

#[test]
fn departed_income_sums_each_period_and_expansion_once_including_claims_and_covers() {
    let (c, o) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &o, 30, T);
    let next = (day_of(T) + 30) * DAY_MS;
    pass(&c, T + 27 * DAY_MS);
    pass(&c, next + 20_000);
    let ts = next + HOUR_MS;
    alive(&c, ts);
    let q = orders::expansion_quote(&c, &ann, &id, 60, ts).unwrap();
    orders::expand(&c, &ann, &id, &q.id, "key-expand-ledger", None, ts).unwrap();
    client(&c, true, ts);
    assert_eq!(lots(&c, &id).len(), 3);
    // Two lots on the same day. A full claim refund voids the cover on the
    // expansion only. The other lot retains a platform credit.
    c.execute("INSERT INTO share_daily_settlements(lot_id,subscription_id,day,fee_units,service_seconds,
        down_seconds,quota_usd,usage_source,refund_units,commission_units,payout,unlock_ms,settled_ms)
        SELECT id,subscription_id,first_day,100,86400,100,60,'none',20,10,
          CASE kind WHEN 'expand' THEN 'refunded' ELSE 'pending' END,?1,?1
        FROM share_daily_lots WHERE period_seq=2",params![ts]).unwrap();
    c.execute(
        "INSERT INTO share_daily_covers SELECT id,first_day,'seller',12,100,
        CASE kind WHEN 'expand' THEN 'void' ELSE 'pending' END,?1,NULL
        FROM share_daily_lots WHERE period_seq=2",
        params![ts],
    )
    .unwrap();
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended',ended_ms=?1,end_reason='cancelled'
        WHERE id=?2",
        params![ts, id],
    )
    .unwrap();
    let mut earned = 0;
    let mut refunded = 0;
    let mut days = 0;
    for (fee,back,cut,payout,cover) in rows(&c,
        "SELECT d.fee_units,d.refund_units,d.commission_units,d.payout,coalesce(x.cover_units,0)
         FROM share_daily_settlements d LEFT JOIN share_daily_covers x ON d.lot_id=x.lot_id AND d.day=x.day AND x.status!='void'
         WHERE d.subscription_id=?1",params![id],|r| Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,
             r.get::<_,i64>(2)?,r.get::<_,String>(3)?,r.get::<_,i64>(4)?)) ).unwrap() {
        let returned = if payout=="refunded" {fee} else {back};
        earned += fee-returned-if payout=="refunded" {0} else {cut}+cover;
        refunded += returned;
        days += 1;
    }
    assert!(days > 2);
    assert_eq!(refunded, 120);
    let detail = views::selling_detail(&c, &offer(&c, &o).unwrap(), ts).unwrap();
    let row = &detail["departed"][0];
    assert_eq!(row["startedMs"], T);
    assert_eq!(row["dailyUsd"], 60);
    assert_eq!(row["earnedUnits"], units(earned));
    assert_eq!(row["refundedUnits"], units(refunded));
    assert_eq!(row["settling"], true);
}

#[test]
fn departure_reads_use_subscription_period_event_and_ledger_indexes() {
    let (mut c, first) = market();
    let list = views::departed_list_sql();
    let plan = |sql: &str| {
        rows(
            &c,
            &format!("EXPLAIN QUERY PLAN {sql}"),
            params!["seller", T - 90 * DAY_MS, T, first, SHARE],
            |r| r.get::<_, String>(3),
        )
        .unwrap()
        .join("\n")
    };
    let summary = plan(&list);
    assert!(summary.contains("share_daily_record_seller"), "{summary}");
    assert!(summary.contains("share_daily_record_period"), "{summary}");
    let detail = plan(&views::departed_detail_sql());
    for name in [
        "idx_share_daily_sub_share",
        "share_daily_record_period",
        "idx_share_daily_event_subject",
        "idx_share_daily_settled_day",
        "sqlite_autoindex_share_daily_covers_1",
        "buyer_user_id=?",
    ] {
        assert!(detail.contains(name), "{detail}");
    }
    for n in 0..2 {
        if n == 1 {
            another(&c, T);
        }
        c.query_log = Some(Default::default());
        let page = views::selling(&c, "seller", T).unwrap();
        let log = c.query_log.take().unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), n + 1);
        assert_eq!(
            log.lock().unwrap().iter().filter(|q| **q == list).count(),
            1
        );
    }
    // Only this optional read pins that index. The rest of the page survives.
    c.execute_batch("DROP INDEX share_daily_record_seller")
        .unwrap();
    let page = views::selling(&c, "seller", T).unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    for item in page["items"].as_array().unwrap() {
        assert!(item.get("departedIds").is_none() && item.get("departed30d").is_none());
    }
}
