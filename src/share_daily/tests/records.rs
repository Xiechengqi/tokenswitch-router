use super::*;

pub(super) fn history(c: &Connection, ts: i64) -> Value {
    json!(record::one(c, "seller", ts).unwrap())
}

#[test]
fn age_starts_with_settlement_and_an_expansion_does_not_double_delivery() {
    let (c, offer) = market();
    orders::trial(&c, &buyer("bob"), &offer, T).unwrap();
    client(&c, true, T);
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    let q = orders::expansion_quote(&c, &ann, &id, 60, T).unwrap();
    orders::expand(&c, &ann, &id, &q.id, "extra-key", None, T).unwrap();
    client(&c, true, T);
    let at = |day| history(&c, T + day * DAY_MS);
    assert!(at(10)["sellingDays"].is_null(), "nothing settled yet");
    pass(&c, T + WEEK_MS);
    assert!(at(6)["sellingDays"].is_null());
    assert_eq!(at(7)["sellingDays"], 7);
    assert_eq!(at(7)["deliveredDays"], 7);
    assert_eq!(at(7)["renewals"]["completed"], 0);
    assert_eq!(at(89)["deliveredDays"], 7);
    assert_eq!(at(90)["deliveredDays"], 6);
    assert_eq!(at(100)["deliveredDays"], 0);
    assert_eq!(at(100)["sellingDays"], 100);
    let unlisted = |day| record::provider_record(&c, "seller", T + day * DAY_MS, false).unwrap();
    assert!(unlisted(90).is_some());
    assert!(unlisted(100).is_none(), "selling age alone does not count");
}

#[test]
fn actual_periods_across_shares_and_the_five_period_threshold() {
    let (c, offer) = market();
    let other = another(&c, T);
    periods::weekly(&c, "ann", &offer, 30);
    let id = periods::weekly(&c, "bob", &offer, 30);
    orders::set_next(
        &c,
        &buyer("bob"),
        &id,
        0,
        None,
        sub(&c, &id).unwrap().revision,
        T,
    )
    .unwrap();
    subscribed(&c, &buyer("ann"), &other, 30, T);
    let periods = |day| history(&c, T + day * DAY_MS)["renewals"].clone();
    assert_eq!(periods(6)["completed"], 0);
    pass(&c, T + WEEK_MS);
    assert_eq!(history(&c, T + WEEK_MS)["deliveredDays"], 21);
    pass(&c, T + 2 * WEEK_MS);
    assert_eq!(
        periods(14),
        json!({"completed":3,"renewed":2,"percent":null,"sellerStopped":0})
    );
    pass(&c, T + 3 * WEEK_MS);
    pass(&c, T + 4 * WEEK_MS);
    assert_eq!(
        periods(28),
        json!({"completed":5,"renewed":4,"percent":80,"sellerStopped":0})
    );
    pass(&c, T + 30 * DAY_MS);
    assert_eq!(
        periods(30),
        json!({"completed":6,"renewed":5,"percent":83,"sellerStopped":0})
    );
    assert_eq!(periods(96)["completed"], 6);
    assert!(periods(97).is_null(), "only Ann remains in the window");
}

#[test]
fn no_opportunity_to_renew_is_reported_separately() {
    let (c, offer) = market();
    let ann = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let bob = subscribed(&c, &buyer("bob"), &offer, 30, T);
    renewal::decline(&c, "seller", &ann, true, T).unwrap();
    offers::update(
        &c,
        "seller",
        &offer,
        &offers::Terms {
            rate_milli: 60,
            ..TERMS
        },
        1,
        T,
    )
    .unwrap();
    let other = another(&c, T);
    subscribed(&c, &buyer("ann"), &other, 30, T);
    offers::set_status(&c, "seller", &other, "closed", T).unwrap();
    pass(&c, T + 27 * DAY_MS);
    let end = T + 30 * DAY_MS;
    pass(&c, end);
    assert_eq!(
        sub(&c, &ann).unwrap().end_reason.as_deref(),
        Some("seller_declined")
    );
    assert_eq!(
        sub(&c, &bob).unwrap().end_reason.as_deref(),
        Some("price_not_confirmed")
    );
    assert_eq!(
        history(&c, end)["renewals"],
        json!({"completed":0,"renewed":0,"percent":null,"sellerStopped":3})
    );
}

