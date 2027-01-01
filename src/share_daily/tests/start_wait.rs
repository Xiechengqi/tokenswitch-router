use super::*;
use order_failures::{refunded, reopen};

const START: i64 = (T / DAY_MS + 1) * DAY_MS;
const ALERT: i64 = START + 10 * MINUTE_MS;
const END: i64 = START + DAY_MS;
const WAITING: &str = "share_daily_order_waiting";
const PAUSED: &str = "share_daily_paused";

fn reserve_tomorrow(c: &Connection, offer: &str, daily: i64) -> String {
    let who = buyer("ann");
    let q = orders::quote(c, &who, offer, daily, 30, true, T).unwrap();
    atomic(c, |c| orders::purchase(c, &who, &q.id, "tomorrow", T)).unwrap()
}

// Fix just this pass's availability verdict. The worker still selects and
// executes every job, including the timeout pass after Begin.
fn tick(c: &Connection, share: &str, reason: Option<&str>, ts: i64) {
    outage::judge_for_test(c, share, reason, None, 0, ts);
    worker::sweep_for_test(c, ts);
}

fn payload(c: &Connection, user: &str, kind: &str) -> Value {
    let data: String = c.query_row(
        "SELECT payload_json FROM market_notification_outbox WHERE recipient_user_id=?1 AND event_kind=?2",
        params![user,kind], |r| r.get(0)).unwrap();
    serde_json::from_str(&data).unwrap()
}

fn cancel(c: &Connection, user: &str, id: &str, ts: i64) -> Result<()> {
    atomic(c, |c| starts::cancel(c, &buyer(user), id, ts))
}

fn conflict_409(result: Result<()>) {
    assert!(matches!(
        result,
        Err(AppError::Coded {
            status: StatusCode::CONFLICT,
            code: "DAILY_NOT_WAITING",
            ..
        })
    ));
}

#[test]
fn recovery_keeps_the_hold_and_capacity_then_charges_once_for_thirty_full_days() {
    for (reason, resume) in [
        (outage::OFFLINE, START + HOUR_MS),
        (outage::ROUTER_ENTRY, END + HOUR_MS),
    ] {
        let (c, offer) = market();
        let id = reserve_tomorrow(&c, &offer, 30);
        pause_rentals(&c);
        tick(&c, SHARE, Some(reason), START);
        tick(&c, SHARE, Some(reason), resume - 1);
        let before = open_lot(&c, &id).unwrap().unwrap();
        assert_eq!(before.status, "scheduled");
        assert_eq!(before.deadline, None);
        assert_eq!(sold(&c, SHARE).unwrap(), 30);
        assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, MONTH));
        assert_eq!(
            total(&c, "SELECT COUNT(*) FROM share_control_operations"),
            0
        );
        assert_eq!(total(&c, "SELECT COUNT(*) FROM share_daily_settlements"), 0);
        let restarted = reopen(&c);
        tick(&restarted, SHARE, None, resume);
        tick(&restarted, SHARE, None, resume + MINUTE_MS);
        assert_eq!(
            lot(&c, &before.id).unwrap().deadline,
            Some(resume + 10 * MINUTE_MS)
        );
        assert_eq!(client(&c, true, resume + MINUTE_MS), ["upsert 30000000"]);
        assert!(client(&restarted, true, resume + MINUTE_MS).is_empty());
        let s = sub(&c, &id).unwrap();
        assert_eq!(s.first_day, Some(day_of(resume)));
        assert_eq!(renewal::end_ms(&s), (day_of(resume) + 30) * DAY_MS);
        assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, 0));
        assert_eq!(note_count(&c, "ann", "share_daily_started"), 1);
        assert_eq!(note_count(&c, "seller", "share_daily_sold"), 1);
        sound(&c);
    }
}

#[test]
fn offline_expiry_ends_without_client_and_reports_one_failure_per_side() {
    let (c, offer_id) = market();
    let id = reserve_tomorrow(&c, &offer_id, 30);
    for ts in [START, END - 1] {
        tick(&c, SHARE, Some(outage::OFFLINE), ts);
        assert_eq!(status(&c, &id), "pending");
    }
    tick(&c, SHARE, Some(outage::OFFLINE), END);
    atomic(&c, |c| starts::wait(c, &id, END + 1)).unwrap();
    conflict_409(cancel(&c, "ann", &id, END));
    refunded(&c, &id, "start_unavailable");
    assert_eq!(status(&c, &id), "ended");
    assert_eq!(sold(&c, SHARE).unwrap(), 0);
    assert_eq!(
        total(&c, "SELECT COUNT(*) FROM share_control_operations"),
        0
    );
    assert_eq!(total(&c, "SELECT COUNT(*) FROM share_daily_settlements"), 0);
    assert_eq!(
        payload(&c, "ann", "share_daily_failed")["reason"],
        "start_unavailable"
    );
    assert_eq!(
        payload(&c, "seller", "share_daily_order_failed")["reason"],
        "start_unavailable"
    );
    assert_eq!(
        views::selling_detail(&c, &offer(&c, &offer_id).unwrap(), END).unwrap()["orderFailure"]["reason"],
        "start_unavailable"
    );
}

