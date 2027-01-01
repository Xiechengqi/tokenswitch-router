use super::*;

fn close(c: &Connection, id: &str, ts: i64) {
    offers::set_status(c, "seller", id, "closed", ts).unwrap();
}

fn relist(c: &Connection, terms: &offers::Terms, ts: i64) -> String {
    alive(c, ts);
    offers::create(c, &seller(), SHARE, terms, ts).unwrap()
}

fn stats(c: &Connection, id: &str, ts: i64) -> outage::Uptime {
    outage::offer_uptime(c, &offer(c, id).unwrap(), ts).unwrap()
}

fn shop(c: &Connection, ts: i64) -> Value {
    views::catalog(&c.page(), None, 30, None, ts).unwrap()["items"][0].clone()
}

#[test]
fn relisting_now_keeps_the_week_even_when_switching_to_a_whole_rental() {
    for terms in [TERMS, whole_share::PRICE] {
        let (c, old) = market();
        let ts = T + 2 * DAY_MS;
        alive(&c, ts);
        down(&c, T, Some(T + 12 * HOUR_MS));
        let before = shop(&c, ts);
        assert_eq!(before["watchedMs"], 2 * DAY_MS);
        assert_eq!(before["uptimeMilli"], 750);
        assert_eq!(
            before["uptimeDays"],
            json!([null, null, null, null, null, 500, 1000])
        );
        assert_eq!(before["steady"], false);

        close(&c, &old, ts);
        let new = relist(&c, &terms, ts);
        let after = shop(&c, ts);
        assert_eq!(after["id"], new);
        assert_eq!(after["whole"], terms.whole);
        let selling = views::selling(&c.page(), "seller", ts).unwrap();
        assert_eq!(selling["items"][0]["id"], new);
        assert_eq!(selling["items"][1]["id"], old);
        for key in ["watchedMs", "uptimeMilli", "uptimeDays", "steady"] {
            assert_eq!(before[key], after[key], "{key}");
            for item in selling["items"].as_array().unwrap() {
                assert_eq!(item[key], after[key], "{key}");
            }
        }
    }
}

#[test]
fn two_unlisted_days_and_the_router_gap_are_absent_from_shop_and_advice() {
    let (c, old) = market();
    let closed = T + DAY_MS;
    let back = closed + 2 * DAY_MS;
    down(&c, T, Some(T + 6 * HOUR_MS));
    outage::judge_for_test(&c, SHARE, None, None, 0, closed);
    close(&c, &old, closed);
    let new = relist(&c, &TERMS, back);
    outage::judge_for_test(&c, SHARE, None, None, 0, back);
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM share_daily_outages WHERE reason='router_gap'"
        ),
        1
    );
    let ts = back + listing_advice::IDLE_MS;
    alive(&c, ts);
    let item = shop(&c, ts);
    assert_eq!(item["watchedMs"], 4 * DAY_MS);
    assert_eq!(
        item["uptimeDays"],
        json!([null, 750, null, null, 1000, 1000, 1000])
    );
    assert_eq!(item["uptimeMilli"], 937);
    let listed = views::selling(&c.page(), "seller", ts).unwrap();
    assert_eq!(listed["items"][0]["id"], new);
    assert_eq!(
        listed["items"][0]["advice"]["reasons"][0],
        json!({"kind":"unsteady", "uptimeMilli":item["uptimeMilli"]})
    );
    let provider = supply::for_seller(&c.page(), "seller", ts, true).unwrap();
    assert_eq!(provider[0].uptime_milli, item["uptimeMilli"].as_i64());
}

#[test]
fn trial_and_paid_buyers_extend_observation_until_they_leave_without_double_counting() {
    for trial in [false, true] {
        let (c, old) = market();
        let ann = buyer("ann");
        let id = if trial {
            let id = orders::trial(&c, &ann, &old, T).unwrap();
            client(&c, true, T);
            id
        } else {
            subscribed(&c, &ann, &old, 30, T)
        };
        close(&c, &old, T + HOUR_MS);
        let left = T + 2 * HOUR_MS;
        down(&c, T + HOUR_MS, Some(T + 4 * HOUR_MS));
        let live = stats(&c, &old, left);
        assert_eq!((live.watched_ms, live.milli), (2 * HOUR_MS, Some(500)));
        c.execute(
            "UPDATE share_daily_subscriptions SET status='ended',ended_ms=?2 WHERE id=?1",
            params![id, left],
        )
        .unwrap();
        let new = relist(&c, &TERMS, T + 4 * HOUR_MS);
        let now = stats(&c, &new, T + 5 * HOUR_MS);
        assert_eq!((now.watched_ms, now.milli), (3 * HOUR_MS, Some(667)));
        assert_eq!(now.days[6], Some(667));
    }
}

#[test]
fn different_shares_and_new_owners_do_not_inherit_offers_or_subscriptions() {
    let (c, old) = market();
    subscribed(&c, &buyer("ann"), &old, 30, T);
    down(&c, T, Some(T + 2 * HOUR_MS));
    close(&c, &old, T + HOUR_MS);
    let back = T + 3 * HOUR_MS;
    let other = another(&c, back);
    c.execute(
        "UPDATE shares SET owner_email='bob@example.org' WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    let bob = offers::Seller {
        id: "bob".into(),
        email: buyer("bob").email,
    };
    let new = offers::create(&c, &bob, SHARE, &TERMS, back).unwrap();
    let page = views::catalog(&c.page(), None, 30, None, back + HOUR_MS).unwrap();
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    for id in [other, new] {
        let item = items.iter().find(|item| item["id"] == id).unwrap();
        assert_eq!(item["watchedMs"], HOUR_MS);
        assert_eq!(item["uptimeMilli"], 1000);
    }
}

