use super::*;
use crate::models::{ShareAppProvider, ShareProviderHealth, ShareProviderModelPolicy};
use crate::store::provider_change::{Previous, changes};
use serde_json::{Value, json};

const INSTALL: &str = "provider-chat";
const SHARE: &str = "provider-notices";
const HOST: &str = "coding--sample";

fn bind(share: &mut ShareDescriptor, id: &str, family: &str) {
    let examples: Vec<Value> = serde_json::from_str(include_str!(
        "../../../assets/provider-identity-fixtures.json"
    ))
    .unwrap();
    let example = examples.iter().find(|f| f["name"] == family).unwrap();
    let identity =
        serde_json::from_value(example["appProviders"]["codex"][0]["providerIdentity"].clone())
            .unwrap();
    share.provider_id = Some(id.into());
    share.bindings.insert("codex".into(), id.into());
    share.app_providers.codex = vec![ShareAppProvider {
        id: id.into(),
        app: "codex".into(),
        is_current: true,
        enabled: true,
        name: "Seller nickname".into(),
        account_label: Some("Secret account".into()),
        account_email: Some("private@example.com".into()),
        api_url: Some("https://upstream.example.com/private".into()),
        provider_identity: Some(identity),
        ..Default::default()
    }];
}

fn save(conn: &Connection, share: &ShareDescriptor, expected: i64) {
    upsert_share_tx(conn, INSTALL, share.clone()).unwrap();
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM client_chat_system_outbox WHERE event_type='share_provider_changed'",
        [], |r| r.get(0),
    ).unwrap();
    assert_eq!(count, expected, "revision {}", share.config_revision);
}

#[tokio::test]
async fn configuration_runtime_and_backfills_do_not_announce_switches() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    insert_installation(&store, INSTALL).await;
    let conn = store.conn.lock().await;
    let mut share = test_share_descriptor(SHARE, HOST);
    let user = "visitor@example.com";
    share
        .user_grants
        .insert(user.into(), test_share_user_grant(user, "shareto", 100));
    share.upstream_provider = Some(test_upstream_provider("model-a"));
    save(&conn, &share, 0);
    let update = |s: &mut ShareDescriptor| {
        s.config_revision += 1;
        save(&conn, s, 0);
    };
    share.user_grants.get_mut(user).unwrap().policy.token_limit = Some(200);
    update(&mut share);
    share
        .user_grants
        .get_mut(user)
        .unwrap()
        .policy
        .parallel_limit = Some(4);
    update(&mut share);
    share.description = Some("Updated description".into());
    update(&mut share);
    share.upstream_provider.as_mut().unwrap().quota_percent = Some(41.5);
    update(&mut share);
    share.upstream_provider.as_mut().unwrap().health = Some(ShareProviderHealth {
        healthy: true,
        ..Default::default()
    });
    update(&mut share);
    share.upstream_provider.as_mut().unwrap().model_policy =
        Some(ShareProviderModelPolicy::Single {
            upstream_model: "model-b".into(),
        });
    share.app_runtimes.codex = share.upstream_provider.clone();
    update(&mut share);
    share.upstream_provider.as_mut().unwrap().account_email =
        Some("new-account@example.com".into());
    update(&mut share);
    conn.execute(
        "UPDATE shares SET bindings_json=NULL, provider_id='old-id' WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    update(&mut share);

    // The Router drops an unusable Gemini ingress and reselects the primary
    // binding. The seller did not remove that app.
    conn.execute(
        r#"UPDATE shares SET bindings_json='{"gemini":"expired","codex":"provider-test"}'
                    WHERE share_id=?1"#,
        params![SHARE],
    )
    .unwrap();
    share.app_type = "gemini".into();
    share.provider_id = Some("expired".into());
    share.bindings.insert("gemini".into(), "expired".into());
    update(&mut share);
}

