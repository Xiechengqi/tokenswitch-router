use super::*;
use crate::proxy::ProxyRegistry;
use crate::store::{self, tests::test_config, tests::test_share_request_log_entry};

const GONE: i64 = 7 * DAY_MS + 10 * MINUTE_MS;

fn offline(c: &Connection, age: i64) {
    let at = time(Utc::now().timestamp_millis() - age).unwrap();
    c.execute("UPDATE installations SET last_seen_at=?1", params![at])
        .unwrap();
    c.execute("UPDATE shares SET updated_at=?1", params![at])
        .unwrap();
}

#[tokio::test]
async fn cleanup_keeps_sales_and_logs_until_seven_days_then_refunds_all_unserved_days() {
    let (c, offer_id) = market();
    let store = order_failures::router(&c);
    let config = test_config("offline-daily");
    let proxy = ProxyRegistry::default();
    let start = Utc::now().timestamp_millis() - GONE;
    let id = subscribed(&c, &buyer("ann"), &offer_id, 30, start);
    share(&c, "private");
    store::upsert_share_request_log_tx(
        &c,
        "client-a",
        test_share_request_log_entry("kept", SHARE, start / 1000),
    )
    .unwrap();
    c.execute("DELETE FROM share_health_checks", []).unwrap();
    outage::evaluate(&c, SHARE, start).unwrap();

    for hours in [2, 7, 167] {
        let age = hours * HOUR_MS;
        offline(&c, age);
        let result = store.cleanup_expired_data(&config, &proxy).await.unwrap();
        assert_eq!(result.deleted_shares, usize::from(hours == 2));
        assert_eq!(result.deleted_installations, 0);
        assert_eq!(
            total(&c, "SELECT count(*) FROM shares WHERE share_id='share-a'"),
            1
        );
        assert_eq!(
            total(
                &c,
                "SELECT count(*) FROM share_request_logs WHERE request_id='kept'"
            ),
            1
        );
        worker::sweep_for_test(&c, start + age);
        assert_eq!(offer(&c, &offer_id).unwrap().status, "active");
        assert_eq!(status(&c, &id), "active");
        assert_eq!(
            outage::current(&c, SHARE).unwrap().unwrap().1,
            "share_offline"
        );
        assert_eq!(note_count(&c, "ann", "share_daily_ended"), 0);
    }
    // Earlier days have settled, the last few still await signed statements.
    let refunded = total(&c, "SELECT sum(refund_units) FROM share_daily_settlements");
    assert!(refunded > 0 && refunded < MONTH);
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH + refunded, 0));

    offline(&c, GONE);
    let result = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!(
        (result.deleted_shares, result.deleted_installations),
        (1, 1)
    );
    assert_eq!(total(&c, "SELECT count(*) FROM shares"), 0);
    assert_eq!(total(&c, "SELECT count(*) FROM share_request_logs"), 0);
    let o = offer(&c, &offer_id).unwrap();
    assert_eq!(o.status, "closed");
    assert_eq!(
        views::selling_offer(&c, &o, start + GONE).unwrap()["closeReason"],
        "client_gone"
    );
    assert_eq!(status(&c, &id), "ended");
    assert_eq!(
        sub(&c, &id).unwrap().end_reason.as_deref(),
        Some("client_gone")
    );
    assert_eq!(
        total(&c, "SELECT sum(refund_units) FROM share_daily_settlements"),
        MONTH
    );
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    for user in ["ann", "seller"] {
        assert_eq!(note_count(&c, user, "share_daily_ended"), 1);
        let p = interruptions::payload(&c, user, "share_daily_ended");
        assert_eq!(p["reason"], "client_gone");
    }
    sound(&c);
}

#[tokio::test]
async fn cleanup_respects_paused_listings_and_longer_client_thresholds() {
    let (c, id) = market();
    let store = order_failures::router(&c);
    let mut config = test_config("paused-market");
    let proxy = ProxyRegistry::default();
    share(&c, "unlisted");
    offers::set_status(&c, "seller", &id, "paused", T).unwrap();
    let now = Utc::now().timestamp_millis();
    c.execute(
        "UPDATE shares SET share_status='paused',updated_at=?1",
        params![time(now - 3 * HOUR_MS).unwrap()],
    )
    .unwrap();
    c.execute(
        "UPDATE installations SET last_seen_at=?1",
        params![time(now).unwrap()],
    )
    .unwrap();
    let result = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!(result.deleted_shares, 1);
    assert_eq!(offer(&c, &id).unwrap().status, "paused");
    config.client_stale_secs = 8 * 86400;
    config.client_installation_retention_secs = 9 * 86400;
    offline(&c, GONE);
    let deadline = store::market_restore_by_tx(&c, &config, SHARE, now)
        .unwrap()
        .unwrap();
    assert!((deadline - (now - GONE + 8 * DAY_MS)).abs() < 5000);
    assert_eq!(
        store
            .cleanup_expired_data(&config, &proxy)
            .await
            .unwrap()
            .deleted_shares,
        0
    );
    offline(&c, 8 * DAY_MS + MINUTE_MS);
    let gone = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!((gone.deleted_shares, gone.deleted_installations), (1, 0));
    assert_eq!(offer(&c, &id).unwrap().status, "closed");
    assert_eq!(
        interruptions::payload(&c, "seller", "share_daily_ended")["reason"],
        "client_gone"
    );
}

