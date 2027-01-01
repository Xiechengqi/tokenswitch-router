use super::*;
use crate::models::ShareGrantManager;

const PRIVATE_ACCOUNT: &str = "private-upstream@example.test";
const PRIVATE_LABEL: &str = "account-private-327d03ae";
const PRIVATE_PROVIDER_LABEL: &str = "bound-provider-private-8899";
const HOST: &str = "seller-upstream.invalid";
const ENDPOINT: &str = "https://seller-upstream.invalid:9443/private/v1";
const SHARE_NAME: &str = "Public Share at seller-upstream.invalid";
const DESCRIPTION: &str = "See https://seller-upstream.invalid/help";

async fn fixture() -> (AppStore, Config) {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let config = test_config("share-account-identity");
    insert_installation(&store, "identity-installation").await;
    insert_client_tunnel(
        &store,
        "identity-installation",
        "owner@example.com",
        "identity-client",
    )
    .await;
    insert_share(
        &store,
        "identity-installation",
        "identity-share",
        "identity-route",
        "active",
    )
    .await;
    let runtime = serde_json::json!({
        "app": "codex", "kind": "codex_oauth", "providerType": "codex_oauth",
        "apiUrl": ENDPOINT,
        "providerName": format!("OpenAI {PRIVATE_ACCOUNT} / {PRIVATE_PROVIDER_LABEL} / {HOST}"),
        "health": { "healthy": false, "requests": 1, "successes": 0, "failures": 1,
                    "reason": format!("failed at {ENDPOINT}") },
        "accountLabel": PRIVATE_LABEL, "accountEmail": PRIVATE_ACCOUNT,
        "quota": { "status": "ok", "credentialMessage": format!("Plus {PRIVATE_PROVIDER_LABEL}") },
        "modelPolicy": { "mode": "single", "upstreamModel": "model-kept" }
    });
    let mut runtimes = serde_json::Map::new();
    for app in [
        "claude",
        "codex",
        "gemini",
        "kiro",
        "cursor",
        "antigravity",
        "copilot",
    ] {
        runtimes.insert(app.into(), runtime.clone());
    }
    let mut providers = serde_json::Map::new();
    for app in ["claude", "codex", "gemini"] {
        providers.insert(app.into(), serde_json::json!([
            { "id": "provider-test", "app": app, "name": format!("Account {PRIVATE_PROVIDER_LABEL} {HOST}"),
              "apiUrl": ENDPOINT, "bundleId": "same-bundle",
              "providerIdentity": { "schemaVersion": 1, "familyId": "family.openai_oauth",
                "category": "openai", "displayName": HOST, "catalogVersion": "1", "revision": 1 },
              "kind": "codex_oauth", "enabled": true, "accountLabel": PRIVATE_PROVIDER_LABEL,
              "accountEmail": PRIVATE_ACCOUNT },
            { "id": "unbound-provider", "app": app, "name": "Unbound", "apiUrl": ENDPOINT,
              "accountEmail": "unbound-private@example.test" }
        ]));
    }
    let grant = |email: &str, manager| ShareUserGrant {
        email: email.into(),
        role: "shareto".into(),
        active: true,
        manager,
        ..Default::default()
    };
    let grants = BTreeMap::from([
        (
            "shared@example.com",
            grant("shared@example.com", ShareGrantManager::Manual),
        ),
        (
            "buyer@example.com",
            grant("buyer@example.com", ShareGrantManager::RouterShareMarket),
        ),
    ]);
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET upstream_provider_json=?2, app_runtimes_json=?3,
         app_providers_json=?4, user_grants_json=?5, share_name=?6, description=?7 WHERE share_id=?1",
            params![
                "identity-share",
                runtime.to_string(),
                serde_json::Value::Object(runtimes).to_string(),
                serde_json::Value::Object(providers).to_string(),
                serde_json::to_string(&grants).unwrap(),
                SHARE_NAME,
                DESCRIPTION
            ],
        )
        .unwrap();
    (store, config)
}

