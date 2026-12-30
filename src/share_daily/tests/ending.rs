use super::*;
use crate::share_daily::ending::{current_tx, scan};

const KIND: &str = "share_daily_ending";

/// What the bound provider and its runtime report.
fn account(c: &Connection, share: &str, provider: Value, runtime: Value) {
    c.execute(
        "UPDATE shares SET app_providers_json=?2,app_runtimes_json=?3 WHERE share_id=?1",
        params![
            share,
            (!provider.is_null()).then(|| provider.to_string()),
            (!runtime.is_null()).then(|| runtime.to_string())
        ],
    )
    .unwrap();
}

fn ends(c: &Connection, share: &str, at: i64) {
    account(
        c,
        share,
        json!({"codex":[{"id":"p","app":"codex","name":"p","enabled":true,"subscriptionExpiresAt":time(at).unwrap()}]}),
        Value::Null,
    );
}

fn expires(c: &Connection, share: &str, at: &str) {
    c.execute(
        "UPDATE shares SET expires_at=?2 WHERE share_id=?1",
        params![share, at],
    )
    .unwrap();
}

fn candidate(c: &Connection, ts: i64) -> Value {
    views::candidates(c, "seller@example.org", None, ts).unwrap()[0].view["ending"].clone()
}

fn card(c: &Connection, id: &str, ts: i64) -> Value {
    views::selling_detail(c, &offer(c, id).unwrap(), ts).unwrap()["ending"].clone()
}