#[tokio::test]
async fn cleanup_finishes_offline_revokes_without_changing_the_original_end_reason() {
    let (c, offer_id) = market();
    let store = order_failures::router(&c);
    let config = test_config("offline-revoke");
    let proxy = ProxyRegistry::default();
    let ann = buyer("ann");
    let a = subscribed(&c, &ann, &offer_id, 30, T);
    let b = subscribed(&c, &buyer("bob"), &offer_id, 30, T);
    let end = renewal::end_ms(&sub(&c, &a).unwrap());
    let lost = end - 3 * DAY_MS;
    worker::sweep_for_test(&c, lost);
    let before = wallet_of(&c, "ann");
    assert_eq!(
        code(settle::exit(&c, &buyer("bob"), &b, lost + 48 * HOUR_MS - 1)),
        "DAILY_EXIT_NOT_ALLOWED"
    );
    atomic(&c, |c| {
        settle::exit(c, &buyer("bob"), &b, lost + 48 * HOUR_MS)
    })
    .unwrap();
    assert_eq!(status(&c, &b), "closing");
    worker::sweep_for_test(&c, end);
    assert_eq!(status(&c, &a), "renewing");
    assert_eq!(lots(&c, &a).len(), 1);
    assert!(wallet_of(&c, "ann").0 >= before.0);
    worker::sweep_for_test(&c, end + 48 * HOUR_MS);
    assert_eq!(status(&c, &a), "closing");
    assert_eq!(lots(&c, &a).len(), 1);
    offers::set_status(&c, "seller", &offer_id, "closed", end + 48 * HOUR_MS).unwrap();
    offline(&c, 6 * DAY_MS);
    assert_eq!(
        store
            .cleanup_expired_data(&config, &proxy)
            .await
            .unwrap()
            .deleted_shares,
        0
    );
    offline(&c, GONE);
    store.cleanup_expired_data(&config, &proxy).await.unwrap();
    for (id, why) in [(a, "unavailable"), (b, "exit")] {
        let s = sub(&c, &id).unwrap();
        assert_eq!(s.status, "ended");
        assert_eq!(s.end_reason.as_deref(), Some(why));
    }
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM share_control_operations WHERE status IN ('pending','dispatched')"
        ),
        0
    );
    sound(&c);
}

#[test]
fn explicit_deletion_still_ends_offline_subscriptions_immediately() {
    let (c, o) = market();
    let id = subscribed(&c, &buyer("ann"), &o, 30, T);
    offline(&c, 2 * HOUR_MS);
    assert!(atomic(&c, |c| store::retire_share_tx(c, SHARE, "client-a")).unwrap());
    assert_eq!(status(&c, &id), "ended");
    assert_eq!(
        sub(&c, &id).unwrap().end_reason.as_deref(),
        Some("share_deleted")
    );
    sound(&c);
}

#[test]
fn an_offline_client_cannot_delay_nonrenewal_or_charge_a_short_wallet() {
    for cancel in [true, false] {
        let (c, ids) = renewals::purchases(1, if cancel { 45 } else { 1 });
        let id = &ids[0];
        let s = sub(&c, id).unwrap();
        let end = renewal::end_ms(&s);
        let before = wallet_of(&c, "cat").0;
        if cancel {
            orders::set_next(&c, &buyer("cat"), id, 0, None, s.revision, T).unwrap();
            worker::sweep_for_test(&c, end);
            assert_eq!(
                sub(&c, id).unwrap().end_reason.as_deref(),
                Some("cancelled")
            );
        } else {
            pass(&c, end);
            assert_eq!(
                renewal::waiting_reason(&c, &sub(&c, id).unwrap())
                    .unwrap()
                    .as_deref(),
                Some("balance")
            );
            worker::sweep_for_test(&c, end + DAY_MS);
        }
        assert_eq!(status(&c, id), "closing");
        assert_eq!(lots(&c, id).len(), 1);
        assert!(wallet_of(&c, "cat").0 >= before);
        sound(&c);
    }
}