fn assert_upstream(value: &impl serde::Serialize, visible: bool) {
    // Only the seller's public fields may repeat the host for non-owners.
    let wire = serde_json::to_string(value)
        .unwrap()
        .replace(&format!(r#""shareName":"{SHARE_NAME}""#), "")
        .replace(&format!(r#""description":"{DESCRIPTION}""#), "");
    assert_eq!(wire.to_ascii_lowercase().contains(HOST), visible);
    assert_eq!(wire.contains("\"apiUrl\""), visible);
}

async fn stored_metadata(store: &AppStore) -> (String, String, String) {
    store.conn.lock().await.query_row(
        "SELECT upstream_provider_json, app_runtimes_json, app_providers_json FROM shares WHERE share_id='identity-share'",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap()
}

fn assert_masked(value: &impl serde::Serialize) {
    let wire = serde_json::to_string(value).unwrap();
    for private in [
        PRIVATE_ACCOUNT,
        PRIVATE_LABEL,
        PRIVATE_PROVIDER_LABEL,
        "unbound-private@example.test",
    ] {
        assert!(!wire.contains(private), "private account leaked: {private}");
    }
    assert!(wire.contains("****"));
}

#[tokio::test]
async fn share_account_identity_browser_views_follow_authorization_and_never_rewrite_storage() {
    let (store, mut config) = fixture().await;
    let before = stored_metadata(&store).await;
    config.admin_emails.insert("admin@example.com".into());
    let proxy = ProxyRegistry::default();
    let geo = ServerGeo {
        lat: None,
        lon: None,
    };
    let message = format!("error sending request for url ({ENDPOINT}/responses)");
    let now = Utc::now().timestamp();
    let mut log = test_share_request_log_entry("upstream-error", "identity-share", now);
    log.share_name = SHARE_NAME.into();
    log.provider_name = HOST.to_uppercase();
    log.error_message = Some(message.clone());
    {
        let conn = store.conn.lock().await;
        upsert_share_request_log_tx(&conn, "identity-installation", log).unwrap();
    }
    let mut check = test_health_check("identity-share", "model-kept", "failed", now);
    check.error_message = Some(message.clone());
    store.record_share_model_health_check(check).await.unwrap();
    store
        .record_share_route_health(
            "identity-share",
            RouteHealthStatus::Unhealthy,
            &message,
            "test",
        )
        .await
        .unwrap();
    for viewer in [
        None,
        Some("admin@example.com"),
        Some("stranger@example.com"),
    ] {
        let dashboard = store
            .dashboard_snapshot_for_viewer(
                &config,
                &geo,
                &proxy,
                viewer,
                None,
                viewer == Some("admin@example.com"),
                &BoardHistoryCache::default(),
            )
            .await
            .unwrap();
        assert_upstream(&dashboard, false);
        let share = dashboard
            .shares
            .iter()
            .find(|s| s.share_id == "identity-share")
            .unwrap();
        assert!(!share.can_manage);
        assert!(!share.can_view_account_identity);
        assert!(!share.can_connect);
        assert_eq!(share.share_name, SHARE_NAME);
        assert_eq!(share.description.as_deref(), Some(DESCRIPTION));
        assert_masked(share);
        assert_eq!(share.app_runtimes.codex.as_ref().unwrap().models.len(), 0);
        assert_eq!(
            share
                .app_runtimes
                .codex
                .as_ref()
                .unwrap()
                .account_email
                .as_deref(),
            Some("p***m@example.test")
        );
        let standalone = store
            .share_view_for_share_url("identity-share", &HashSet::new(), &HashMap::new(), viewer)
            .await
            .unwrap();
        assert_masked(&standalone);
        assert_upstream(&standalone, false);
    }
    for viewer in [
        "Owner@Example.com",
        "shared@example.com",
        "buyer@example.com",
    ] {
        let dashboard = store
            .dashboard_snapshot(&config, &geo, &proxy, Some(viewer))
            .await
            .unwrap();
        let owner = viewer == "Owner@Example.com";
        assert_upstream(&dashboard, owner);
        assert_eq!(dashboard.ticker_shares[0].share_name, SHARE_NAME);
        let log = &dashboard.ticker_shares[0].recent_requests[0];
        assert_eq!(log.share_name, SHARE_NAME);
        assert_eq!(log.error_message.as_deref().unwrap().contains(HOST), owner);
        let standalone = store
            .share_view_for_share_url(
                "identity-share",
                &HashSet::new(),
                &HashMap::new(),
                Some(viewer),
            )
            .await
            .unwrap();
        for share in [&dashboard.shares[0], &standalone] {
            assert_upstream(share, owner);
            assert_eq!(share.share_name, SHARE_NAME);
            assert_eq!(share.description.as_deref(), Some(DESCRIPTION));
            assert!(share.can_view_account_identity);
            assert!(share.can_connect);
            assert_eq!(share.can_manage, viewer == "Owner@Example.com");
            assert_eq!(
                share
                    .app_runtimes
                    .codex
                    .as_ref()
                    .unwrap()
                    .account_email
                    .as_deref(),
                Some(PRIVATE_ACCOUNT)
            );
            assert_eq!(
                share.app_providers.codex[0].account_label.as_deref(),
                Some(PRIVATE_PROVIDER_LABEL)
            );
            if !share.can_manage {
                assert_eq!(
                    share.app_providers.codex[1].account_email.as_deref(),
                    Some("u***e@example.test")
                );
            }
        }
    }
    let mine = store
        .list_user_shares(
            &config,
            "shared@example.com",
            &HashSet::new(),
            &HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(mine.shares[0].share_name, SHARE_NAME);
    assert_eq!(mine.shares[0].description.as_deref(), Some(DESCRIPTION));
    let raw = stored_metadata(&store).await;
    assert_eq!(raw, before);
    for stored in [&raw.0, &raw.1, &raw.2] {
        assert!(stored.contains(PRIVATE_ACCOUNT));
        assert!(stored.contains(ENDPOINT));
    }
    assert!(raw.0.contains(PRIVATE_LABEL));
    assert!(raw.1.contains(PRIVATE_LABEL));
    assert!(raw.2.contains(PRIVATE_PROVIDER_LABEL));
}

#[tokio::test]
async fn model_routing_share_account_identity_follows_shared_free_and_transferred_access() {
    let (store, config) = fixture().await;
    let before = stored_metadata(&store).await;
    let shared = store
        .get_user_model_routing(&config, "shared@example.com", &HashSet::new())
        .await
        .unwrap();
    assert_eq!(shared.eligible_shares.len(), 1);
    assert_eq!(shared.eligible_shares[0].share_name, SHARE_NAME);
    assert_upstream(&shared, false);
    assert_eq!(shared.eligible_shares[0].access, "shared");
    assert!(shared.eligible_shares[0].can_view_account_identity);
    assert_eq!(
        shared.eligible_shares[0].app_capabilities[0]
            .account_email
            .as_deref(),
        Some(PRIVATE_ACCOUNT)
    );
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET free_access=1 WHERE share_id='identity-share'",
            [],
        )
        .unwrap();
    let free = store
        .get_user_model_routing(&config, "stranger@example.com", &HashSet::new())
        .await
        .unwrap();
    assert_eq!(free.eligible_shares[0].access, "free");
    assert_upstream(&free, false);
    assert!(free.eligible_shares[0].can_view_account_identity);
    assert_eq!(
        free.eligible_shares[0].app_capabilities[0]
            .account_email
            .as_deref(),
        Some(PRIVATE_ACCOUNT)
    );
    let owner = store
        .get_user_model_routing(&config, "owner@example.com", &HashSet::new())
        .await
        .unwrap();
    assert_upstream(&owner, true);
    assert_eq!(
        owner.eligible_shares[0].app_capabilities[0]
            .account_email
            .as_deref(),
        Some(PRIVATE_ACCOUNT)
    );
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET owner_email='next@example.com' WHERE share_id='identity-share'",
            [],
        )
        .unwrap();
    let previous = store
        .get_user_model_routing(&config, "owner@example.com", &HashSet::new())
        .await
        .unwrap();
    assert_eq!(previous.eligible_shares[0].access, "free");
    assert_upstream(&previous, false);
    assert!(previous.eligible_shares[0].can_view_account_identity);
    let next = store
        .get_user_model_routing(&config, "next@example.com", &HashSet::new())
        .await
        .unwrap();
    assert_eq!(next.eligible_shares[0].access, "owner");
    assert_upstream(&next, true);
    assert_eq!(
        next.eligible_shares[0].app_capabilities[0]
            .account_email
            .as_deref(),
        Some(PRIVATE_ACCOUNT)
    );
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET owner_email=NULL, free_access=0 WHERE share_id='identity-share'",
            [],
        )
        .unwrap();
    let missing = store
        .get_user_model_routing(&config, "next@example.com", &HashSet::new())
        .await
        .unwrap();
    assert!(missing.eligible_shares.is_empty());
    assert_eq!(stored_metadata(&store).await, before);
}

#[tokio::test]
async fn share_account_identity_rechecks_free_access_revocation_and_expiry_without_relogin() {
    let (store, config) = fixture().await;
    let proxy = ProxyRegistry::default();
    let geo = ServerGeo {
        lat: None,
        lon: None,
    };
    let now = Utc::now().timestamp_millis();
    for (free, active, expiry, viewer, expected) in [
        (false, true, None, Some("shared@example.com"), true),
        (false, false, None, Some("shared@example.com"), false),
        (
            false,
            true,
            Some(now - 1),
            Some("shared@example.com"),
            false,
        ),
        (
            true,
            true,
            Some(now - 1),
            Some("stranger@example.com"),
            true,
        ),
        (true, true, None, None, false),
        (false, true, None, Some("stranger@example.com"), false),
    ] {
        let grants = BTreeMap::from([(
            "shared@example.com",
            ShareUserGrant {
                email: "shared@example.com".into(),
                role: "shareto".into(),
                active,
                policy: crate::models::ShareUserPolicy {
                    expires_at: expiry,
                    ..Default::default()
                },
                ..Default::default()
            },
        )]);
        store.conn.lock().await.execute(
            "UPDATE shares SET free_access=?1, user_grants_json=?2 WHERE share_id='identity-share'",
            params![free, serde_json::to_string(&grants).unwrap()],
        ).unwrap();
        let dashboard = store
            .dashboard_snapshot(&config, &geo, &proxy, viewer)
            .await
            .unwrap();
        let standalone = store
            .share_view_for_share_url("identity-share", &HashSet::new(), &HashMap::new(), viewer)
            .await
            .unwrap();
        for share in [&dashboard.shares[0], &standalone] {
            assert_eq!(share.can_view_account_identity, expected);
            assert_eq!(share.can_connect, expected);
            assert!(!share.can_manage);
            if expected {
                assert_eq!(
                    share
                        .app_runtimes
                        .codex
                        .as_ref()
                        .unwrap()
                        .account_email
                        .as_deref(),
                    Some(PRIVATE_ACCOUNT)
                );
            } else {
                assert_masked(share);
            }
        }
    }
}

#[tokio::test]
async fn share_account_identity_shared_users_do_not_inherit_unrelated_standalone_accounts() {
    let (store, _) = fixture().await;
    let mut runtimes: serde_json::Value = serde_json::from_str(
        &store
            .conn
            .lock()
            .await
            .query_row(
                "SELECT app_runtimes_json FROM shares WHERE share_id='identity-share'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
    )
    .unwrap();
    // Matching a display name alone is not proof that two accounts are equal.
    runtimes["cursor"]["accountEmail"] = serde_json::json!("unrelated-cursor@example.test");
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET app_runtimes_json=?1 WHERE share_id='identity-share'",
            params![runtimes.to_string()],
        )
        .unwrap();
    let view = store
        .share_view_for_share_url(
            "identity-share",
            &HashSet::new(),
            &HashMap::new(),
            Some("shared@example.com"),
        )
        .await
        .unwrap();
    assert!(view.can_view_account_identity);
    assert_eq!(
        view.app_runtimes
            .codex
            .as_ref()
            .unwrap()
            .account_email
            .as_deref(),
        Some(PRIVATE_ACCOUNT)
    );
    assert!(
        !serde_json::to_string(&view)
            .unwrap()
            .contains("unrelated-cursor@example.test")
    );
    assert_eq!(
        view.app_runtimes
            .cursor
            .as_ref()
            .unwrap()
            .account_email
            .as_deref(),
        Some("u***r@example.test")
    );
}

#[tokio::test]
async fn legacy_personal_only_preference_never_hides_a_share() {
    let (store, config) = fixture().await;
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET personal_only=1 WHERE share_id='identity-share'",
            [],
        )
        .unwrap();
    for viewer in [
        None,
        Some("stranger@example.com"),
        Some("shared@example.com"),
        Some("owner@example.com"),
    ] {
        let dashboard = store
            .dashboard_snapshot(
                &config,
                &ServerGeo {
                    lat: None,
                    lon: None,
                },
                &ProxyRegistry::default(),
                viewer,
            )
            .await
            .unwrap();
        assert!(!dashboard.shares.is_empty(), "{viewer:?}");
        assert!(!dashboard.ticker_shares.is_empty(), "{viewer:?}");
        store
            .share_view_for_share_url("identity-share", &HashSet::new(), &HashMap::new(), viewer)
            .await
            .unwrap();
    }
}