#[test]
fn platform_wait_has_no_deadline_or_seller_notice_and_the_buyer_can_still_cancel() {
    let (c, offer) = market();
    let id = reserve_tomorrow(&c, &offer, 30);
    for ts in [START, ALERT, END, END + DAY_MS] {
        tick(&c, SHARE, Some(outage::ROUTER_ENTRY), ts);
    }
    let p = payload(&c, "ann", PAUSED);
    assert!(p["deadlineMs"].is_null());
    assert!(renewal_plan::current_tx(&c, "ann", PAUSED, &p, END).unwrap());
    assert_eq!(note_count(&c, "ann", PAUSED), 1);
    assert_eq!(note_count(&c, "seller", WAITING), 0);
    assert_eq!(wallet_of(&c, "ann").1, MONTH);
    cancel(&c, "ann", &id, END + DAY_MS).unwrap();
    assert!(!renewal_plan::current_tx(&c, "ann", PAUSED, &p, END + DAY_MS).unwrap());
    assert_eq!(status(&c, &id), "ended");
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    assert_eq!(note_count(&c, "ann", "share_daily_failed"), 0);
    assert_eq!(note_count(&c, "seller", "share_daily_order_failed"), 0);
    sound(&c);
}

#[test]
fn only_the_buyer_can_cancel_once_and_a_stale_begin_cannot_reopen_it() {
    let (c, offer) = market();
    let id = reserve_tomorrow(&c, &offer, 30);
    conflict_409(cancel(&c, "ann", &id, START - 1));
    tick(&c, SHARE, Some(outage::OFFLINE), START);
    conflict_409(cancel(&c, "bob", &id, START));
    conflict_409(cancel(&c, "ann", "missing", START));
    cancel(&c, "ann", &id, START).unwrap();
    conflict_409(cancel(&c, "ann", &id, START));
    pass(&c, START + 1);
    atomic(&c, |c| starts::begin(c, &id, START + 1)).unwrap();
    atomic(&c, |c| retire_share_tx(c, SHARE, "share_deleted", END)).unwrap();
    assert_eq!(
        sub(&c, &id).unwrap().end_reason.as_deref(),
        Some("start_cancelled")
    );
    assert_eq!(
        total(
            &c,
            "SELECT COUNT(*) FROM share_daily_events WHERE kind='lot_failed'"
        ),
        1
    );
    assert_eq!(
        total(&c, "SELECT COUNT(*) FROM share_control_operations"),
        0
    );
    assert_eq!(note_count(&c, "ann", "share_daily_failed"), 0);
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    sound(&c);
}

#[test]
fn cancellation_and_recovery_on_two_connections_have_one_winner() {
    let (c, offer) = market();
    let id = reserve_tomorrow(&c, &offer, 30);
    tick(&c, SHARE, Some(outage::OFFLINE), START);
    outage::judge_for_test(&c, SHARE, None, None, 0, ALERT);
    let other = reopen(&c);
    other.execute_batch("PRAGMA busy_timeout=5000").unwrap();
    c.execute_batch("PRAGMA busy_timeout=5000").unwrap();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let gate = &barrier;
        let order = id.clone();
        let recovering = scope.spawn(move || {
            gate.wait();
            atomic(&other, |c| starts::begin(c, &order, ALERT)).unwrap();
        });
        barrier.wait();
        let result = cancel(&c, "ann", &id, ALERT);
        recovering.join().unwrap();
        if result.is_ok() {
            assert!(client(&c, true, ALERT).is_empty());
            assert_eq!(status(&c, &id), "ended");
            assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
        } else {
            conflict_409(result);
            assert_eq!(client(&c, true, ALERT), ["upsert 30000000"]);
            assert_eq!(status(&c, &id), "active");
            assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, 0));
        }
    });
    conflict_409(cancel(&c, "ann", &id, ALERT));
    assert_eq!(
        total(
            &c,
            "SELECT COUNT(*) FROM share_daily_events WHERE kind IN ('lot_failed','lot_started')"
        ),
        1
    );
    sound(&c);
}

