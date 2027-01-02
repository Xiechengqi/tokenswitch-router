use super::*;
use crate::config::Config;
use crate::share_daily::listing_expiring::{KIND, current_tx, enqueue, ready, scan};
use crate::store::tests::test_config;
use std::time::Duration;

fn check(c: &Connection, config: &Config, at: i64, connected: &[String]) {
    for (seller, group) in scan(
        c,
        config.market_share_retention_secs(),
        config.client_installation_retention_secs,
        at,
    )
    .unwrap()
    {
        enqueue(c, config, connected, &seller, &group, at);
    }
}

fn heartbeat(c: &Connection, id: &str, ts: i64) {
    c.execute(
        "UPDATE installations SET last_seen_at=?2 WHERE id=?1",
        params![id, time(ts).unwrap()],
    )
    .unwrap();
}

fn token(c: &Connection, id: &str, share: &str, seller: &str) {
    c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms)
        VALUES(?1,?1,?2,'owner@example.org',?3,'market@example.org',?1,'[]',1,1)",
        params![share,id,seller]).unwrap();
}

fn extra(c: &Connection, id: &str, ts: i64, seller: &str) {
    c.execute("INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64)
        VALUES(?1,?1,'linux','1',?2,?2,'local')", params![id,time(ts).unwrap()]).unwrap();
    share(c, id);
    c.execute(
        "UPDATE shares SET installation_id=?1 WHERE share_id=?1",
        params![id],
    )
    .unwrap();
    token(c, id, id, seller);
}

fn last(c: &Connection) -> Value {
    interruptions::payload(c, "seller", KIND)
}

#[test]
fn each_heartbeat_has_two_inclusive_windows_even_after_restart() {
    let (c, _) = market();
    let config = test_config("offline-windows");
    let grace = crate::notifications::route_reconnect_grace(&config.client_notifications);
    assert!(!ready(&config, grace - Duration::from_millis(1)));
    assert!(ready(&config, grace));
    let seen = T + 987;
    let local = DateTime::from_timestamp_millis(seen)
        .unwrap()
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .to_rfc3339();
    c.execute("UPDATE installations SET last_seen_at=?1", params![local])
        .unwrap();
    for ts in [seen, seen + 95 * HOUR_MS, seen + 4 * DAY_MS - 1] {
        check(&c, &config, ts, &[]);
    }
    let due = seen + 4 * DAY_MS;
    check(&c, &config, due, &["client-a".into()]);
    assert_eq!(note_count(&c, "seller", KIND), 0);
    check(&c, &config, due, &[]);
    let first = last(&c);
    assert_eq!(first["stage"], 72);
    assert_eq!(first["role"], "provider");
    assert_eq!(first["items"][0]["lastSeenMs"], seen);
    assert_eq!(first["items"][0]["deadlineMs"], seen + 7 * DAY_MS);
    let reopened = order_failures::reopen(&c);
    check(&reopened, &config, due + HOUR_MS, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 1);
    check(&c, &config, seen + 6 * DAY_MS, &[]);
    check(&c, &config, seen + 7 * DAY_MS - 1, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 2);
    assert_eq!(last(&c)["stage"], 24);
    assert!(
        current_tx(&c, "seller", &first, seen + 6 * DAY_MS, None)
            .unwrap()
            .is_none()
    );
    let again = seen + 6 * DAY_MS + 1;
    heartbeat(&c, "client-a", again);
    check(&c, &config, again + 4 * DAY_MS - 1, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 2);
    check(&c, &config, again + 4 * DAY_MS, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 3);
    assert_eq!(last(&c)["items"][0]["lastSeenMs"], again);
    assert_eq!(last(&c)["stage"], 72);
}

#[test]
fn late_first_scan_does_not_catch_up_or_warn_after_expiry() {
    let (c, _) = market();
    let mut config = test_config("offline-late");
    config.client_stale_secs = 10 * 86400;
    check(&c, &config, T + 6 * DAY_MS, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 0);
    check(&c, &config, T + 9 * DAY_MS, &[]);
    check(&c, &config, T + 9 * DAY_MS + 1, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 1);
    let p = last(&c);
    assert_eq!(p["stage"], 24);
    assert_eq!(p["items"][0]["deadlineMs"], T + 10 * DAY_MS);
    assert!(
        current_tx(&c, "seller", &p, T + 10 * DAY_MS, None)
            .unwrap()
            .is_none()
    );
    heartbeat(&c, "client-a", T + DAY_MS);
    for at in [T + 11 * DAY_MS, T + 11 * DAY_MS + 1, T + 12 * DAY_MS] {
        check(&c, &config, at, &[]);
    }
    assert_eq!(note_count(&c, "seller", KIND), 1);
}

#[test]
fn trials_paused_offers_whole_accounts_and_token_only_shares_use_the_seller() {
    let config = test_config("offline-sellers");
    let (c, id) = market();
    orders::trial(&c, &buyer("ann"), &id, T).unwrap();
    client(&c, true, T);
    offers::set_status(&c, "seller", &id, "paused", T).unwrap();
    c.execute("INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,created_at,updated_at)
        VALUES('client-a','ann@example.org','sk-private',?1,?1)",params![time(T).unwrap()]).unwrap();
    check(&c, &config, T + 4 * DAY_MS, &[]);
    let p = last(&c);
    assert_eq!(p["items"][0]["listings"], 1);
    assert_eq!(p["items"][0]["subscriptions"], 0);
    assert_eq!(p["items"][0]["resumes"], false);
    assert!(p["items"][0]["client"].is_null());
    assert_eq!(note_count(&c, "ann", KIND), 0);

    let (c, _, _) = whole_share::rented();
    token(&c, "client-a", SHARE, "seller");
    check(&c, &config, T + 4 * DAY_MS, &[]);
    assert_eq!(last(&c)["items"][0]["listings"], 2);
    assert_eq!(last(&c)["items"][0]["subscriptions"], 1);
    assert_eq!(note_count(&c, "ann", KIND), 0);

    let (c, _) = market();
    c.execute("DELETE FROM share_daily_offers", []).unwrap();
    check(&c, &config, T + 4 * DAY_MS, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 0);
    token(&c, "client-a", SHARE, "bob");
    c.execute(
        "UPDATE installations SET owner_email='seller@example.org'",
        [],
    )
    .unwrap();
    check(&c, &config, T + 4 * DAY_MS, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 0);
    assert_eq!(note_count(&c, "bob", KIND), 1);
    assert_eq!(
        interruptions::payload(&c, "bob", KIND)["items"][0]["shareId"],
        SHARE
    );
}

#[test]
fn grouped_members_remain_deduplicated_and_delivery_recounts_only_live_listings() {
    let (c, id) = market();
    let config = test_config("offline-batch");
    extra(&c, "b", T - HOUR_MS, "seller");
    extra(&c, "d", T - 2 * DAY_MS, "seller");
    let now = T + 4 * DAY_MS;
    check(&c, &config, now, &[]);
    check(&order_failures::reopen(&c), &config, now + 1, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 2);
    let p = last(&c);
    assert_eq!(p["stage"], 72);
    assert_eq!(p["items"].as_array().unwrap().len(), 2);
    assert_eq!(p["items"][0]["installationId"], "b");
    assert_eq!(p["items"][1]["installationId"], "client-a");
    let current =
        |online: &[String]| current_tx(&c, "seller", &p, now, Some((&config, online))).unwrap();
    assert!(current(&["b".into(), "client-a".into()]).is_none());
    assert_eq!(
        current(&["b".into()]).unwrap()["items"][0]["shareId"],
        SHARE
    );
    heartbeat(&c, "b", now);
    let sub_id = subscribed(&c, &buyer("ann"), &id, 30, T);
    share(&c, "other");
    token(&c, "client-a", "other", "seller");
    let live = current(&[]).unwrap();
    assert_eq!(live["items"].as_array().unwrap().len(), 1);
    assert_eq!(live["items"][0]["subscriptions"], 1);
    assert_eq!(live["items"][0]["listings"], 2);
    check(&c, &config, now + 2, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 2);
    assert!(current_tx(&c, "bob", &p, now, None).unwrap().is_none());
    heartbeat(&c, "client-a", now);
    assert!(current(&[]).is_none());
    assert_eq!(status(&c, &sub_id), "active");
}

#[test]
fn removing_supply_or_protecting_the_runtime_cancels_queued_warnings() {
    let config = test_config("offline-protection");
    let (c, id) = market();
    let now = T + 4 * DAY_MS;
    check(&c, &config, now, &[]);
    let p = last(&c);
    offers::set_status(&c, "seller", &id, "closed", now).unwrap();
    assert!(current_tx(&c, "seller", &p, now, None).unwrap().is_none());
    let (c, _) = market();
    client_lease(&c, "starting");
    check(&c, &config, now, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 0);
    assert!(
        current_tx(&c, "seller", &p, now, Some((&config, &[])))
            .unwrap()
            .is_none()
    );
}

#[test]
fn pending_unlist_cannot_free_unsold_shares_while_a_buyer_points_elsewhere() {
    let (c, id) = market();
    let config = test_config("offline-moved");
    let due = T + 4 * DAY_MS;
    subscribed(&c, &buyer("ann"), &id, 30, T);
    extra(&c, "b", due, "seller");
    share(&c, "unsold");
    token(&c, "client-a", "unsold", "seller");
    c.execute_batch("INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,updated_at,unlist_pending)
        VALUES('client-a','seller','seller@example.org','unlisted',1,1,0,1,1)").unwrap();
    c.execute(
        "UPDATE shares SET installation_id='b' WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    check(&c, &config, due, &[]);
    assert_eq!(note_count(&c, "seller", KIND), 0);
    c.execute(
        "UPDATE shares SET installation_id='client-a' WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    check(&c, &config, due, &[]);
    let p = last(&c);
    assert_eq!(p["items"][0]["listings"], 2);
    assert_eq!(p["items"][0]["subscriptions"], 1);
}

#[test]
fn one_failed_enqueue_does_not_block_another_seller_or_retry() {
    let (c, _) = market();
    let config = test_config("offline-isolation");
    extra(&c, "b", T, "ann");
    c.execute_batch(
        "CREATE TRIGGER skip_one BEFORE INSERT ON market_notification_outbox
        WHEN NEW.event_kind='share_listing_expiring' AND NEW.recipient_user_id='ann'
        BEGIN SELECT RAISE(ABORT,'unavailable'); END",
    )
    .unwrap();
    check(&c, &config, T + 4 * DAY_MS, &[]);
    assert_eq!(note_count(&c, "ann", KIND), 0);
    assert_eq!(note_count(&c, "seller", KIND), 1);
    c.execute_batch("DROP TRIGGER skip_one").unwrap();
    check(&c, &config, T + 4 * DAY_MS + HOUR_MS, &[]);
    assert_eq!(note_count(&c, "ann", KIND), 1);
    assert_eq!(note_count(&c, "seller", KIND), 1);
}

#[tokio::test]
async fn warnings_match_cleanup_including_pending_unlisting_and_lease_protection() {
    let config = test_config("offline-retirement");
    let proxy = crate::proxy::ProxyRegistry::default();
    let (c, id) = market();
    let store = order_failures::router(&c);
    let seen = Utc::now().timestamp_millis() - 8 * DAY_MS;
    let subscription = subscribed(&c, &buyer("ann"), &id, 30, seen);
    extra(&c, "b", seen, "seller");
    extra(&c, "leased", seen, "seller");
    heartbeat(&c, "client-a", seen);
    c.execute_batch("INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,updated_at,unlist_pending)
        VALUES('client-a','seller','seller@example.org','unlisted',1,1,0,1,1),
              ('leased','seller','seller@example.org','listed',1,1,0,1,0)").unwrap();
    crate::test_support::online_lease(&c, "lease", "leased", "seller", "bob", &time(seen).unwrap());
    check(&c, &config, seen + 4 * DAY_MS, &[]);
    let p = last(&c);
    assert_eq!(p["items"].as_array().unwrap().len(), 2);
    let warned: std::collections::BTreeSet<_> = p["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["shareId"].as_str().unwrap())
        .collect();
    assert_eq!(warned, std::collections::BTreeSet::from([SHARE, "b"]));
    store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!(offer(&c, &id).unwrap().status, "closed");
    assert_eq!(
        sub(&c, &subscription).unwrap().end_reason.as_deref(),
        Some("client_gone")
    );
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM token_market_listings WHERE share_id='b' AND reason='client_gone' AND retired_ms IS NOT NULL"
        ),
        1
    );
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM token_market_listings WHERE share_id='leased' AND retired_ms IS NULL"
        ),
        1
    );
}