#[test]
fn simultaneous_retirements_count_listings_and_paid_subscriptions_separately() {
    let (c, first) = market();
    let buyers = ["ann", "bob", "cat", "dan", "eve", "fox"];
    for name in &buyers[2..] {
        user(&c, name, T);
        fund(&c, name, 1000);
    }
    let mut listings = vec![SHARE.to_owned()];
    let mut offers = vec![first];
    for i in 1..13 {
        let name = format!("shop-{i}");
        share(&c, &name);
        alive(&c, T);
        offers.push(atomic(&c, |c| offers::create(c, &seller(), &name, &TERMS, T)).unwrap());
        listings.push(name);
    }
    let purchases = [6, 5, 5, 4, 3, 2];
    let mut offer_index = 0;
    for (name, count) in buyers.iter().zip(purchases) {
        for _ in 0..count {
            subscribed(&c, &buyer(name), &offers[offer_index % 8], 30, T);
            offer_index += 1;
        }
    }
    atomic(&c, |c| {
        for name in &listings {
            crate::share_market::retire_deleted_share_market_tx(c, name, "client_gone", &time(T)?)?;
        }
        Ok(())
    })
    .unwrap();
    let event = "share_daily_ended";
    assert_eq!(note_count(&c, "seller", event), 1);
    let p = interruptions::payload(&c, "seller", event);
    let parts = p["items"].as_array().unwrap();
    assert_eq!(parts.len(), 30);
    assert_eq!(
        parts
            .iter()
            .filter(|i| i["subscriptionId"].is_string())
            .count(),
        25
    );
    assert!(parts.iter().all(|i| i["share"] == i["shareId"]));
    assert!(!p.to_string().contains("buyerEmail") && !p.to_string().contains('@'));
    let copy = crate::market_notifications::localized_copy(event, &p).unwrap();
    assert_eq!(copy.title_zh, "13 份挂售已下架");
    assert_eq!(copy.title_en, "13 listings removed");
    assert_eq!(
        copy.zh,
        "Client 连续 7 天没有上线，这些挂售已下架。25 份订阅已结束，没用完的费用共 $1125.00 已退给买家。\nshare-a、shop-1、shop-2、shop-3、shop-4 等 13 个 Share"
    );
    assert!(copy.en.contains("25 subscriptions ended.") && copy.en.contains("$1125.00"));
    assert!(copy.en.ends_with("shop-4 and 8 more"));
    let mut replay = parts[1].clone();
    let key = replay["dedupeKey"].take().as_str().unwrap().to_owned();
    let sub = replay["subscriptionId"].as_str().unwrap().to_owned();
    crate::market_notifications::enqueue_user_notification_tx(
        &c,
        "provider",
        "seller",
        event,
        "share_daily",
        &sub,
        &key,
        replay,
        &time(T + DAY_MS).unwrap(),
    )
    .unwrap();
    assert_eq!(note_count(&c, "seller", event), 1);
    for (i, user) in buyers.iter().enumerate() {
        assert_eq!(note_count(&c, user, event), 1);
        let p = interruptions::payload(&c, user, event);
        let n = purchases[i];
        let copy = crate::market_notifications::localized_copy(event, &p).unwrap();
        assert_eq!(p["items"].as_array().unwrap().len(), n);
        assert_eq!(copy.title_zh, format!("{n} 份 Share 订阅已结束"));
        assert_eq!(copy.title_en, format!("{n} Share subscriptions have ended"));
        let amount = format!("${}.00", 45 * n);
        assert!(
            copy.zh
                .contains(&format!("共 {amount} 已退回钱包，不会再扣续订费。"))
        );
        assert!(copy.en.contains(&format!(
            "A total of {amount} for the remaining time is back in your wallet."
        )));
        assert_eq!(copy.zh.matches("$45.00").count(), n.min(5));
        if n == 6 {
            assert!(copy.zh.ends_with("等 6 个 Share") && copy.en.ends_with("and 1 more"));
        }
        assert_eq!(wallet_of(&c, user).0, 1000 * USD);
    }
}