#[test]
fn group_waits_together_notifies_once_across_flaps_and_restart_then_releases_on_deletion() {
    let (c, _) = market();
    let pool = pools::create(&c, &seller(), &group(), T).unwrap();
    join(&c, "ann", &pool, 30, T).unwrap();
    join(&c, "bob", &pool, 60, T).unwrap();
    let share = "pool-share";
    delivered(&c, share, "ChatGPT Pro 20x", T);
    atomic(&c, |c| pools::bind(c, &seller(), &pool, share, None, T)).unwrap();
    let reason = Some("runtime_stale");
    tick(&c, share, reason, START);
    tick(&c, share, reason, ALERT - 1);
    assert_eq!(note_count(&c, "ann", PAUSED), 0);
    assert_eq!(note_count(&c, "seller", WAITING), 0);
    tick(&c, share, reason, ALERT);
    let p = payload(&c, "seller", WAITING);
    assert_eq!(p["count"], 2);
    assert_eq!(p["amountUnits"], units(3 * MONTH));
    assert_eq!(p["deadlineMs"], END);
    assert_eq!(p["offline"], false);
    let buyer_notice = payload(&c, "ann", PAUSED);
    assert_eq!(buyer_notice["amountUnits"], units(MONTH));
    assert_eq!(buyer_notice["days"], 30);
    assert_eq!(buyer_notice["deadlineMs"], END);
    assert!(buyer_notice.get("count").is_none());
    let ann = views::mine(&c, &buyer("ann"), ALERT).unwrap();
    assert_eq!(ann["items"][0]["outageReason"], "account");
    assert!(!ann.to_string().contains("runtime_stale"));
    assert!(!ann.to_string().contains("orderWaiting"));
    assert!(
        views::buyer_detail(
            &c,
            "bob",
            buyer_notice["subscriptionId"].as_str().unwrap(),
            ALERT
        )
        .is_err()
    );
    assert!(
        !views::catalog(&c, None, 30, None, ALERT)
            .unwrap()
            .to_string()
            .contains("orderWaiting")
    );
    let seller_view = views::selling(&c, "seller", ALERT).unwrap();
    let card = seller_view["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["shareId"] == share)
        .unwrap();
    assert_eq!(
        card["orderWaiting"],
        json!({"count":2,"amountUnits":units(3*MONTH),"deadlineMs": END})
    );
    let restarted = reopen(&c);
    // Service flickers between worker passes. Re-observe the same orders.
    outage::judge_for_test(&restarted, share, None, None, 0, ALERT + 1);
    tick(&restarted, share, Some(outage::OFFLINE), ALERT + 2);
    let at = ALERT + HOUR_MS;
    tick(&restarted, share, Some(outage::OFFLINE), at);
    assert_eq!(note_count(&c, "seller", WAITING), 1);
    for user in ["ann", "bob"] {
        assert_eq!(note_count(&c, user, PAUSED), 1);
    }
    assert!(starts::current_tx(&c, "other", &p, at).unwrap().is_none());
    cancel(
        &c,
        "ann",
        buyer_notice["subscriptionId"].as_str().unwrap(),
        at,
    )
    .unwrap();
    let updated = starts::current_tx(&c, "seller", &p, at).unwrap().unwrap();
    assert_eq!(updated["count"], 1);
    assert_eq!(updated["amountUnits"], units(2 * MONTH));
    atomic(&restarted, |c| {
        retire_share_tx(c, share, "share_deleted", at + 1)
    })
    .unwrap();
    assert!(
        starts::current_tx(&c, "seller", &p, at + 2)
            .unwrap()
            .is_none()
    );
    pass(&c, END);
    assert_eq!(buyers(&c, share).unwrap(), 0);
    assert_eq!(
        total(&c, "SELECT COUNT(*) FROM share_control_operations"),
        0
    );
    for user in ["ann", "bob"] {
        assert_eq!(wallet_of(&c, user), (1000 * USD, 0));
    }
    sound(&c);
}

#[test]
fn closing_a_waiting_whole_listing_releases_the_reservation_even_after_restart() {
    let (c, _) = market();
    delivered(&c, "pro", "ChatGPT Pro 20x", T);
    let offer = atomic(&c, |c| {
        offers::create(c, &seller(), "pro", &whole_share::PRICE, T)
    })
    .unwrap();
    let id = reserve_tomorrow(&c, &offer, whole::NOMINAL_USD);
    tick(&c, "pro", Some(outage::OFFLINE), START);
    assert_eq!(wallet_of(&c, "ann").1, MONTH);
    let restarted = reopen(&c);
    atomic(&restarted, |c| {
        offers::set_status(c, "seller", &offer, "closed", START + 1)
    })
    .unwrap();
    pass(&c, END);
    assert_eq!(status(&c, &id), "ended");
    assert_eq!(
        sub(&c, &id).unwrap().end_reason.as_deref(),
        Some("offer_closed")
    );
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    assert_eq!(
        total(&c, "SELECT COUNT(*) FROM share_control_operations"),
        0
    );
    assert_eq!(note_count(&c, "ann", "share_daily_declined"), 0);
    sound(&c);
}

#[test]
fn two_hundred_and_one_older_waits_do_not_take_a_ready_orders_begin_slot() {
    let (c, blocked) = market();
    // Only the columns read by the work queue are needed for the blocked rows.
    c.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<201)
        INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,
        buyer_email,provider_user_id,entitlement_id,status,created_ms,updated_ms)
        SELECT 'wait'||i,'paid',?1,?2,'client-a','buyer'||i,i||'@example.org','seller','ent'||i,'pending',?3,?3 FROM n",
        params![blocked,SHARE,T]).unwrap();
    c.execute("INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,period_seq,kind,
        daily_usd,rate_milli,first_day,days,amount_units,commission_bps,commission_version,request_key,status,created_ms,updated_ms)
        SELECT id,id,buyer_user_id,'seller',1,'base',30,50,?1,30,?2,0,1,id,'scheduled',?3,?3 FROM share_daily_subscriptions",
        params![day_of(START),MONTH,T]).unwrap();
    share(&c, "ready");
    alive(&c, T);
    let offer = atomic(&c, |c| offers::create(c, &seller(), "ready", &TERMS, T)).unwrap();
    let id = reserve_tomorrow(&c, &offer, 30);
    alive(&c, START);
    tick(&c, SHARE, Some(outage::OFFLINE), START);
    assert_eq!(
        total(
            &c,
            "SELECT COUNT(*) FROM share_daily_lots WHERE status='scheduled'"
        ),
        201
    );
    assert_eq!(client(&c, true, START), ["upsert 30000000"]);
    assert_eq!(status(&c, &id), "active");
}

