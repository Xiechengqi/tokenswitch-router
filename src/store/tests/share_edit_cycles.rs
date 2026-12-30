use super::*;
use crate::models::{ShareSettingsUpdateRequest, share_settings_fingerprint};
use axum::{Json, routing::post};
use serde_json::{Value, json};

const OWNER: &str = "owner@example.com";
const SHARE: &str = "cycle-share";

async fn fixture(store: &AppStore) -> SigningKey {
    let signer = insert_signed_installation(store, "inst-1").await;
    insert_client_tunnel(store, "inst-1", OWNER, TEST_CLIENT_SUBDOMAIN).await;
    insert_share(store, "inst-1", SHARE, &test_share_host("cycle"), "active").await;
    signer
}

#[tokio::test]
async fn sync_cycle_conflict_retries_once_only_for_a_matching_batch() {
    for (scenario, expected_calls) in [("jitter", 2), ("reset", 1), ("mixed", 1), ("again", 2)] {
        let dir = crate::test_support::TestDirectory::new().unwrap();
        let mut config = crate::proxy::tests::proxy_test_config("cycle");
        config.database.path = dir.path().join("router.db");
        let state = crate::proxy::tests::proxy_test_state(&config, Default::default());
        let store = &state.store;
        fixture(store).await;
        let old = json!({"streamIncarnation":"s","sourceRef":"a","sourceEpoch":1,"bucketId":"weekly",
            "cycleId":"old","cycleSequence":1,"cycleRevision":2,"startsAtMs":1000,"endsAtMs":100000,
            "basis":"upstreamWindow","observedAtMs":2000,"eventId":"initial"});
        let mut current = old.clone();
        current["cycleRevision"] = json!(3);
        current["endsAtMs"] = json!(101000);
        if scenario == "reset" {
            current["cycleId"] = json!("new");
        }
        let mut user = old.clone();
        if scenario == "mixed" {
            user["sourceEpoch"] = json!(2);
        }
        let id = Uuid::new_v4();
        let input: ShareSettingsUpdateRequest = serde_json::from_value(json!({
            "operationId":id,"baseConfigRevision":0,
            "patch":{"description":"saved","expectedAccountCycle":old,"userUsageEdits":{
                "a@example.com":{"action":"set","targetTokens":50,"expectedGrantRevision":4,"expectedAccountCycle":old},
                "b@example.com":{"action":"clear","expectedGrantRevision":7,"expectedAccountCycle":user}
            }}
        })).unwrap();
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let reply_cycle = current.clone();
        let app = Router::new().route("/_ctl/apply_share_settings", post(move |Json(body):Json<Value>| {
            let count = seen.fetch_add(1, AtomicOrdering::SeqCst);
            let cycle = reply_cycle.clone();
            async move {
                if count == 0 || scenario != "jitter" {
                    return (StatusCode::CONFLICT, Json(json!({"code":"QUOTA_CYCLE_CONFLICT",
                        "error":"cycle changed","details":{"accountQuotaCycle":cycle}})));
                }
                let patch: ShareSettingsPatch = serde_json::from_value(body["patch"].clone()).unwrap();
                let mut share = test_share_descriptor(SHARE, &test_share_host("cycle"));
                share.description = Some("saved".into());
                share.config_revision = 1;
                share.descriptor_generation = 1;
                share.descriptor_fingerprint = "a".repeat(64);
                (StatusCode::OK, Json(json!({"ok":true,"share":share,"settingsReceipt":{
                    "operationId":id,"configRevision":1,"patchFingerprint":share_settings_fingerprint(SHARE,&patch)
                }})))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        state
            .proxy
            .set_route(
                test_share_host("cycle"),
                listener.local_addr().unwrap().to_string(),
                None,
                Some(SHARE.into()),
                None,
                false,
                -1,
                None,
            )
            .await;
        let client = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result =
            crate::api::update_share_settings_with_email(&state, SHARE, OWNER, input).await;
        client.abort();
        assert_eq!(
            calls.load(AtomicOrdering::SeqCst),
            expected_calls,
            "{scenario}"
        );
        let edit = store
            .share_settings_edit_for_owner(SHARE, &id.to_string(), OWNER)
            .await
            .unwrap();
        if scenario == "jitter" {
            assert!(result.unwrap().applied_synchronously);
            assert_eq!(edit.status, "applied");
            let patch = serde_json::to_value(edit.patch).unwrap();
            assert_eq!(patch["expectedAccountCycle"], current);
            assert_eq!(patch["editContext"]["expectedConfigRevision"], 0);
            for (email, revision) in [("a@example.com", 4), ("b@example.com", 7)] {
                assert_eq!(
                    patch["userUsageEdits"][email]["expectedAccountCycle"],
                    current
                );
                assert_eq!(
                    patch["userUsageEdits"][email]["expectedGrantRevision"],
                    revision
                );
            }
        } else {
            assert!(
                matches!(result, Err(AppError::Coded { code, .. }) if code == "QUOTA_CYCLE_CONFLICT")
            );
            assert_eq!(edit.status, "rejected");
            assert_eq!(edit.error_message.as_deref(), Some("cycle changed"));
            let conn = store.conn.lock().await;
            assert!(
                get_dashboard_active_share_edit(&conn, SHARE)
                    .unwrap()
                    .is_none()
            );
            assert!(
                conn.query_row(
                    "SELECT retired_at IS NOT NULL FROM share_edit_requests WHERE id=?1",
                    params![edit.id],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
            );
        }
    }
}

#[tokio::test]
async fn only_owner_can_dismiss_a_background_failure_and_pending_is_untouched() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let key = fixture(&store).await;
    let create = || {
        store.create_share_settings_edit(
            SHARE,
            OWNER,
            ShareSettingsPatch {
                description: Some(Some("change".into())),
                ..Default::default()
            },
        )
    };
    let edit = create().await.unwrap().edit;
    store
        .dismiss_rejected_share_edit(SHARE, &edit.id, OWNER)
        .await
        .unwrap();
    assert!(
        store
            .is_share_edit_pending(&edit.id, edit.revision)
            .await
            .unwrap()
    );
    let ack = json!({"editId":edit.id,"revision":edit.revision,"status":"rejected","errorMessage":"grant changed"});
    let timestamp = Utc::now().timestamp_millis();
    let nonce = Uuid::new_v4().to_string();
    let signature = sign_test_payload_json(
        &key,
        "inst-1",
        "share_edit_ack",
        &json!({"ack":ack}).to_string(),
        timestamp,
        &nonce,
    );
    store
        .ack_share_edit(
            share_edit_ack_request_from_wire(
                "inst-1",
                timestamp,
                &nonce,
                &signature,
                &ack.to_string(),
            ),
            ClientMetadata {
                ip: None,
                country_code: None,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        store
            .dismiss_rejected_share_edit(SHARE, &edit.id, "other@example.com")
            .await,
        Err(AppError::Forbidden(_))
    ));
    {
        let conn = store.conn.lock().await;
        assert_eq!(
            list_active_share_edits(&conn).unwrap()[SHARE]
                .error_message
                .as_deref(),
            Some("grant changed")
        );
    }
    for _ in 0..2 {
        store
            .dismiss_rejected_share_edit(SHARE, &edit.id, OWNER)
            .await
            .unwrap();
    }
    assert!(
        get_dashboard_active_share_edit(&*store.conn.lock().await, SHARE)
            .unwrap()
            .is_none()
    );
    let old = create().await.unwrap().edit;
    store
        .mark_share_edit_rejected(&old.id, "previous failure")
        .await
        .unwrap();
    let latest = create().await.unwrap().edit;
    let conn = store.conn.lock().await;
    conn.execute(
        "UPDATE share_edit_requests SET status='applied' WHERE id=?1",
        params![latest.id],
    )
    .unwrap();
    assert!(!list_active_share_edits(&conn).unwrap().contains_key(SHARE));
    assert!(
        get_dashboard_active_share_edit(&conn, SHARE)
            .unwrap()
            .is_none()
    );
}
