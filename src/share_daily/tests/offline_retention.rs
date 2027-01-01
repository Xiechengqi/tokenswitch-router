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