#[test]
fn the_reminder_clock_restarts_after_a_short_interruption_and_respects_seller_opt_out() {
    let (c, offer_id) = market();
    let id = reserve_tomorrow(&c, &offer_id, 30);
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('seller',?1,0,?2)",
        params![WAITING, time(T).unwrap()],
    )
    .unwrap();
    tick(&c, SHARE, Some(outage::OFFLINE), START);
    outage::judge_for_test(&c, SHARE, None, None, 0, START + MINUTE_MS);
    tick(&c, SHARE, Some(outage::OFFLINE), START + 2 * MINUTE_MS);
    tick(&c, SHARE, Some(outage::OFFLINE), ALERT);
    assert_eq!(note_count(&c, "ann", PAUSED), 0);
    tick(&c, SHARE, Some(outage::OFFLINE), ALERT + 2 * MINUTE_MS);
    assert_eq!(note_count(&c, "ann", PAUSED), 1);
    assert_eq!(note_count(&c, "seller", WAITING), 0);
    let detail =
        views::selling_detail(&c, &offer(&c, &offer_id).unwrap(), ALERT + 2 * MINUTE_MS).unwrap();
    assert_eq!(detail["orderWaiting"]["count"], 1);
    assert_eq!(detail["subscriptions"][0]["id"], id);
    pass(&c, ALERT + 3 * MINUTE_MS);
    assert_eq!(client(&c, true, ALERT + 3 * MINUTE_MS), ["upsert 30000000"]);
    sound(&c);
}

#[test]
fn same_day_orders_expansion_renewal_and_trials_never_enter_start_wait() {
    let (c, offer) = market();
    let who = buyer("ann");
    let id = subscribed(&c, &who, &offer, 30, T);
    conflict_409(cancel(&c, "ann", &id, T));
    let q = orders::expansion_quote(&c, &who, &id, 60, T).unwrap();
    orders::expand(&c, &who, &id, &q.id, "expand-now", None, T).unwrap();
    conflict_409(cancel(&c, "ann", &id, T));
    assert_eq!(client(&c, true, T), ["upsert 60000000"]);
    let trial = orders::trial(&c, &buyer("bob"), &offer, T).unwrap();
    conflict_409(cancel(&c, "bob", &trial, T));
    assert_eq!(client(&c, true, T), ["upsert 1000000"]);
    pass(&c, T + DAY_MS);
    client(&c, true, T + DAY_MS);
    pass(&c, T + 27 * DAY_MS);
    pass(&c, T + 30 * DAY_MS);
    assert_eq!(sub(&c, &id).unwrap().seq, 2);
    assert_eq!(note_count(&c, "seller", WAITING), 0);
    assert_eq!(note_count(&c, "ann", PAUSED), 0);
    sound(&c);
}
