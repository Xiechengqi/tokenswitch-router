use super::*;
use routing::Snapshot;
use std::collections::VecDeque;

fn seller() -> Seller {
    Seller {
        id: "seller".into(),
        email: "seller@example.org".into(),
    }
}

fn request(start: i64, minutes: i64) -> Create {
    Create {
        client_id: "client-a".into(),
        request_key: "schedule-0001".into(),
        start_ms: start,
        duration_minutes: minutes,
        reason: "network".into(),
    }
}

fn count(c: &Connection, who: &str, action: &str) -> i64 {
    c.query_row(
        "SELECT count(*) FROM market_notification_outbox WHERE event_kind='market_maintenance'
        AND recipient_user_id=?1 AND payload_json->>'action'=?2",
        params![who, action],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn a_platform_outage_cannot_make_the_owners_plan_overdue() {
    let (c, ts) = super::super::tests::maintenance_market();
    let end = ts + HOUR_MS;
    c.execute("INSERT INTO market_maintenance(id,installation_id,seller,request_key,start_ms,end_ms,reason,status,created_ms,updated_ms)
        VALUES('plan','client-a','seller','planned-work',?1,?2,'upgrade','open',?1,?1)",params![ts,end]).unwrap();
    c.execute(
        "INSERT INTO share_daily_outages VALUES('share-a',?1,NULL,'share_offline')",
        params![ts],
    )
    .unwrap();
    assert_eq!(api::plan(&c, "client-a", end).unwrap()["overdue"], true);
    for cause in outage::PLATFORM_REASONS {
        c.execute("UPDATE share_daily_outages SET reason=?1", params![cause])
            .unwrap();
        assert!(api::plan(&c, "client-a", end).unwrap().is_null());
    }
}

#[test]
fn maintenance_opt_out_skips_the_bell_even_with_outage_notices_enabled() {
    let (c, ts) = super::super::tests::maintenance_market();
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('cat','market_maintenance',0,?1)",
        params![time(ts).unwrap()],
    )
    .unwrap();
    create(&c, &seller(), request(ts + 4 * DAY_MS, 60), ts).unwrap();
    assert_eq!(count(&c, "cat", "scheduled"), 0);
    assert_eq!(count(&c, "renter", "scheduled"), 1);
}

#[test]
fn combine_paid_shares_seats_and_leases_respect_preferences_and_limit_edits() {
    let (c, ts) = super::super::tests::maintenance_market();
    let at = time(ts).unwrap();
    // New sales are refused on a leased Client; this seat stands for an older one.
    c.execute("DROP TRIGGER online_client_share_listing_lock", [])
        .unwrap();
    c.execute("INSERT INTO share_market_listings(id,share_id,installation_id,owner_user_id,owner_email,status,created_at,updated_at)
        VALUES('old','old-seat','client-a','seller','seller@example.org','active',?1,?1)",params![at]).unwrap();
    c.execute("INSERT INTO share_market_seats(id,listing_id,position,status,token_period_json,created_at,updated_at)
        VALUES('seat','old',1,'occupied','{}',?1,?1)",params![at]).unwrap();
    c.execute("INSERT INTO share_market_subscriptions(id,seat_id,listing_id,share_id,installation_id,entitlement_id,
        owner_user_id,owner_email,renter_user_id,renter_email,status,token_period_json,daily_rate_minor,offer_revision,created_at,updated_at)
        VALUES('old-sub','seat','old','old-seat','client-a','old-access','seller','seller@example.org',
        'cat','cat@example.org','active_postpaid','{}',50,1,?1,?1)",params![at]).unwrap();
    c.execute("UPDATE shares SET subdomain='public-seat',share_name='private label' WHERE share_id='old-seat'",[]).unwrap();
    let scheduled = ts + 5 * DAY_MS;
    let id = create(&c, &seller(), request(scheduled, 60), ts).unwrap();
    assert_eq!(
        create(&c, &seller(), request(scheduled, 60), ts).unwrap(),
        id
    );
    assert_eq!(
        notices::impact(&c, "client-a", ts).unwrap(),
        json!({"buyers":1,"shares":3,"tenants":1,"tokens":0})
    );
    for (who, n) in [("cat", 1), ("renter", 1), ("ann", 0), ("seller", 0)] {
        assert_eq!(count(&c, who, "scheduled"), n);
    }
    let raw: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox
        WHERE recipient_user_id='cat' AND event_kind='market_maintenance'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let p: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(p["items"].as_array().unwrap().len(), 3);
    assert!(copy(&p, false).unwrap().en.contains("public-seat"));
    assert!(!raw.contains("private label") && !raw.contains('@') && !raw.contains("client-a"));
    for (rev, day, n) in [(1, 0, 1), (2, 0, 2), (3, 0, 2), (4, 1, 3), (5, 1, 3)] {
        edit(
            &c,
            &seller(),
            &id,
            rev,
            Edit::Reschedule(scheduled + rev * HOUR_MS, 30),
            ts + day * DAY_MS,
        )
        .unwrap();
        for who in ["cat", "renter"] {
            assert_eq!(count(&c, who, "changed"), n);
        }
    }
    // The last edit was silent, so one reminder with the new time stays due.
    let due: Option<i64> = c
        .query_row("SELECT remind_ms FROM market_maintenance", [], |r| r.get(0))
        .unwrap();
    assert_eq!(due, Some(scheduled + 4 * HOUR_MS));
    // A new start within the hour is announced whatever the limit.
    let soon = ts + DAY_MS;
    edit(
        &c,
        &seller(),
        &id,
        6,
        Edit::Reschedule(soon + 30 * MINUTE_MS, 30),
        soon,
    )
    .unwrap();
    assert_eq!(count(&c, "cat", "changed"), 4);
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('cat','share_daily_down',0,?1)",
        params![at],
    )
    .unwrap();
    edit(&c, &seller(), &id, 7, Edit::Cancel, ts + DAY_MS).unwrap();
    assert_eq!(count(&c, "cat", "cancelled"), 0);
    assert_eq!(count(&c, "renter", "cancelled"), 1);
    assert!(api::plan(&c, "client-a", ts).unwrap().is_null());
}

#[test]
fn reminder_survives_restart_and_the_dispatch_snapshot_only_changes_new_requests() {
    let (c, ts) = super::super::tests::maintenance_market();
    let at = ts + 4 * DAY_MS;
    let id = create(&c, &seller(), request(at, 60), ts).unwrap();
    assert!(view(&c, "client-a", ts, None, None).unwrap().is_none());
    assert!(
        view(&c, "client-a", ts + DAY_MS, None, None)
            .unwrap()
            .is_some()
    );
    advance(&c, at - HOUR_MS - 1).unwrap();
    assert_eq!(count(&c, "cat", "reminder"), 0);
    for t in [at - HOUR_MS, at - 1, at, at + 1] {
        advance(&c, t).unwrap();
    }
    assert_eq!(count(&c, "cat", "scheduled"), 1);
    assert_eq!(count(&c, "cat", "reminder"), 1);
    let loaded = Snapshot::load(&c, at, &Snapshot::default()).unwrap();
    let names = ["share-a", "elsewhere", "extra-1", "third"];
    let dispatch = |cache: &Snapshot, t, n| {
        let mut order: VecDeque<_> = (0..n).collect();
        let mut sticky = Some(0);
        let from = cache.defer(&mut order, &mut sticky, |i| names[i], t);
        (Vec::from(order), sticky, from)
    };
    assert_eq!(dispatch(&loaded, at - 1, 4).0, [0, 1, 2, 3]);
    assert_eq!(dispatch(&loaded, at, 4), (vec![1, 3, 0, 2], None, Some(0)));
    assert_eq!(dispatch(&loaded, at, 1), (vec![0], Some(0), None));
    // A healthy but maintained Share stays behind the unfinished alternative.
    let answers = crate::route_answers::RouteAnswers::default();
    answers.defer_for_test("rule", names[1]);
    let mut order = VecDeque::from([1, 0]);
    let mut sticky = Some(1);
    answers.defer(
        "rule",
        None,
        &mut order,
        &mut sticky,
        &Default::default(),
        |i| names[i],
    );
    assert_eq!((order[0], sticky), (0, None));
    loaded.defer(&mut order, &mut sticky, |i| names[i], at);
    assert_eq!(order, [1, 0]);
    // Even an exhausted alternative ranks ahead of active maintenance.
    answers.defer(
        "rule",
        None,
        &mut order,
        &mut sticky,
        &std::collections::HashSet::from([names[1]]),
        |i| names[i],
    );
    assert_eq!(order, [0, 1]);
    loaded.defer(&mut order, &mut sticky, |i| names[i], at);
    assert_eq!(order, [1, 0]);
    assert_eq!(dispatch(&loaded, at + HOUR_MS, 4).0, [0, 1, 2, 3]);
    assert!(!loaded.switched("client-a", "cat"));
    loaded.redirected("share-a", "elsewhere", "cat", at);
    assert!(loaded.switched("client-a", "cat") && !loaded.switched("client-a", "bob"));
    edit(&c, &seller(), &id, 1, Edit::Finish, at + MINUTE_MS).unwrap();
    let next = Snapshot::load(&c, at + MINUTE_MS, &loaded).unwrap();
    assert_eq!(dispatch(&next, at + MINUTE_MS, 4).0, [0, 1, 2, 3]);
    assert_eq!(dispatch(&loaded, at, 4).0, [1, 3, 0, 2]);
}

#[test]
fn owner_only_revision_guards_duration_limits_and_invalidation() {
    let (c, ts) = super::super::tests::maintenance_market();
    let other = Seller {
        id: "cat".into(),
        email: "cat@example.org".into(),
    };
    let at = ts + 14 * DAY_MS;
    assert!(matches!(
        create(&c, &other, request(at, 15), ts),
        Err(AppError::NotFound(_))
    ));
    for (start, min) in [(at + 1, 60), (ts - 1, 60), (ts, 45), (ts, 0)] {
        assert!(create(&c, &seller(), request(start, min), ts).is_err());
    }
    let mut bad = request(at, 60);
    bad.reason = "free text".into();
    assert!(create(&c, &seller(), bad, ts).is_err());
    let id = create(&c, &seller(), request(at, 240), ts).unwrap();
    let mut second = request(ts, 15);
    second.request_key = "schedule-0002".into();
    assert!(create(&c, &seller(), second, ts).is_err());
    assert!(matches!(
        edit(&c, &other, &id, 1, Edit::Cancel, ts),
        Err(AppError::NotFound(_))
    ));
    assert!(edit(&c, &seller(), &id, 2, Edit::Cancel, ts).is_err());
    assert!(edit(&c, &seller(), &id, 1, Edit::Extend(60), ts).is_err());
    assert!(edit(&c, &seller(), &id, 1, Edit::Cancel, at).is_err());
    assert!(edit(&c, &seller(), &id, 1, Edit::Extend(480), at).is_err());
    edit(&c, &seller(), &id, 1, Edit::Extend(60), at).unwrap();
    assert!(edit(&c, &seller(), &id, 2, Edit::Extend(15), at).is_err());
    assert_eq!(
        api::plan(&c, "client-a", at).unwrap()["endMs"],
        at + 5 * HOUR_MS
    );
    c.execute("DROP TRIGGER online_client_owner_lock", [])
        .unwrap();
    c.execute("UPDATE installations SET owner_email='new@example.org'", [])
        .unwrap();
    assert!(api::plan(&c, "client-a", at).unwrap().is_null());
    assert!(edit(&c, &seller(), &id, 2, Edit::Finish, at).is_err());
}

#[test]
fn quiet_windows_match_independent_sql_and_ignore_old_requests_and_probes() {
    let c = crate::test_support::database().unwrap();
    let ts = 21_000 * DAY_MS;
    let log = |at: i64, probe: bool| {
        c.execute("INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
            app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,
            cache_creation_tokens,is_streaming,created_at,is_health_check)
            VALUES(?1,'machine','s','s','p','p','codex','m','m',200,1,1,1,0,0,0,?2,?3)",
            params![at.to_string(),at/1000,probe]).unwrap();
    };
    for day in [1, 2, 8] {
        log(ts - day * DAY_MS, false);
    }
    log(ts - 3 * DAY_MS, true);
    assert!(api::quiet(&c, "machine", 330, ts).unwrap().is_null());
    for min in (0..1440).step_by(30) {
        log(ts - 4 * DAY_MS + min * MINUTE_MS, false);
    }
    let suggested = api::quiet(&c, "machine", 330, ts).unwrap();
    for duration in DURATIONS {
        let expected:i64=c.query_row("WITH RECURSIVE starts(m) AS (VALUES(0) UNION ALL SELECT m+1 FROM starts WHERE m<1439)
            SELECT m FROM starts ORDER BY (SELECT count(*) FROM share_request_logs WHERE installation_id='machine'
            AND is_health_check=0 AND created_at>=?1 AND created_at<?2 AND ((created_at/60+330-m+1440)%1440)<?3),m LIMIT 1",
            params![(ts-WEEK_MS)/1000,ts/1000,duration],|r|r.get(0)).unwrap();
        assert_eq!(suggested[duration.to_string()], expected);
    }
}

#[test]
fn tomorrow_is_not_more_than_a_day_and_empty_clients_can_schedule() {
    let c = crate::test_support::database().unwrap();
    let ts = 21_000 * DAY_MS;
    let at = time(ts).unwrap();
    c.execute("INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,owner_email,owner_verified_at)
        VALUES('client-a','public','linux','1',?1,?1,'test','seller@example.org',?1)",params![at]).unwrap();
    let id = create(&c, &seller(), request(ts + DAY_MS, 15), ts).unwrap();
    assert_eq!(
        notices::impact(&c, "client-a", ts).unwrap(),
        json!({"buyers":0,"shares":0,"tenants":0,"tokens":0})
    );
    assert!(
        exists(
            &c,
            "SELECT remind_ms IS NULL FROM market_maintenance WHERE id=?1",
            params![id]
        )
        .unwrap()
    );
    c.execute("DELETE FROM installations WHERE id='client-a'", [])
        .unwrap();
    assert!(
        exists(
            &c,
            "SELECT status='void' FROM market_maintenance WHERE id=?1",
            params![id]
        )
        .unwrap()
    );
}