#[tokio::test]
async fn accepted_changes_reach_the_anonymous_chat_api_once_per_revision() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use axum::{body::Body, extract::ConnectInfo, http::Request};
    use tower::ServiceExt;

    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = proxy_test_config("provider-chat");
    config.database.path = dir.path().join("router.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    let state = proxy_test_state(&config, Default::default());
    let store = &state.store;
    insert_installation(store, INSTALL).await;
    insert_chat_user(store, "seller", "owner@example.com").await;
    let room = ensure_test_chat_room(store, INSTALL).await;
    {
        let conn = store.conn.lock().await;
        let mut share = test_share_descriptor(SHARE, HOST);
        bind(&mut share, "private-id-a", "family.openai_oauth");
        save(&conn, &share, 0);
        // Same revision, including a replay. A rejected descriptor must not consume the key.
        let mut rejected = share.clone();
        rejected.descriptor_fingerprint = "other".into();
        bind(&mut rejected, "private-id-x", "family.openai_oauth");
        save(&conn, &rejected, 0);
        bind(&mut share, "private-id-b", "family.workbuddy_oauth");
        save(&conn, &share, 1);
        save(&conn, &share, 1);
        share.config_revision += 1;
        bind(&mut share, "private-id-c", "family.workbuddy_oauth");
        save(&conn, &share, 2);
        share.config_revision += 1;
        bind(&mut share, "private-id-d", "family.custom_http");
        save(&conn, &share, 3);
        share.config_revision += 1;
        share
            .bindings
            .insert("claude".into(), "private-id-e".into());
        share.support.claude = true;
        save(&conn, &share, 4);
        share.config_revision += 1;
        share.bindings.remove("claude");
        share.support.claude = false;
        save(&conn, &share, 5);
        // Reusing an already announced revision must not create a second notice.
        bind(&mut share, "private-id-f", "family.openai_oauth");
        save(&conn, &share, 5);
    }
    assert_eq!(
        store.process_client_chat_system_outbox(10).await.unwrap(),
        5
    );
    assert_eq!(
        store
            .list_visited_chat_rooms("seller")
            .await
            .unwrap()
            .rooms
            .len(),
        1
    );
    let app = crate::api::router(state);
    for path in [
        format!("/v1/chat/rooms/{room}/messages"),
        format!("/v1/chat/clients/{INSTALL}/room"),
    ] {
        let request = Request::get(&path)
            .header("host", &config.tunnel_domain)
            .extension(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let raw = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        let text = std::str::from_utf8(&raw).unwrap();
        for secret in [
            "private-id",
            "Seller nickname",
            "Secret account",
            "@",
            "upstream.example.com",
            "providerId",
        ] {
            assert!(!text.contains(secret), "leaked {secret}");
        }
        let result: Value = serde_json::from_slice(&raw).unwrap();
        if let Some(rows) = result["messages"].as_array() {
            assert_eq!(rows.len(), 5);
            let expected = [
                (
                    "switched",
                    "Codex provider changed from OpenAI OAuth to WorkBuddy.",
                ),
                ("switched", "Codex moved to another WorkBuddy provider."),
                ("switched", "Codex provider changed."),
                ("added", "Added Claude."),
                ("removed", "No longer offers Claude."),
            ];
            for (message, (change, sentence)) in rows.iter().zip(expected) {
                let payload = &message["eventPayload"];
                assert_eq!(message["body"], format!("{HOST}: {sentence}"));
                assert_eq!(payload["summary"], message["body"]);
                assert_eq!(payload["changes"].as_array().unwrap().len(), 1);
                assert_eq!(payload["changes"][0]["change"], change);
            }
            assert_eq!(
                rows[2]["eventPayload"]["changes"],
                json!([{"app":"codex","change":"switched"}])
            );
        } else {
            assert_eq!(
                result["room"]["lastMessage"]["body"],
                format!("{HOST}: No longer offers Claude.")
            );
        }
    }
}

#[test]
fn legacy_bindings_must_be_comparable_and_valid() {
    let mut next = test_share_descriptor(SHARE, HOST);
    let diff = |next: &ShareDescriptor, raw: Option<&str>, id: Option<&str>| {
        changes(
            Previous {
                bindings: raw.map(str::to_owned),
                app_type: "codex".into(),
                provider_id: id.map(str::to_owned),
                source: None,
            },
            &Default::default(),
            next,
            false,
        )
    };
    for raw in [
        None,
        Some("{}"),
        Some("{"),
        Some(r#"{"codex":""}"#),
        Some(r#"{"other":"x"}"#),
    ] {
        assert!(diff(&next, raw, Some("old")).is_empty());
    }
    next.bindings.clear();
    assert!(diff(&next, Some(r#"{"codex":"old"}"#), Some("old")).is_empty());
    assert!(diff(&next, Some("{"), Some("old")).is_empty());
    for id in [None, Some(""), Some("provider-test")] {
        assert!(diff(&next, None, id).is_empty());
    }
    assert_eq!(
        diff(&next, Some("{}"), Some("old")),
        vec![json!({"app":"codex","change":"switched"})]
    );
    next.provider_id = None;
    assert!(diff(&next, None, Some("old")).is_empty());
}

#[test]
fn mixed_share_uses_one_public_identity_per_app_and_drops_free_text_on_both_projections() {
    let mut next = test_share_descriptor(SHARE, HOST);
    bind(&mut next, "private-id-a", "family.openai_oauth");
    next.app_providers.codex[0]
        .provider_identity
        .as_mut()
        .unwrap()
        .display_name = "OpenAI".into();
    let old = next.app_providers.clone();
    let diff = |share: &ShareDescriptor, source: Option<&str>| {
        changes(
            Previous {
                bindings: Some(r#"{"gemini":"private-id-g","codex":"private-id-a"}"#.into()),
                app_type: "gemini".into(),
                provider_id: None,
                source: source.map(str::to_owned),
            },
            &old,
            share,
            false,
        )
    };
    next.bindings.insert("claude".into(), "private-id-b".into());
    bind(&mut next, "private-id-c", "family.workbuddy_oauth");
    let expected = json!([
        {"app":"claude","change":"added"},
        {"app":"codex","change":"switched","from":"OpenAI","to":"WorkBuddy"},
        {"app":"gemini","change":"removed"}
    ]);
    let mut items = diff(&next, None);
    assert_eq!(items, *expected.as_array().unwrap());
    items[1]["providerId"] = json!("private-id-c");
    items[1]["private"] = json!({"email":"private@example.com"});
    let projected = client_chat::market_event_for_chat(&json!({
        "marketKind":"share", "subdomain":HOST, "shareName":"owner@example.com",
        "ownerEmail":"owner@example.com", "changes":items,
    }));
    assert_eq!(projected["changes"], expected);
    assert_eq!(client_chat::market_event_for_chat(&projected), projected);
    assert_eq!(
        projected["summary"],
        format!(
            "{HOST}: Added Claude. {HOST}: Codex provider changed from OpenAI to WorkBuddy. {HOST}: No longer offers Gemini."
        )
    );
    let generic = json!({"app":"codex","change":"switched"});
    assert_eq!(
        diff(&next, Some(r#"{"profile":"codex.custom_http"}"#))[1],
        generic
    );
    let other_custom = r#"{"profile":"codex.openai_oauth","interfaces":{"claude":{"profile":"claude.custom_http"}}}"#;
    assert_eq!(diff(&next, Some(other_custom))[1], expected[1]);
    for name in [
        "Seller nickname",
        "Secret account",
        "private@example.com",
        "https://upstream.example.com",
    ] {
        next.app_providers.codex[0]
            .provider_identity
            .as_mut()
            .unwrap()
            .display_name = name.into();
        assert_eq!(diff(&next, None)[1], generic);
    }
    next.app_providers.codex[0].provider_identity = None;
    assert_eq!(diff(&next, None)[1], generic);
}