fn notice(c: &Connection) -> Value {
    let text: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox WHERE event_kind=?1 ORDER BY rowid DESC LIMIT 1",
            params![KIND],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn period_end(c: &Connection, id: &str) -> i64 {
    sub(c, id).unwrap().period_end().unwrap() * DAY_MS
}

#[test]
fn the_date_comes_from_the_bound_account_or_the_share_whichever_is_first() {
    let (c, _) = market();
    let at = |days: i64| time(T + days * DAY_MS).unwrap();
    let found = |kind: &str, days: i64| json!({"kind":kind,"atMs":T+days*DAY_MS});
    assert!(candidate(&c, T).is_null());

    // The runtime knows about a renewal before the provider list does, and
    // another provider of the same Client says nothing about this Share.
    let providers = json!({"codex":[
        {"id":"other","app":"codex","name":"o","enabled":true,"subscriptionExpiresAt":at(1)},
        {"id":"p","app":"codex","name":"p","enabled":true,"subscriptionExpiresAt":at(5)}
    ]});
    account(&c, SHARE, providers.clone(), Value::Null);
    assert_eq!(candidate(&c, T), found("account", 5));
    let runtime = json!({"codex":{"app":"codex","kind":"official","subscriptionExpiresAt":at(35),
        "quota":{"status":"ok","subscriptionPeriodEnd":at(2)}}});
    account(&c, SHARE, providers.clone(), runtime);
    assert_eq!(candidate(&c, T), found("account", 35));
    let quota = json!({"codex":{"app":"codex","kind":"official",
        "quota":{"status":"ok","subscriptionPeriodEnd":at(20)}}});
    account(&c, SHARE, providers, quota);
    assert_eq!(candidate(&c, T), found("account", 20));
    let provider = json!({"codex":[{"id":"p","app":"codex","name":"p","enabled":true,
        "subscriptionExpiresAt":"bad","quota":{"status":"ok","subscriptionPeriodEnd":at(7)}}]});
    account(&c, SHARE, provider, Value::Null);
    assert_eq!(candidate(&c, T), found("account", 7));
    let other = json!({"codex":[{"id":"other","app":"codex","name":"o","enabled":true,
        "subscriptionExpiresAt":at(1)}]});
    account(&c, SHARE, other, Value::Null);
    assert!(candidate(&c, T).is_null());

    // A billing period is not an expiry, and neither is an unreadable date.
    let devin = json!({"codex":{"app":"codex","kind":"official",
        "quota":{"status":"ok","planPeriodEndAt":at(4)}}});
    account(&c, SHARE, Value::Null, devin);
    assert!(candidate(&c, T).is_null());
    let bad = json!({"codex":{"app":"codex","kind":"official","subscriptionExpiresAt":"soon"}});
    account(&c, SHARE, Value::Null, bad);
    assert!(candidate(&c, T).is_null());

    for forever in ["2099-01-01T00:00:00Z", "2090-01-01T00:00:00Z", "never"] {
        expires(&c, SHARE, forever);
        assert!(candidate(&c, T).is_null(), "{forever}");
    }
    expires(&c, SHARE, &at(9));
    assert_eq!(candidate(&c, T), found("share", 9));
    ends(&c, SHARE, T + 12 * DAY_MS);
    assert_eq!(candidate(&c, T), found("share", 9));
    ends(&c, SHARE, T + 8 * DAY_MS);
    assert_eq!(candidate(&c, T), found("account", 8));
    // A date that has passed gives way to the one ahead.
    assert_eq!(candidate(&c, T + 8 * DAY_MS), found("share", 9));
    // Afterwards only the account is worth a refresh, and not for long.
    assert_eq!(candidate(&c, T + 10 * DAY_MS), found("account", 8));
    assert_eq!(candidate(&c, T + 11 * DAY_MS), found("account", 8));
    assert!(candidate(&c, T + 11 * DAY_MS + 1).is_null());
}

#[test]
fn only_buyers_who_paid_past_the_date_count_on_any_offer() {
    let (c, id) = market();
    orders::trial(&c, &buyer("bob"), &id, T).unwrap();
    client(&c, true, T);
    ends(&c, SHARE, T + HOUR_MS);
    assert!(card(&c, &id, T).is_null(), "a trial is not paid");
    account(&c, SHARE, Value::Null, Value::Null);
    let sid = subscribed(&c, &buyer("ann"), &id, 30, T);
    let end = period_end(&c, &sid);
    ends(&c, SHARE, end);
    assert!(card(&c, &id, T).is_null(), "served to the last minute");
    ends(&c, SHARE, end - DAY_MS);
    assert_eq!(card(&c, &id, T)["buyers"], 1);
    ends(&c, SHARE, end - 1);
    let one = json!({"kind":"account","atMs":end-1,"buyers":1,"lastEndMs":end});
    assert_eq!(card(&c, &id, T), one);
    for status in ["paused", "closed"] {
        offers::set_status(&c, "seller", &id, status, T).unwrap();
        assert_eq!(card(&c, &id, T), one, "{status}");
    }
    // A later listing of the same Share has buyers of its own.
    let owner = offers::Seller {
        id: "seller".into(),
        email: "seller@example.org".into(),
    };
    let next = offers::create(&c, &owner, SHARE, &TERMS, T).unwrap();
    assert!(card(&c, &next, T).is_null());
    c.execute(
        "UPDATE share_daily_subscriptions SET status='renewing' WHERE id=?1",
        params![sid],
    )
    .unwrap();
    assert_eq!(card(&c, &id, T), one);
    c.execute(
        "UPDATE share_daily_subscriptions SET status='closing' WHERE id=?1",
        params![sid],
    )
    .unwrap();
    assert!(card(&c, &id, T).is_null());
}

#[test]
fn delivery_recounts_buyers_updates_the_last_day_and_stops_when_all_leave() {
    let (c, id) = market();
    let month = subscribed(&c, &buyer("ann"), &id, 30, T);
    let week = subscribed(&c, &buyer("bob"), &id, 30, T);
    c.execute(
        "UPDATE share_daily_subscriptions SET period_days=7 WHERE id=?1",
        params![week],
    )
    .unwrap();
    expires(&c, SHARE, &time(T + DAY_MS).unwrap());
    scan(&c, T).unwrap();
    let p = notice(&c);
    assert_eq!(p["items"][0]["buyers"], 2);
    assert_eq!(p["items"][0]["lastEndMs"], period_end(&c, &month));
    let leave = |sid: &str| {
        c.execute(
            "UPDATE share_daily_subscriptions SET status='ended' WHERE id=?1",
            params![sid],
        )
        .unwrap();
        current_tx(&c, "seller", &p, T).unwrap()
    };
    let left = leave(&month).unwrap();
    assert_eq!(left["items"][0]["buyers"], 1);
    assert_eq!(left["items"][0]["lastEndMs"], period_end(&c, &week));
    assert!(leave(&week).is_none());
}

#[test]
fn only_the_seller_sees_the_date_and_the_buyers() {
    let (c, id) = market();
    let sid = subscribed(&c, &buyer("ann"), &id, 30, T);
    let shop = || views::catalog(&c, None, 30, None, T).unwrap();
    let mine = || views::mine(&c, &buyer("ann"), T).unwrap();
    let detail = || views::buyer_detail(&c, "ann", &sid, T).unwrap();
    let sale = || {
        let candidate = &views::candidates(&c, "seller@example.org", None, T).unwrap()[0];
        views::client_sale(&c, candidate, &policy(&c).unwrap()).unwrap()
    };
    let views = || [shop(), mine(), detail(), sale()];
    account(
        &c,
        SHARE,
        json!({"codex":[{"id":"p","app":"codex","name":"p","enabled":true}]}),
        Value::Null,
    );
    let before = views();
    ends(&c, SHARE, T + DAY_MS);
    assert!(!card(&c, &id, T).is_null() && !candidate(&c, T).is_null());
    let listed = views::selling(&c, "seller", T).unwrap();
    assert_eq!(listed["items"][0]["ending"]["buyers"], 1);
    let after = views();
    assert!(after == before, "nothing changed for anyone else");
    for view in after {
        let text = view.to_string();
        assert!(!text.contains("\"ending\"") && !text.contains("\"lastEndMs\""));
    }
}

#[test]
fn one_notice_three_days_ahead_and_a_new_one_only_for_a_new_date() {
    let (c, id) = market();
    subscribed(&c, &buyer("ann"), &id, 30, T);
    let end = T + 10 * DAY_MS;
    ends(&c, SHARE, end);
    let due = end - 3 * DAY_MS;
    scan(&c, due - MINUTE_MS).unwrap();
    assert_eq!(note_count(&c, "seller", KIND), 0);
    scan(&c, due).unwrap();
    assert_eq!(note_count(&c, "seller", KIND), 1);
    assert_eq!(note_count(&c, "ann", KIND), 0);
    let p = notice(&c);
    assert_eq!(p["role"], "provider");
    assert_eq!(p["shareId"], SHARE);
    assert_eq!(p["items"][0]["share"], SHARE);
    assert_eq!(p["items"][0]["atMs"], end);
    assert_eq!(p["items"][0]["buyers"], 1);
    // The same day reported a little differently is not a new date.
    ends(&c, SHARE, end + HOUR_MS);
    for ts in [due + HOUR_MS, due + DAY_MS, end - 1] {
        scan(&c, ts).unwrap();
        assert_eq!(note_count(&c, "seller", KIND), 1);
    }
    assert!(
        current_tx(&c, "seller", &p, due + HOUR_MS)
            .unwrap()
            .is_some()
    );
    assert!(current_tx(&c, "ann", &p, due + HOUR_MS).unwrap().is_none());
    assert!(
        current_tx(&c, "seller", &p, end + HOUR_MS)
            .unwrap()
            .is_none()
    );

    // Renewed: the waiting notice is dropped, and the next date gets its own.
    let renewed = T + 20 * DAY_MS;
    ends(&c, SHARE, renewed);
    assert!(
        current_tx(&c, "seller", &p, due + HOUR_MS)
            .unwrap()
            .is_none()
    );
    scan(&c, due + HOUR_MS).unwrap();
    assert_eq!(note_count(&c, "seller", KIND), 1);
    scan(&c, renewed - DAY_MS).unwrap();
    assert_eq!(note_count(&c, "seller", KIND), 2);
    // The account and the Share are different things to extend.
    expires(&c, SHARE, &time(renewed - HOUR_MS).unwrap());
    scan(&c, renewed - DAY_MS).unwrap();
    assert_eq!(note_count(&c, "seller", KIND), 3);
    assert_eq!(notice(&c)["items"][0]["kind"], "share");
}

#[test]
fn shares_that_end_on_one_day_share_a_notice_and_drop_out_one_by_one() {
    let (c, first) = market();
    let second = another(&c, T);
    let ann = subscribed(&c, &buyer("ann"), &first, 30, T);
    subscribed(&c, &buyer("bob"), &second, 30, T);
    let end = (day_of(T) + 5) * DAY_MS + HOUR_MS;
    ends(&c, SHARE, end);
    ends(&c, "share-b", end + HOUR_MS);
    let ts = end - DAY_MS;
    // A Share that cannot be read does not silence the rest.
    c.execute_batch(
        "INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,
           buyer_email,provider_user_id,entitlement_id,status,created_ms,updated_ms)
         SELECT 'broken','paid',offer_id,'share-0',installation_id,'bob','bob@example.org',provider_user_id,
           'broken','active',created_ms,updated_ms FROM share_daily_subscriptions LIMIT 1;",
    )
    .unwrap();
    share(&c, "share-0");
    c.execute(
        "UPDATE shares SET parallel_limit='many' WHERE share_id='share-0'",
        [],
    )
    .unwrap();
    assert!(crate::share_market::daily::share_tx(&c, "share-0").is_err());
    scan(&c, ts).unwrap();
    assert_eq!(note_count(&c, "seller", KIND), 1);
    let p = notice(&c);
    assert_eq!(p["items"].as_array().unwrap().len(), 2);
    assert_eq!(p["shareId"], SHARE);

    // One broken member must not block delivery to the others.
    c.execute(
        "UPDATE shares SET parallel_limit='bad' WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    let live = current_tx(&c, "seller", &p, ts).unwrap().unwrap();
    assert_eq!(live["shareId"], "share-b");
    c.execute(
        "UPDATE shares SET parallel_limit=8 WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended' WHERE id=?1",
        params![ann],
    )
    .unwrap();
    let left = current_tx(&c, "seller", &p, ts).unwrap().unwrap();
    assert_eq!(left["shareId"], "share-b");
    assert_eq!(left["items"].as_array().unwrap().len(), 1);
    // A restarted worker must remember the second Share even though the
    // original digest key was made from the first one.
    let path: String = c
        .query_row(
            "SELECT file FROM pragma_database_list WHERE name='main'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let restarted = Connection::open(path).unwrap();
    scan(&restarted, ts + HOUR_MS).unwrap();
    assert_eq!(note_count(&restarted, "seller", KIND), 1);
    drop(restarted);
    ends(&c, "share-b", end + 30 * DAY_MS);
    assert!(current_tx(&c, "seller", &p, ts).unwrap().is_none());
}

#[test]
fn a_seller_can_turn_the_reminder_off_and_the_hourly_pass_sends_it() {
    let (c, id) = market();
    let sid = subscribed(&c, &buyer("ann"), &id, 30, T);
    ends(&c, SHARE, T + DAY_MS);
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('seller',?1,0,?2)",
        params![KIND, time(T).unwrap()],
    )
    .unwrap();
    worker::sweep_for_test(&c, T);
    assert_eq!(note_count(&c, "seller", KIND), 0);
    c.execute("UPDATE market_notification_preferences SET enabled=1", [])
        .unwrap();
    worker::sweep_for_test(&c, T);
    assert_eq!(note_count(&c, "seller", KIND), 1);
    assert_eq!(status(&c, &sid), "active");
}