#[test]
fn claim_outcomes_use_first_reply_and_hide_a_single_claimant() {
    use market_claims::Action::*;
    let (c, offer) = market();
    let a = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let b = subscribed(&c, &buyer("bob"), &offer, 30, T);
    let ts = T + 3 * DAY_MS;
    pass(&c, ts);
    let refunds = |at| {
        record::forced_refunds(&c, ["seller"], at)
            .unwrap()
            .get("seller")
            .copied()
    };
    let open = |who: &str, sub: &str, day: i64| {
        atomic(&c, |c| {
            claims::open(c, &buyer(who), sub, day_of(T) + day, "slow", "", ts)
        })
        .unwrap()
    };
    let withdrawn = open("bob", &b, 0);
    Share
        .respond(&c, &withdrawn, "bob", Withdraw, "", ts)
        .unwrap();
    assert_eq!(history(&c, ts)["claims"]["total"], 0);
    assert_eq!(refunds(ts), Some(0));
    let refund = open("ann", &a, 0);
    assert_eq!(history(&c, ts)["claims"], json!({"pending":true}));
    assert_eq!(refunds(ts), None);
    Share
        .respond(&c, &refund, "seller", Refund, "", ts + HOUR_MS)
        .unwrap();
    assert_eq!(
        history(&c, ts + HOUR_MS)["claims"],
        json!({"pending":false})
    );
    assert_eq!(refunds(ts + HOUR_MS), None);
    for (day, hours, refund) in [(1, 2, true), (2, 4, false)] {
        let claim = open("bob", &b, day);
        Share
            .respond(
                &c,
                &claim,
                "seller",
                Decline,
                "as agreed",
                ts + hours * HOUR_MS,
            )
            .unwrap();
        claims::resolve(&c, "admin", &claim, refund, "", "declined", ts + DAY_MS).unwrap();
    }
    let timeout = open("ann", &a, 1);
    assert_eq!(
        history(&c, ts + DAY_MS)["claims"]["medianResponseMs"],
        2 * HOUR_MS
    );
    Share.tick(&c, &timeout, ts + 80 * HOUR_MS).unwrap();
    let expected = json!({"total":4,"sellerRefunds":1,"adminRefunds":1,"timeouts":1,
        "rejected":1,"medianResponseMs":3 * HOUR_MS});
    assert_eq!(history(&c, ts + 89 * DAY_MS)["claims"], expected);
    assert!(
        record::provider_record(&c, "seller", ts + 89 * DAY_MS, false)
            .unwrap()
            .is_some()
    );
    assert_eq!(refunds(ts + 89 * DAY_MS), Some(2));
    assert_eq!(history(&c, ts + 90 * DAY_MS)["claims"]["total"], 0);
    assert_eq!(refunds(ts + 90 * DAY_MS), Some(0));
}

#[test]
fn public_records_match_quotes_and_preview_without_exposing_people() {
    let (c, offer) = market();
    assert_eq!(
        code(buy(&c, &buyer("seller"), &offer, 30, T)),
        "DAILY_OWN_SHARE"
    );
    let a = periods::weekly(&c, "ann", &offer, 30);
    for n in 1..=5 {
        pass(&c, T + n * WEEK_MS);
    }
    let ts = T + 5 * WEEK_MS;
    let second = another(&c, ts);
    c.execute("UPDATE shares SET share_name='private@example.org'", [])
        .unwrap();
    let pool = pools::create(&c, &seller(), &group(), ts).unwrap();
    join(&c, "ann", &pool, 30, ts).unwrap();
    let batch = record::of(&c, ["seller", "other", "seller"], ts).unwrap();
    assert_eq!(batch.len(), 2);
    assert_eq!(json!(batch["other"])["deliveredDays"], 0);
    let expected = json!(batch["seller"]);
    assert_eq!(expected["deliveredDays"], 35);
    assert!(expected["renewals"].is_null(), "five renewals by one buyer");
    let catalog = views::catalog(&c, None, 30, None, ts).unwrap();
    let groups = pools::list(&c, None, ts).unwrap();
    assert_eq!(catalog["items"].as_array().unwrap().len(), 2);
    assert_eq!(groups["items"][0]["id"], pool);
    for public in [&catalog, &groups] {
        for item in public["items"].as_array().unwrap() {
            assert_eq!(item["sellerRecord"], expected);
        }
        let body = public.to_string();
        for private in [
            "@example.org",
            "\"ann\"",
            "\"seller\"",
            "buyerUserId",
            "buyerEmail",
            a.as_str(),
        ] {
            assert!(
                !body.contains(private),
                "private field in public view: {private}"
            );
        }
    }
    let q = orders::quote(&c, &buyer("bob"), &second, 30, 7, false, ts).unwrap();
    assert_eq!(json!(q)["sellerRecord"], expected);
    assert_eq!(
        pools::quote(&c, &buyer("bob"), &pool, 30, ts).unwrap()["sellerRecord"],
        expected
    );
    assert_eq!(
        views::selling(&c, "seller", ts).unwrap()["sellerRecord"],
        expected
    );
}