#[test]
fn both_history_and_downtime_are_clipped_at_the_week_and_at_gaps() {
    let (c, old) = market();
    close(&c, &old, T + 2 * DAY_MS);
    let new = relist(&c, &TERMS, T + 3 * DAY_MS);
    down(&c, T + 12 * HOUR_MS, Some(T + 36 * HOUR_MS));
    down(&c, T + 2 * DAY_MS + HOUR_MS, Some(T + 3 * DAY_MS + HOUR_MS));
    let week = stats(&c, &new, T + 8 * DAY_MS);
    assert_eq!(week.watched_ms, 6 * DAY_MS);
    assert_eq!(week.milli, Some(910));
    assert_eq!(
        json!(week.days),
        json!([500, null, 958, 1000, 1000, 1000, 1000])
    );
}

#[test]
fn first_listing_keeps_the_original_rounding_and_each_bucket_needs_an_hour() {
    let (c, id) = market();
    down(&c, T, Some(T + 7 * MINUTE_MS));
    for minutes in [59, 60, 61] {
        let ms = minutes * MINUTE_MS;
        let now = stats(&c, &id, T + ms);
        let expected = (minutes >= 60).then_some(1000 - (7 * MINUTE_MS * 1000 + ms / 2) / ms);
        assert_eq!(now.watched_ms, ms);
        assert_eq!(now.milli, expected);
        assert_eq!(now.days[6], expected);
    }
    let (c, old) = market();
    close(&c, &old, T + 30 * MINUTE_MS);
    let back = T + DAY_MS + HOUR_MS;
    let new = relist(&c, &TERMS, back);
    let week = stats(&c, &new, back + 31 * MINUTE_MS);
    assert_eq!((week.watched_ms, week.milli), (61 * MINUTE_MS, Some(1000)));
    assert_eq!(week.days, [None; 7]);
}

#[test]
fn a_failed_history_read_falls_back_to_this_listing_and_checkout_still_works() {
    let (mut c, old) = market();
    close(&c, &old, T + DAY_MS);
    let back = T + 2 * DAY_MS;
    let new = relist(&c, &TERMS, back);
    down(&c, T, Some(T + DAY_MS));
    down(&c, back, Some(back + HOUR_MS));
    let ts = back + 2 * HOUR_MS;
    alive(&c, ts);
    c.execute("DROP INDEX idx_share_daily_offer_seller", [])
        .unwrap();
    let item = shop(&c, ts);
    assert_eq!(item["watchedMs"], 2 * HOUR_MS);
    assert_eq!(item["uptimeMilli"], 500);
    assert_eq!(item["uptimeDays"][6], 500);
    c.query_log = Some(Default::default());
    assert_eq!(
        views::selling(&c.page(), "seller", ts).unwrap()["items"][0]["uptimeMilli"],
        500
    );
    let log = c.query_log.take().unwrap();
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|sql| sql.as_str() == outage::WATCHED_OFFERS)
            .count(),
        1
    );
    buy(&c, &buyer("ann"), &new, 30, ts).unwrap();
}

#[test]
fn catalog_and_selling_read_each_history_once_for_one_or_many_listings() {
    let counts = |size: usize| {
        let (mut c, _) = market();
        for n in 1..size {
            let name = format!("extra-{n}");
            share(&c, &name);
            offers::create(&c, &seller(), &name, &TERMS, T).unwrap();
        }
        let ts = T + 3 * DAY_MS;
        alive(&c, ts);
        c.query_log = Some(Default::default());
        let log = c.query_log.as_ref().unwrap();
        [false, true].map(|selling| {
            log.lock().unwrap().clear();
            // Start each page with a cold speed cache.
            let page = if selling {
                views::selling(&c.page(), "seller", ts + MINUTE_MS).unwrap()
            } else {
                views::catalog(&c.page(), None, 30, None, ts).unwrap()
            };
            assert_eq!(page["items"].as_array().unwrap().len(), size);
            let sql = log.lock().unwrap();
            for query in [outage::WATCHED_OFFERS, outage::WATCHED_SUBS] {
                assert_eq!(
                    sql.iter().filter(|s| s.as_str() == query).count(),
                    1,
                    "{query}"
                );
            }
            sql.len()
        })
    };
    assert_eq!(counts(1), counts(8));
}

#[test]
fn observation_queries_seek_by_seller_and_share_including_closed_history() {
    let (c, _) = market();
    for (query, key, seek) in [
        (
            outage::WATCHED_OFFERS,
            "seller",
            "SEARCH share_daily_offers USING INDEX idx_share_daily_offer_seller (provider_user_id=?)",
        ),
        (
            outage::WATCHED_SUBS,
            SHARE,
            "SEARCH share_daily_subscriptions USING INDEX idx_share_daily_sub_share (share_id=?)",
        ),
    ] {
        let plan = rows(
            &c,
            &format!("EXPLAIN QUERY PLAN {query}"),
            params![json!([key]).to_string(), T - WEEK_MS, T],
            |r| r.get::<_, String>(3),
        )
        .unwrap()
        .join("\n");
        assert!(
            plan.contains(seek) && !plan.contains("SCAN share_daily_"),
            "{plan}"
        );
    }
}