#[test]
fn a_failed_merge_cannot_undo_retirement_or_either_refund() {
    let (c, offer) = market();
    let ann = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let bob = subscribed(&c, &buyer("bob"), &offer, 30, T);
    c.execute_batch(
        "CREATE TRIGGER fail_append BEFORE UPDATE OF payload_json ON market_notification_outbox
        WHEN OLD.event_kind='share_daily_ended'
        BEGIN SELECT RAISE(ABORT,'cannot merge'); END",
    )
    .unwrap();
    atomic(&c, |c| {
        crate::share_market::retire_deleted_share_market_tx(c, SHARE, "client_gone", &time(T)?)
    })
    .unwrap();
    assert_eq!(super::offer(&c, &offer).unwrap().status, "closed");
    for (user, id) in [("ann", ann), ("bob", bob)] {
        assert_eq!(status(&c, &id), "ended");
        assert_eq!(wallet_of(&c, user).0, 1000 * USD);
        assert_eq!(note_count(&c, user, "share_daily_ended"), 1);
        let p = interruptions::payload(&c, user, "share_daily_ended");
        assert_eq!(p["subscriptionId"], id);
        assert_eq!(p["reason"], "client_gone");
        assert_eq!(p["refundUnits"], units(MONTH));
    }
    assert_eq!(note_count(&c, "seller", "share_daily_ended"), 2);
    assert_eq!(total(&c, "SELECT count(*) FROM market_notification_outbox
        WHERE event_kind='share_daily_ended' AND audience='provider' AND next_attempt_at=created_at"), 1);
}

#[test]
fn deleted_share_remains_named_in_refunds_claims_and_subscription_views() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    let day = day_of(T);
    let next = (day + 1) * DAY_MS;
    let ts = next + HOUR_MS;
    c.execute(
        "UPDATE shares SET subdomain='original' WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    down(&c, T, Some(T + 7 * HOUR_MS));
    refund_notices::start(&c, T).unwrap();
    atomic(&c, |c| {
        crate::share_market::retire_deleted_share_market_tx(c, SHARE, "client_gone", &time(ts)?)?;
        c.execute("DELETE FROM shares WHERE share_id=?1", params![SHARE])?;
        Ok(())
    })
    .unwrap();
    share(&c, "original");
    assert_eq!(
        subscription_name(&c, &id, None).unwrap().as_deref(),
        Some("original")
    );
    assert_eq!(
        subscription_name(&c, &id, Some("current".into()))
            .unwrap()
            .as_deref(),
        Some("current")
    );
    assert_eq!(
        interruptions::payload(&c, "ann", "share_daily_ended")["share"],
        "original"
    );
    for row in refund_notices::due(&c, ts).unwrap() {
        refund_notices::send(&c, &row, ts + HOUR_MS).unwrap();
    }
    let receipt = interruptions::payload(&c, "ann", "share_daily_refunded");
    assert_eq!(receipt["items"][0]["share"], "original");
    assert_eq!(receipt["items"][0]["amountUnits"], units(USD * 3 / 4));
    let claim = claims::open(&c, &ann, &id, day, "slow", "test", ts + HOUR_MS).unwrap();
    assert_eq!(
        interruptions::payload(&c, "seller", "share_daily_claim")["share"],
        "original"
    );
    Share
        .respond(
            &c,
            &claim,
            "seller",
            market_claims::Action::Decline,
            "review the service log",
            ts + HOUR_MS + 1,
        )
        .unwrap();
    let name: String = c
        .query_row(
            "SELECT details_json->>'share' FROM operator_alert_signal_outbox
        WHERE kind='market_share_daily_claim' AND entity_id=?1",
            params![claim],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(name, "original");
    assert_eq!(
        views::mine(&c.page(), &ann, ts + HOUR_MS + 2).unwrap()["items"][0]["shareName"],
        "original"
    );
    assert_eq!(
        views::admin(&c.page()).unwrap()["claims"][0]["share"],
        "original"
    );
    let listing = views::selling_detail(
        &c.page(),
        &super::offer(&c, &offer).unwrap(),
        ts + HOUR_MS + 2,
    )
    .unwrap();
    assert_eq!(listing["shareName"], "original");
}

#[test]
fn closing_never_records_an_unsafe_label_or_borrows_another_subscription_name() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    c.execute(
        "UPDATE shares SET subdomain='private@example.org' WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    renewal::close(&c, &sub(&c, &id).unwrap(), "cancelled", T + 1).unwrap();
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM share_daily_events WHERE kind='closing' AND json_type(detail_json,'$.share') IS NOT NULL"
        ),
        0
    );
    event(
        &c,
        "other",
        ROUTER,
        "closing",
        json!({"share":"other"}),
        T + 1,
    )
    .unwrap();
    assert_eq!(
        notice_label(subscription_name(&c, &id, None).unwrap()),
        "Share"
    );
    event(
        &c,
        "legacy",
        ROUTER,
        "closing",
        json!({"reason":"cancelled"}),
        T + 1,
    )
    .unwrap();
    assert_eq!(
        notice_label(subscription_name(&c, "legacy", None).unwrap()),
        "Share"
    );
}
