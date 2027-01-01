use super::*;
use crate::test_support::{TestDirectory, database_at, online_lease, online_listing};

fn fixture() -> (TestDirectory, AppStore, Config) {
    let dir = TestDirectory::new().unwrap();
    let mut config = test_config("offline-listing");
    config.data_dir = dir.path().to_owned();
    config.database.path = dir.path().join("router.db");
    database_at(&config.database.path).unwrap();
    let store = AppStore::new(&config).unwrap();
    (dir, store, config)
}

fn listing_state(c: &Connection, id: &str) -> (String, bool, i64, i64) {
    c.query_row(
        "SELECT state,unlist_pending,revision,sequence FROM online_client_listings WHERE installation_id=?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).unwrap()
}

#[tokio::test]
async fn idle_listing_expires_and_recovers_the_same_identity_without_relisting() {
    let (_dir, store, config) = fixture();
    let proxy = ProxyRegistry::default();
    let key = insert_signed_installation(&store, "shadow").await;
    claim_setup_client_tunnel(&store, &config, &key, "shadow", "shadow").await;
    store
        .complete_installation_setup(signed_setup_completed_request(
            &key,
            "shadow",
            setup_completed_payload(&Uuid::new_v4().to_string(), "p******w"),
            Utc::now().timestamp_millis(),
            &Uuid::new_v4().to_string(),
        ))
        .await
        .unwrap();
    {
        let c = store.conn.lock().await;
        c.execute("INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,updated_at,probe_error)
                   VALUES('shadow','seller','owner@example.com','listed',1,1,0,unixepoch(),'tunnel_offline')", []).unwrap();
        c.execute(
            "INSERT INTO online_client_preflight(challenge,installation_id,expires_at)
                   VALUES('pending','shadow',unixepoch()+30)",
            [],
        )
        .unwrap();
    }
    mark_installation_last_seen(&store, "shadow", Utc::now() - Duration::hours(5)).await;
    let before = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!(
        (before.unlisted_clients, before.deleted_installations),
        (0, 0)
    );
    mark_installation_last_seen(&store, "shadow", Utc::now() - Duration::days(4)).await;
    let expired = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!(
        (expired.unlisted_clients, expired.deleted_installations),
        (1, 1)
    );
    let repeat = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!(
        (repeat.unlisted_clients, repeat.deleted_installations),
        (0, 0)
    );
    {
        let c = store.conn.lock().await;
        assert!(get_installation(&c, "shadow").unwrap().is_none());
        assert_eq!(listing_state(&c, "shadow"), ("unlisted".into(), true, 2, 2));
        assert_eq!(
            crate::public_hosts::get_by_label(&c, "shadow")
                .unwrap()
                .unwrap()
                .lifecycle,
            crate::public_hosts::PublicHostLifecycle::Disabled
        );
        assert!(c.query_row("SELECT json_extract(request_json,'$.action.operation')='unlist' AND sequence=2 AND delivery_attempts=0
                            FROM online_client_operations WHERE installation_id='shadow'", [], |r| r.get::<_,bool>(0)).unwrap());
    }
    let restored = store
        .register_installation(
            registration_request(&key, "2.0.0"),
            ClientMetadata {
                ip: None,
                country_code: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(restored.installation_id, "shadow");
    claim_setup_client_tunnel(&store, &config, &key, "shadow", "shadow").await;
    let c = store.conn.lock().await;
    assert_eq!(listing_state(&c, "shadow"), ("unlisted".into(), true, 2, 2));
    assert_eq!(
        get_installation(&c, "shadow")
            .unwrap()
            .unwrap()
            .owner_email
            .as_deref(),
        Some("owner@example.com")
    );
}

#[tokio::test]
async fn pending_notification_defers_removal_but_not_unlisting() {
    let (_dir, store, config) = fixture();
    let proxy = ProxyRegistry::default();
    let stale = Utc::now() - Duration::hours(7);
    {
        let c = store.conn.lock().await;
        online_listing(&c, "pending", "seller", "owner@example.com");
        insert_test_notification_event(&c, "pending", "client_offline", Utc::now());
    }
    mark_installation_last_seen(&store, "pending", stale).await;
    let first = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!(
        (first.unlisted_clients, first.deleted_installations),
        (1, 0)
    );
    assert!(first.has_changes());
    {
        let c = store.conn.lock().await;
        assert_eq!(
            listing_state(&c, "pending"),
            ("unlisted".into(), true, 2, 2)
        );
        c.execute("UPDATE client_notification_events SET status='suppressed_no_recipient' WHERE id='pending'", []).unwrap();
    }
    let next = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!((next.unlisted_clients, next.deleted_installations), (0, 1));
}

#[tokio::test]
async fn retention_uses_the_configured_deadline_and_skips_live_control_routes() {
    let (_dir, store, mut config) = fixture();
    config.client_installation_retention_secs = 8 * 3600;
    let proxy = ProxyRegistry::default();
    {
        let c = store.conn.lock().await;
        for id in ["recent", "live", "locking"] {
            online_listing(&c, id, "seller", "owner@example.com");
        }
        c.execute(
            "UPDATE online_client_listings SET state='locking' WHERE installation_id='locking'",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO online_client_operations(installation_id,sequence,request_json,next_attempt)
                   VALUES('locking',1,'{\"action\":{\"operation\":\"list\"}}',0)", []).unwrap();
    }
    insert_client_tunnel(&store, "live", "owner@example.com", "live-host").await;
    proxy
        .set_route_with_kind(
            "live-host".into(),
            "127.0.0.1:4321".into(),
            crate::proxy::RouteKind::ClientWeb,
            Some("live".into()),
            Some("new-connection".into()),
            None,
            None,
            false,
            -1,
            None,
        )
        .await;
    for (id, hours) in [("recent", 7), ("live", 9), ("locking", 9)] {
        mark_installation_last_seen(&store, id, Utc::now() - Duration::hours(hours)).await;
    }
    let result = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!(
        (
            result.unlisted_clients,
            result.deleted_installations,
            result.removed_routes
        ),
        (1, 1, 0)
    );
    assert!(
        proxy
            .active_client_route_for_installation("live")
            .await
            .is_some()
    );
    let c = store.conn.lock().await;
    for id in ["recent", "live"] {
        assert_eq!(listing_state(&c, id), ("listed".into(), false, 1, 1));
    }
    assert_eq!(
        listing_state(&c, "locking"),
        ("unlisted".into(), true, 2, 2)
    );
}

#[tokio::test]
async fn rental_and_unsettled_terminations_keep_runtime_until_obligations_clear() {
    let (_dir, store, config) = fixture();
    let proxy = ProxyRegistry::default();
    let stale = Utc::now() - Duration::days(2);
    {
        let c = store.conn.lock().await;
        for id in ["rented", "settling", "cleaning"] {
            online_listing(&c, id, "seller", "owner@example.com");
        }
        online_lease(
            &c,
            "lease",
            "rented",
            "seller",
            "buyer",
            &stale.to_rfc3339(),
        );
        c.execute(
            "UPDATE online_client_listings SET sequence=2 WHERE installation_id='rented'",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO online_client_operations(installation_id,sequence,request_json,next_attempt)
                   VALUES('rented',2,'{\"action\":{\"operation\":\"extend\"}}',0)", []).unwrap();
        for (id, status, confirmed) in [
            ("settling", "finance_pending", Some("2026-12-23")),
            ("cleaning", "cleanup_pending", None),
        ] {
            c.execute("INSERT INTO client_market_terminations(id,installation_id,host_id,buyer_user_id,provider_user_id,
                        policy_version,rate_bps,period_amount_units,remaining_units,compensation_cap_units,reason,
                        responsibility,status,cutoff_at,cleanup_confirmed_at,updated_at)
                       VALUES(?1,'lease-'||?1,?1,'buyer','seller',1,0,0,0,0,'end','none',?2,?3,?4,?3)",
                      params![id,status,stale.to_rfc3339(),confirmed]).unwrap();
        }
    }
    insert_share(&store, "rented", "workspace", "tenant-share", "active").await;
    insert_client_tunnel(&store, "settling", "owner@example.com", "settlement-host").await;
    for id in ["rented", "settling", "cleaning"] {
        mark_installation_last_seen(&store, id, stale).await;
    }
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET updated_at=?1 WHERE share_id='workspace'",
            params![stale.to_rfc3339()],
        )
        .unwrap();
    for expected in [3, 0] {
        let result = store.cleanup_expired_data(&config, &proxy).await.unwrap();
        assert_eq!(
            (
                result.unlisted_clients,
                result.deleted_installations,
                result.deleted_shares
            ),
            (expected, 0, 0)
        );
        let c = store.conn.lock().await;
        for id in ["rented", "settling", "cleaning"] {
            assert_eq!(
                listing_state(&c, id),
                (
                    "unlisted".into(),
                    true,
                    2,
                    if id == "rented" { 2 } else { 1 }
                )
            );
        }
        let command: String = c
            .query_row(
                "SELECT json_extract(request_json,'$.action.operation')
               FROM online_client_operations WHERE installation_id='rented'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(command, "extend");
    }
    let snapshot = store
        .dashboard_snapshot(
            &config,
            &ServerGeo {
                lat: None,
                lon: None,
            },
            &proxy,
            None,
        )
        .await
        .unwrap();
    let settling = snapshot
        .clients
        .iter()
        .find(|client| client.installation.id == "settling")
        .unwrap();
    assert!(!settling.installation.market_listed);
    assert!(settling.market_unlist_at.is_none() && settling.removal_at.is_none());
    {
        let c = store.conn.lock().await;
        c.execute("UPDATE online_client_leases SET released_at=unixepoch(),state='released' WHERE id='lease'", []).unwrap();
        c.execute("UPDATE client_market_terminations SET status='completed',cleanup_confirmed_at=updated_at", []).unwrap();
    }
    let result = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!(
        (result.unlisted_clients, result.deleted_installations),
        (0, 3)
    );
    let c = store.conn.lock().await;
    let queued: i64 = c.query_row(
        "SELECT count(*) FROM online_client_operations o JOIN online_client_listings l
           ON l.installation_id=o.installation_id AND l.sequence=o.sequence
         WHERE json_extract(o.request_json,'$.action.operation')='unlist' AND o.delivery_attempts=0",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(queued, 3);
}

#[tokio::test]
async fn abandoned_pending_offline_event_cannot_pin_an_expired_client_forever() {
    let (_dir, store, config) = fixture();
    let stale = Utc::now()
        - Duration::seconds(
            config.client_installation_retention_secs
                + config.client_notifications.cooldown_secs
                + 60,
        );
    {
        let c = store.conn.lock().await;
        insert_test_notification_event(&c, "expired", "client_offline", stale);
    }
    let result = store
        .cleanup_expired_data(&config, &ProxyRegistry::default())
        .await
        .unwrap();
    assert_eq!(result.deleted_installations, 1);
}

#[tokio::test]
async fn cleanup_keeps_an_unsold_offer_and_heartbeat_and_sync_restore_orders() {
    use crate::share_daily::{
        tests::{self as daily, SHARE},
        views,
    };
    let (_dir, store, config) = fixture();
    let now = Utc::now();
    let lost = now - Duration::hours(7);
    let mut descriptor = test_share_descriptor(SHARE, "retained");
    descriptor.owner_email = Some("seller@example.org".into());
    descriptor.contract_version = crate::models::GRANT_CAPABILITY_CONTRACT_VERSION;
    descriptor.config_revision = 2;
    let offer = {
        let c = store.conn.lock().await;
        let offer = daily::stock(&c);
        c.execute(
            "UPDATE installations SET owner_email='seller@example.org',owner_verified_at=?1,
                   client_activated_at=?1,last_seen_at=?1 WHERE id='client-a'",
            params![lost.to_rfc3339()],
        )
        .unwrap();
        c.execute(
            "UPDATE shares SET subdomain=?1,updated_at=?2 WHERE share_id=?3",
            params![descriptor.subdomain, lost.to_rfc3339(), SHARE],
        )
        .unwrap();
        offer
    };
    insert_client_tunnel(
        &store,
        "client-a",
        "seller@example.org",
        TEST_CLIENT_SUBDOMAIN,
    )
    .await;
    let result = store
        .cleanup_expired_data(&config, &ProxyRegistry::default())
        .await
        .unwrap();
    assert_eq!(
        (result.deleted_installations, result.deleted_shares),
        (0, 0)
    );
    heartbeat_at(&store, "client-a", now).await;
    store.upsert_share("client-a", descriptor).await.unwrap();
    let c = store.conn.lock().await;
    daily::alive(&c, now.timestamp_millis());
    let catalog = views::catalog(&c, None, 30, None, now.timestamp_millis()).unwrap();
    assert_eq!(catalog["items"].as_array().unwrap().len(), 1);
    assert_eq!(catalog["items"][0]["id"], offer);
    assert!(catalog["items"][0]["blockedReason"].is_null());
    assert_eq!(
        market_restore_by_tx(&c, &config, SHARE, now.timestamp_millis()).unwrap(),
        None
    );
}

#[tokio::test]
async fn cleanup_keeps_only_the_token_listing_then_records_its_removal() {
    let (_dir, store, config) = fixture();
    let proxy = ProxyRegistry::default();
    insert_installation(&store, "token-only").await;
    insert_share(&store, "token-only", "on", "listed", "active").await;
    insert_share(&store, "token-only", "off", "unlisted", "active").await;
    {
        let c = store.conn.lock().await;
        c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms,retired_ms)
                   VALUES('a','on','token-only','owner@example.com','seller','market@example.com','on','[]',1,1,NULL),
                         ('b','off','token-only','owner@example.com','seller','market@example.com','off','[]',1,1,2)",[]).unwrap();
    }
    mark_installation_last_seen(&store, "token-only", Utc::now() - Duration::hours(7)).await;
    let kept = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!((kept.deleted_shares, kept.deleted_installations), (1, 0));
    mark_installation_last_seen(&store, "token-only", Utc::now() - Duration::days(8)).await;
    let gone = store.cleanup_expired_data(&config, &proxy).await.unwrap();
    assert_eq!((gone.deleted_shares, gone.deleted_installations), (1, 1));
    let c = store.conn.lock().await;
    assert!(c.query_row("SELECT retired_ms IS NOT NULL AND reason='client_gone' FROM token_market_listings WHERE operation='a'",
        [],|r|r.get::<_,bool>(0)).unwrap());
}