#[test]
fn seller_contacts_are_only_in_the_buyers_own_subscription() {
    let (c, offer_id) = market();
    let ann = buyer("ann");
    let bob = buyer("bob");
    let id = buy(&c, &ann, &offer_id, 30, T).unwrap();
    let card = |who: &Buyer| views::mine(&c, who, T).unwrap()["items"][0].clone();
    let empty = json!({"installationId":"client-a","contacts":[]});
    assert_eq!(card(&ann)["seller"], empty);
    crate::market_provider_contacts::seed_contacts(&c, "seller");
    let expected = json!({"installationId":"client-a",
        "contacts":[{"channel":"telegram","handle":"private_fixture"}]});
    assert_eq!(card(&ann)["seller"], expected); // pending
    assert!(card(&bob).is_null());
    for other in ["bob", "seller", "admin"] {
        assert!(views::buyer_detail(&c, other, &id, T).is_err());
    }
    client(&c, true, T);
    assert_eq!(card(&ann)["seller"], expected);
    assert_eq!(
        views::buyer_detail(&c, "ann", &id, T).unwrap()["seller"],
        expected
    );
    let trial = orders::trial(&c, &bob, &offer_id, T).unwrap();
    client(&c, true, T);
    assert_eq!(card(&bob)["seller"], expected);
    assert_eq!(
        views::buyer_detail(&c, "bob", &trial, T).unwrap()["seller"],
        expected
    );
    assert!(views::buyer_detail(&c, "bob", &id, T).is_err());

    let pool = pools::create(&c, &seller(), &group(), T).unwrap();
    let groups = pools::list(&c, Some(&ann), T).unwrap();
    assert_eq!(groups["items"][0]["id"], pool);
    for other in [
        views::selling(&c, "seller", T).unwrap(),
        views::selling_detail(&c, &offer(&c, &offer_id).unwrap(), T).unwrap(),
        views::evidence(&c, &id, T).unwrap(),
        views::admin(&c).unwrap(),
        views::catalog(&c, None, 30, None, T).unwrap(),
        views::catalog(&c, Some(&ann), 30, None, T).unwrap(),
        groups,
    ] {
        let text = other.to_string();
        assert!(!text.contains("\"seller\":") && !text.contains("private_fixture"));
    }
    assert!(total(&c, "SELECT count(*) FROM market_notification_outbox") > 0);
    assert_eq!(total(&c, "SELECT count(*) FROM market_notification_outbox
        WHERE payload_json LIKE '%private_fixture%' OR json_type(payload_json,'$.seller') IS NOT NULL"), 0);

    // Simulate pre-existing corruption despite the table's json_valid check.
    c.execute_batch(
        "PRAGMA ignore_check_constraints=ON;
        UPDATE market_provider_contacts SET contacts_json='{';
        PRAGMA ignore_check_constraints=OFF;",
    )
    .unwrap();
    assert_eq!(card(&ann)["seller"], empty);
    assert_eq!(
        views::buyer_detail(&c, "ann", &id, T).unwrap()["seller"],
        empty
    );
}

#[test]
fn contacts_follow_actual_end_and_unresolved_claims() {
    let (c, offer) = market();
    crate::market_provider_contacts::seed_contacts(&c, "seller");
    let ann = buyer("ann");
    let id = periods::weekly(&c, "ann", &offer, 30);
    orders::set_next(&c, &ann, &id, 0, None, sub(&c, &id).unwrap().revision, T).unwrap();
    let check = |ts, visible| {
        let list = views::mine_page(&c, &ann, ts).unwrap();
        let detail = views::buyer_page(&c, "ann", &id, ts).unwrap();
        for page in [&list, &detail] {
            assert_eq!(page.sellers.contains_key(&id), visible);
        }
        for view in [&list.view["items"][0], &detail.view] {
            assert_eq!(view.get("seller").is_some(), visible);
        }
    };
    check(T, true);
    let end = T + WEEK_MS;
    pass(&c, end);
    check(end, true);
    client(&c, true, end);
    assert_eq!(status(&c, &id), "ended");
    let cutoff = end + 14 * DAY_MS;
    check(cutoff, true);
    check(cutoff + 1, false);
    let claim = claims::open(&c, &ann, &id, day_of(end) - 1, "slow", "", end).unwrap();
    check(cutoff + 1, true);
    assert!(
        !views::evidence(&c, &id, end)
            .unwrap()
            .to_string()
            .contains("private_fixture")
    );
    Share
        .respond(
            &c,
            &claim,
            "seller",
            market_claims::Action::Refund,
            "",
            end + HOUR_MS,
        )
        .unwrap();
    check(cutoff + 1, false);
}
