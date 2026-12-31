use super::*;
use serde_json::json;

fn snapshot(s: &ShareDescriptor) -> ShareRuntimeSnapshotResponse {
    serde_json::from_value(json!({
        "shareId":s.share_id,"queriedAt":Utc::now().timestamp(),"support":s.support,
        "appRuntimes":s.app_runtimes,"appProviders":s.app_providers
    }))
    .unwrap()
}

#[tokio::test]
async fn descriptor_and_runtime_still_reject_the_same_bad_projection() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let mut share = test_share_descriptor("sample-write", "sample-write");
    let mut runtime = crate::account_credits::sample(Utc::now().timestamp_millis());
    runtime.provider_type = Some("claude".into());
    share.app_runtimes.codex = Some(runtime);
    share.app_providers.codex.push(ShareAppProvider {
        model_probe: Some(test_provider_model_probe("gemini", "sample")),
        ..Default::default()
    });
    let bad = snapshot(&share);
    for error in [
        normalize_share_descriptor_fields(&mut share).unwrap_err(),
        upsert_share_tx(&*store.conn.lock().await, "sample", share.clone()).unwrap_err(),
    ] {
        assert!(
            matches!(error, AppError::BadRequest(ref s) if s == "invalid CodeBuddy credit boundary")
        );
    }
    let error = store.record_share_runtime_snapshot(bad).await.unwrap_err();
    assert!(
        matches!(error, AppError::BadRequest(ref s) if s == "invalid CodeBuddy credit boundary")
    );
    share.app_runtimes.codex = None;
    assert!(
        matches!(normalize_share_descriptor_fields(&mut share), Err(AppError::BadRequest(s)) if s == "invalid codex modelProbe in Share contract")
    );
}

async fn examples() -> AppStore {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    insert_installation(&store, "sample").await;
    for id in ["sample-a", "sample-b", "sample-c"] {
        insert_share(&store, "sample", id, id, "active").await;
        set_shareto_users(&store, id, &["reader@example.com"]).await;
    }
    store
}

#[tokio::test]
async fn share_for_test_recovers_bindings_and_display_fields_without_widening_access() {
    let store = examples().await;
    store.conn.lock().await.execute_batch(
        r#"UPDATE shares SET bindings_json='{' WHERE share_id='sample-a';
           UPDATE share_bindings SET provider_id='image-provider'
             WHERE share_id='sample-a' AND app_type='codex';
           UPDATE shares SET app_runtimes_json='{"codex":{"app":"codex","kind":"sample","quota":false}}'
             WHERE share_id='sample-b';
           UPDATE shares SET app_providers_json='{"codex":[{"app":"codex","id":"provider-test",
             "name":"Sample","enabled":true,"codexImageGenerationEnabled":true,"quota":false}]}'
             WHERE share_id='sample-c';"#,
    ).unwrap();

    let a = store.get_share_for_test("sample-a").await.unwrap().unwrap();
    let b = store.get_share_for_test("sample-b").await.unwrap().unwrap();
    let c = store.get_share_for_test("sample-c").await.unwrap().unwrap();
    for share in [&a, &b, &c] {
        assert!(share.can_test_connection(READER));
        assert!(!share.can_test_connection("stranger@example.com"));
    }
    assert_eq!(a.bindings["codex"], "image-provider");
    assert_eq!(a.bindings["claude"], "provider-test");
    assert_eq!(b.bindings["codex"], "provider-test");
    assert!(b.app_runtimes.codex.unwrap().quota.is_none());
    let provider = &c.app_providers.codex[0];
    assert_eq!(provider.id, c.bindings["codex"]);
    assert!(
        provider.enabled && provider.codex_image_generation_enabled && provider.quota.is_none()
    );

    store
        .conn
        .lock()
        .await
        .execute_batch(
            "DELETE FROM share_bindings WHERE share_id='sample-a';
         UPDATE shares SET bindings_json='{}' WHERE share_id='sample-b';",
        )
        .unwrap();
    for id in ["sample-a", "sample-b"] {
        let share = store.get_share_for_test(id).await.unwrap().unwrap();
        assert!(share.bindings.is_empty());
    }
}

#[tokio::test]
async fn share_for_test_rejects_unreadable_or_unsafe_grants_even_on_a_free_share() {
    let store = examples().await;
    store
        .conn
        .lock()
        .await
        .execute_batch(
            r#"UPDATE shares SET free_access=1, user_grants_json='{' WHERE share_id='sample-a';
           UPDATE shares SET free_access=1, user_grants_json=json_set(user_grants_json,
             '$."reader@example.com".policy.parallelLimit',0) WHERE share_id='sample-b';"#,
        )
        .unwrap();
    for id in ["sample-a", "sample-b"] {
        assert!(matches!(
            store.get_share_for_test(id).await,
            Err(AppError::Internal(_))
        ));
    }
}

fn stored_runtime(c: &Connection, value: &str, requests: bool) -> ShareAppRuntimes {
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1 WHERE share_id='sample-b'",
        params![value],
    )
    .unwrap();
    c.query_row(
        "SELECT app_runtimes_json FROM shares WHERE share_id='sample-b'",
        [],
        |row| {
            Ok(super::super::share_read::Snapshot::new("sample-b", 12)
                .runtimes(row.get(0)?, requests))
        },
    )
    .unwrap()
}

#[tokio::test]
async fn isolate_each_display_field_and_keep_the_other_apps_and_accounts() {
    let store = examples().await;
    let c = store.conn.lock().await;
    let mut good = crate::account_credits::sample(Utc::now().timestamp_millis());
    good.model_probe = Some(test_provider_model_probe("openai", "sample"));
    let provider = ShareAppProvider {
        id: "provider-test".into(),
        name: "Sample".into(),
        app: "codex".into(),
        health: good.health.clone(),
        quota: good.quota.clone(),
        provider_type: good.provider_type.clone(),
        model_probe: good.model_probe.clone(),
        ..Default::default()
    };
    for field in ["quota", "health", "modelProbe"] {
        for bad in [json!(true), json!({"unknown":1})] {
            let mut runtime = json!(good);
            let mut p = json!(provider);
            if bad.is_boolean() {
                runtime[field] = bad.clone();
                p[field] = bad;
            } else {
                runtime[field]["unknown"] = json!(1);
                p[field]["unknown"] = json!(1);
            }
            let apps = stored_runtime(&c, &json!({"codex":runtime,"kiro":good}).to_string(), false);
            let r = apps.codex.unwrap();
            assert_eq!(r.quota.is_none(), field == "quota");
            assert_eq!(r.health.is_none(), field == "health");
            assert_eq!(r.model_probe.is_none(), field == "modelProbe");
            assert_eq!(json!(apps.kiro), json!(good));
            c.execute(
                "UPDATE shares SET app_providers_json=?1 WHERE share_id='sample-b'",
                params![json!({"codex":[p,{"id":"lost","future":true},provider]}).to_string()],
            )
            .unwrap();
            let saved = stored_provider_presentation(&c, "sample-b").unwrap();
            assert_eq!(saved.codex.len(), 2);
            let p = &saved.codex[0];
            assert_eq!(p.quota.is_none(), field == "quota");
            assert_eq!(p.health.is_none(), field == "health");
            assert_eq!(p.model_probe.is_none(), field == "modelProbe");
            assert_eq!(json!(saved.codex[1]), json!(provider));
        }
    }
    good.model_probe.as_mut().unwrap().method = "GET".into();
    let r = stored_runtime(&c, &json!({"codex":good}).to_string(), false)
        .codex
        .unwrap();
    assert!(r.model_probe.is_none() && r.health.is_some() && r.quota.is_some());
    c.execute(
        "UPDATE shares SET app_providers_json=?1 WHERE share_id='sample-b'",
        params![
            json!({"codex":[provider,{"id":"provider-test","future":true}],"futureApp":[{}]})
                .to_string()
        ],
    )
    .unwrap();
    // Removing an unreadable duplicate must never turn an ambiguous binding into a unique one.
    assert!(
        stored_provider_presentation(&c, "sample-b")
            .unwrap()
            .codex
            .is_empty()
    );
}

#[tokio::test]
async fn a_bad_quota_removes_only_inferred_blocks() {
    let store = examples().await;
    let c = store.conn.lock().await;
    let spent = crate::account_credits::spent(Utc::now().timestamp_millis());
    for requests in [true, false] {
        for structural in [true, false] {
            for inferred in [true, false] {
                let mut raw = json!(spent);
                let r = &mut raw["codex"];
                if !inferred {
                    r["quota"]["blockedReason"] = json!("client");
                }
                if structural {
                    r["quota"]["future"] = json!(1);
                } else {
                    r["providerType"] = json!("claude");
                }
                let cleaned = stored_runtime(&c, &raw.to_string(), requests)
                    .codex
                    .unwrap();
                assert!(cleaned.quota.is_none());
                assert_eq!(cleaned.quota_blocked, (!inferred).then_some(true));
            }
        }
    }
    let r = stored_runtime(&c, &json!(spent).to_string(), true)
        .codex
        .unwrap();
    assert!(r.quota.is_some() && r.quota_blocked.is_none());
}

fn capture_log(read: impl FnOnce()) -> String {
    use std::sync::Mutex;
    let log = Arc::new(Mutex::new(Vec::<u8>::new()));
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let copy = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_writer(move || Capture(copy.clone()))
        .finish();
    tracing::subscriber::with_default(subscriber, read);
    String::from_utf8(log.lock().unwrap().clone()).unwrap()
}

#[test]
fn one_redacted_warning_per_share_and_field() {
    let text = capture_log(|| {
        for _ in 0..100 {
            super::super::share_read::Snapshot::new("sample-log", 12).runtimes(
                Some(r#"{"codex":{"private":"private@example.com"}}"#.into()),
                false,
            );
        }
    });
    assert_eq!(text.lines().count(), 1);
    assert!(text.contains("sample-log") && text.contains("app_runtimes_json"));
    assert!(!text.contains("private") && !text.contains('@') && !text.contains('{'));
}

#[tokio::test]
async fn read_keeps_quota_and_probes_outside_write_validation_without_warning() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    insert_installation(&store, "sample").await;
    let c = store.conn.lock().await;
    let mut share = test_share_descriptor("sample-slots", "sample-slots");
    let mut runtimes = json!({});
    for app in ["kiro", "cursor", "antigravity", "copilot"] {
        runtimes[app] = json!({
            "app":app, "kind":"official_oauth", "providerType":app,
            "quota":{"status":"ok", "tiers":[
                {"label":"Sample","utilization":0.5,"expiresAt":"2027-01-01T00:00:00Z"}
            ]}
        });
    }
    share.app_runtimes = serde_json::from_value(runtimes).unwrap();
    share.upstream_provider = Some(ShareUpstreamProvider {
        app: "codex".into(),
        kind: "official_oauth".into(),
        model_probe: Some(test_provider_model_probe("gemini", "sample")),
        ..Default::default()
    });
    upsert_share_tx(&c, "sample", share.clone()).unwrap();
    let read = || {
        c.query_row(
            "SELECT app_runtimes_json, upstream_provider_json FROM shares WHERE share_id=?1",
            params![share.share_id],
            |row| {
                let mut snapshot = super::super::share_read::Snapshot::new(
                    &share.share_id,
                    share.contract_version,
                );
                let apps = snapshot.runtimes(row.get(0)?, false);
                let upstream = snapshot.upstream(row.get(1)?);
                Ok((apps, upstream, snapshot.cleaned))
            },
        )
        .unwrap()
    };
    let log = capture_log(|| {
        let (apps, upstream, cleaned) = read();
        assert_eq!(json!(apps), json!(share.app_runtimes));
        assert_eq!(json!(upstream), json!(share.upstream_provider));
        assert!(!cleaned);
    });
    assert!(log.is_empty());

    // Structural errors still recover field by field in these slots.
    c.execute(
        "UPDATE shares SET app_runtimes_json=json_set(app_runtimes_json,'$.kiro.health',42),
         upstream_provider_json=json_set(upstream_provider_json,'$.modelProbe',42)
         WHERE share_id=?1",
        params![share.share_id],
    )
    .unwrap();
    let (apps, upstream, cleaned) = read();
    assert!(cleaned);
    assert_eq!(json!(apps), json!(share.app_runtimes));
    assert!(upstream.unwrap().model_probe.is_none());
}

#[tokio::test]
async fn replacement_does_not_need_the_old_snapshot_to_decode() {
    let store = examples().await;
    let mut s = test_share_descriptor("sample-b", "sample-b");
    s.app_providers.codex.push(ShareAppProvider {
        id: "provider-test".into(),
        name: "Sample".into(),
        app: "codex".into(),
        ..Default::default()
    });
    s.app_runtimes.codex = Some(crate::account_credits::sample(
        Utc::now().timestamp_millis(),
    ));
    for full in [false, true] {
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE shares SET app_providers_json='{' WHERE share_id='sample-b'",
                [],
            )
            .unwrap();
        if full {
            upsert_share_tx(&*store.conn.lock().await, "sample", s.clone()).unwrap();
        } else {
            store
                .record_share_runtime_snapshot(snapshot(&s))
                .await
                .unwrap();
        }
        let c = store.conn.lock().await;
        assert_eq!(
            stored_provider_presentation(&c, "sample-b").unwrap().codex[0].id,
            "provider-test"
        );
    }
}

async fn dashboard(store: &AppStore, viewer: &str) -> DashboardResponse {
    store
        .dashboard_snapshot(
            &test_config("sample"),
            &ServerGeo {
                lat: None,
                lon: None,
            },
            &ProxyRegistry::default(),
            Some(viewer),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn unreadable_settings_block_readiness_without_reporting_a_manual_pause() {
    let store = examples().await;
    store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET bindings_json='{' WHERE share_id='sample-a';
         UPDATE shares SET share_status='paused' WHERE share_id='sample-b';",
        )
        .unwrap();
    let dash = dashboard(&store, OWNER).await;
    for (status, state, code, severity) in [
        ("unavailable", "degraded", "settings_unreadable", "critical"),
        ("paused", "disabled", "manually_disabled", "info"),
    ] {
        let share = dash
            .shares
            .iter()
            .find(|s| s.share_status == status)
            .unwrap();
        let reason = share.operational_summary.primary_reason.as_ref().unwrap();
        assert_eq!(share.operational_summary.state, state);
        assert_eq!(reason.code, code);
        assert_eq!(reason.severity, severity);
        assert!(!share.service_readiness.ready);
        assert_eq!(
            share.service_readiness.primary_blocker.as_ref(),
            Some(reason)
        );
    }
}

#[tokio::test]
async fn bad_buddy_quota_does_not_hide_a_share_or_modify_stored_json() {
    let store = examples().await;
    let mut r = crate::account_credits::sample(Utc::now().timestamp_millis());
    r.provider_type = Some("claude".into());
    let raw = json!({"codex":r}).to_string();
    {
        let c = store.conn.lock().await;
        c.execute("UPDATE shares SET app_runtimes_json=?1, upstream_provider_json=?2 WHERE share_id='sample-b'",params![raw,json!(r).to_string()]).unwrap();
        for items in [
            matching_shares(&c, None, None).unwrap(),
            matching_shares(&c, Some("owner@example.com"), None).unwrap(),
        ] {
            assert_eq!(items.len(), 3);
            let s = &items[1].1;
            assert!(s.upstream_provider.as_ref().unwrap().quota.is_none());
            assert!(s.app_runtimes.codex.as_ref().unwrap().quota.is_none());
            assert_eq!(s.bindings["codex"], "provider-test");
            assert!(s.user_grants["reader@example.com"].active);
        }
    }
    assert_eq!(dashboard(&store, "owner@example.com").await.shares.len(), 3);
    let routes = store
        .get_user_model_routing(
            &test_config("sample"),
            "reader@example.com",
            &HashSet::new(),
        )
        .await
        .unwrap();
    assert_eq!(routes.eligible_shares.len(), 3);
    let c = store.conn.lock().await;
    assert_eq!(
        raw,
        c.query_row(
            "SELECT app_runtimes_json FROM shares WHERE share_id='sample-b'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap()
    );
}

#[tokio::test]
async fn access_failures_are_local_and_a_single_read_never_reports_absence() {
    let store = examples().await;
    for (field, bad) in [
        ("bindings_json", "{"),
        ("bindings_json", r#"{"codex":1}"#),
        ("user_grants_json", "{"),
        ("user_grants_json", r#"{"reader@example.com":false}"#),
    ] {
        {
            let c = store.conn.lock().await;
            c.execute(
                &format!("UPDATE shares SET {field}=?1, free_access=1 WHERE share_id='sample-b'"),
                params![bad],
            )
            .unwrap();
            assert_eq!(matching_shares(&c, None, None).unwrap().len(), 2, "{field}");
            assert!(
                select_shares(&c, None, None, Some("sample-b")).is_err(),
                "{field}"
            );
            assert!(
                matching_share(&c, "sample-b", "market@example.com").is_err(),
                "{field}"
            );
            assert!(
                select_shares(&c, None, None, Some("missing"))
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(
                c.query_row(
                    "SELECT share_status FROM shares WHERE share_id='sample-b'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
                "active"
            );
        }
        let dash = dashboard(&store, "owner@example.com").await;
        let s = dash
            .shares
            .iter()
            .find(|s| s.share_id == "sample-b")
            .unwrap();
        assert_eq!(s.share_status, "unavailable");
        assert!(s.can_manage && !s.can_connect && !s.free_access);
        assert!(s.user_grants.is_empty() && s.bindings.is_empty() && s.capability_policy.is_none());
        let cfg = test_config("sample");
        let other = store
            .list_user_shares(&cfg, "reader@example.com", &HashSet::new(), &HashMap::new())
            .await
            .unwrap();
        assert_eq!(other.shares.len(), 2);
        let routes = store
            .get_user_model_routing(&cfg, "owner@example.com", &HashSet::new())
            .await
            .unwrap();
        assert_eq!(routes.eligible_shares.len(), 2);
        let page = store
            .share_view_for_share_url(
                "sample-b",
                &HashSet::new(),
                &HashMap::new(),
                Some("reader@example.com"),
            )
            .await
            .unwrap();
        assert!(!page.can_connect);
        {
            let c = store.conn.lock().await;
            c.execute(&format!("UPDATE shares SET {field}=(SELECT {field} FROM shares WHERE share_id='sample-a') WHERE share_id='sample-b'"),[]).unwrap();
            assert_eq!(matching_shares(&c, None, None).unwrap().len(), 3);
        }
    }
}

#[tokio::test]
async fn losing_an_inventory_entry_does_not_reveal_a_legacy_runtime_or_its_aliases() {
    let store = examples().await;
    store.conn.lock().await.execute("UPDATE shares SET app_providers_json=?1,app_runtimes_json=?2 WHERE share_id='sample-b'",
        params![json!({"codex":[{"id":"other","name":"Sample","app":"codex","accountLabel":"hidden-alias","unknown":true}]}).to_string(),
            json!({"codex":{"kind":"sample","app":"codex","providerName":"hidden-alias","accountEmail":"hidden@example.com"}}).to_string()]).unwrap();
    for email in ["stranger@example.com", "reader@example.com"] {
        let dash = dashboard(&store, email).await;
        let view = dash
            .shares
            .iter()
            .find(|s| s.share_id == "sample-b")
            .unwrap();
        assert!(!json!(view).to_string().contains("hidden"));
        let routes = store
            .get_user_model_routing(&test_config("sample"), email, &HashSet::new())
            .await
            .unwrap();
        assert!(!json!(routes).to_string().contains("hidden"));
    }
}

#[tokio::test]
async fn access_damage_never_widens_a_route_or_strands_the_next_candidate() {
    let store = examples().await;
    let email = "reader@example.com";
    let cfg = test_config("sample");
    store
        .replace_user_model_routing(
            &cfg,
            email,
            0,
            vec![UserModelRouteInput {
                app_type: "codex".into(),
                requested_model: "sample".into(),
                strategy: Default::default(),
                target_share_id: "sample-a".into(),
                candidates: vec!["sample-b".into(), "sample-c".into()],
            }],
            &HashSet::new(),
        )
        .await
        .unwrap();
    let key = store.probe_actor(email).await.unwrap().unwrap();
    let gateway = GatewayRegistryRecord {
        id: "sample".into(),
        owner_email: "owner@example.com".into(),
        display_name: "Sample".into(),
        public_key: "sample".into(),
        public_base_url: None,
        app_version: None,
        status: "active".into(),
        scopes: vec![],
    };
    let resolve = async || {
        store
            .resolve_user_model_route(&key.user_id, email, "codex", "sample")
            .await
            .unwrap()
            .unwrap()
    };
    let capacity = async || {
        store
            .list_gateway_shares_for_app(
                &gateway,
                "main",
                &HashSet::new(),
                &HashMap::new(),
                "codex",
            )
            .await
            .unwrap()
    };
    let before = capacity().await;
    store.conn.lock().await.execute_batch("UPDATE shares SET app_runtimes_json='{', upstream_provider_json='{' WHERE share_id='sample-a';
        UPDATE shares SET user_grants_json='{', free_access=1 WHERE share_id='sample-b';").unwrap();
    let first = resolve().await;
    assert!(first.primary_unavailable.is_none());
    assert!(
        store
            .user_can_invoke_share(email, "sample-a", Some("codex"))
            .await
            .unwrap()
    );
    assert_eq!(
        first.candidates[0].unavailable,
        Some(ModelRoutePrimaryUnavailable::AppUnavailable)
    );
    assert_eq!(first.candidates[1].subdomain, "sample-c");
    assert_eq!(capacity().await.len(), before.len()); // ordinary capacity remains private
    let quota =
        json!({"limitUsdMicros":"1", "tariffPolicyId":crate::share_value_pricing::TARIFF_POLICY});
    let grant = |policy: serde_json::Value| {
        json!({(email):{"email":email,"role":"shareto","policy":policy}}).to_string()
    };
    for value in [
        "{".to_owned(),
        json!({(email):{"email":email,"policy":{"tokenLimit":"bad"}}}).to_string(),
        json!({(email):{"email":"other@example.com","role":"shareto"}}).to_string(),
        grant(json!({"parallelLimit":0})),
        grant(json!({"tokenLimit":0})),
        grant(json!({"tokenLimit":5,"valueQuota":quota})),
        grant(
            json!({"valueQuota":{"limitUsdMicros":"0","tariffPolicyId":crate::share_value_pricing::TARIFF_POLICY}}),
        ),
        grant(json!({"valueQuota":{"limitUsdMicros":"1","tariffPolicyId":"unknown"}})),
    ] {
        let column = "user_grants_json";
        store
            .conn
            .lock()
            .await
            .execute(
                &format!("UPDATE shares SET {column}=?1, free_access=1 WHERE share_id='sample-a'"),
                params![value],
            )
            .unwrap();
        let route = resolve().await;
        assert_eq!(
            route.primary_unavailable,
            Some(ModelRoutePrimaryUnavailable::AppUnavailable)
        );
        assert_eq!(
            route
                .candidates
                .iter()
                .find(|r| r.unavailable.is_none())
                .unwrap()
                .target_share_id,
            "sample-c"
        );
        assert!(
            !store
                .user_can_invoke_share("stranger@example.com", "sample-a", Some("codex"))
                .await
                .unwrap_or(false)
        );
        assert!(
            store
                .user_can_invoke_share(email, "sample-c", Some("codex"))
                .await
                .unwrap()
        );
        let c = store.conn.lock().await;
        assert_eq!(
            AppStore::eligible_model_route_share_count(&c, &key.user_id, email, "codex").unwrap(),
            1
        );
        assert!(matches!(
            classify_model_route_target(
                read_route_target_by_id(&c, &route.route_id, "codex")
                    .unwrap()
                    .unwrap()
                    .1,
                email,
                "codex"
            ),
            ModelRouteTargetAccess::AppUnavailable
        ));
        assert_eq!(matching_shares(&c, None, None).unwrap().len(), 1);
        assert!(select_shares(&c, None, None, Some("sample-a")).is_err());
        assert!(matches!(
            super::super::share_read::reconciliation(&c, "sample-a")
                .unwrap()
                .unwrap()
                .scope,
            super::super::share_read::ReconciliationScope::Unavailable
        ));
        c.execute(&format!("UPDATE shares SET {column}=(SELECT {column} FROM shares WHERE share_id='sample-c') WHERE share_id='sample-a'"),[]).unwrap();
    }
}

#[tokio::test]
async fn refresh_can_replace_bad_display_data_and_skips_only_unreadable_access() {
    let store = examples().await;
    {
        let c = store.conn.lock().await;
        c.execute_batch("UPDATE shares SET app_runtimes_json='{',app_providers_json='{' WHERE share_id='sample-b';
            UPDATE shares SET user_grants_json='{' WHERE share_id='sample-c';").unwrap();
    }
    let targets = store.list_share_route_targets().await.unwrap();
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[1].share_id, "sample-b");
    assert!(targets[1].app_runtimes.codex.is_none());
    store.value_quota_health().await.unwrap();
    let mut s = test_share_descriptor("sample-b", "sample-b");
    s.app_runtimes.codex = Some(crate::account_credits::sample(
        Utc::now().timestamp_millis(),
    ));
    store
        .record_share_runtime_snapshot(snapshot(&s))
        .await
        .unwrap();
    let targets = store.list_share_route_targets().await.unwrap();
    assert!(
        targets[1]
            .app_runtimes
            .codex
            .as_ref()
            .unwrap()
            .quota
            .is_some()
    );
    store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET user_grants_json='{}' WHERE share_id='sample-c';
        UPDATE shares SET bindings_json='{' WHERE share_id='sample-a';",
        )
        .unwrap();
    let targets = store.list_share_route_targets().await.unwrap();
    assert_eq!(
        targets.iter().map(|t| &*t.share_id).collect::<Vec<_>>(),
        ["sample-b", "sample-c"]
    );
}

#[tokio::test]
async fn unreadable_recent_results_only_clear_that_history() {
    let store = examples().await;
    let c = store.conn.lock().await;
    for (id, raw) in [("sample-a", r#"["success"]"#), ("sample-b", "{")] {
        c.execute("INSERT INTO share_model_health_state(share_id,app_type,requested_model,last_status,last_checked_at,recent_results_json,updated_at)
            VALUES(?1,'codex','sample','success',1,?2,1)",params![id,raw]).unwrap();
        c.execute("INSERT INTO gateway_share_model_failure_state(gateway_id,share_id,app_type,requested_model,last_status,last_checked_at,recent_results_json,updated_at)
            VALUES('sample',?1,'codex','sample','success',1,?2,1)",params![id,raw]).unwrap();
    }
    let health = list_model_health_summaries(&c).unwrap();
    assert_eq!(health["sample-a"].codex[0].recent_results, ["success"]);
    assert!(health["sample-b"].codex[0].recent_results.is_empty());
    assert_eq!(health["sample-b"].codex[0].status, "success");
    let status =
        list_capacity_app_availability(&c, CapacityScope::Gateway { id: "sample" }).unwrap();
    assert!(
        status["sample-b"]
            .codex
            .as_ref()
            .unwrap()
            .recent_results
            .is_empty()
    );
    assert_eq!(
        status["sample-a"].codex.as_ref().unwrap().recent_results,
        ["success"]
    );
}

const READER: &str = "reader@example.com";
const OWNER: &str = "owner@example.com";

async fn saved_route(store: &AppStore, email: &str) -> String {
    store
        .replace_user_model_routing(
            &test_config("sample"),
            email,
            0,
            vec![UserModelRouteInput {
                app_type: "codex".into(),
                requested_model: "sample".into(),
                strategy: Default::default(),
                target_share_id: "sample-a".into(),
                candidates: vec!["sample-c".into()],
            }],
            &HashSet::new(),
        )
        .await
        .unwrap();
    store.probe_actor(email).await.unwrap().unwrap().user_id
}

async fn check_read(
    store: &AppStore,
    user: &str,
    email: &str,
    scope: super::super::share_read::ReconciliationScope,
) -> Option<ShareDescriptor> {
    use super::super::share_read::{ReconciliationScope, reconciliation};
    let route = store
        .resolve_user_model_route(user, email, "codex", "sample")
        .await
        .unwrap()
        .unwrap();
    assert!(route.primary_unavailable.is_none());
    assert!(
        store
            .user_can_invoke_share(email, "sample-a", Some("codex"))
            .await
            .unwrap()
    );
    let other = if email == OWNER {
        READER
    } else {
        "stranger@example.com"
    };
    assert!(
        !store
            .user_can_invoke_share(other, "sample-a", Some("codex"))
            .await
            .unwrap()
    );
    let c = store.conn.lock().await;
    let target = read_route_target_by_id(&c, &route.route_id, "codex")
        .unwrap()
        .unwrap()
        .1;
    assert!(matches!(
        classify_model_route_target(target, other, "codex"),
        ModelRouteTargetAccess::Unauthorized
    ));
    let before = reconciliation(&c, "sample-a").unwrap().unwrap();
    assert!(before.scope == scope);
    let items = select_shares(&c, None, None, None).unwrap();
    if scope == ReconciliationScope::AccessOnly {
        assert_eq!(items.len(), 2);
        assert!(select_shares(&c, None, None, Some("sample-a")).is_err());
        return None;
    }
    assert_eq!(items.len(), 3);
    let item = select_shares(&c, None, None, Some("sample-a"))
        .unwrap()
        .pop()
        .unwrap()
        .1;
    assert_eq!(item.share_status, "active");
    Some(item)
}

#[tokio::test]
async fn stored_access_compatibility_never_grants_new_operations_or_changes_the_original() {
    use super::super::share_read::ReconciliationScope::Full;
    use crate::share_capabilities::ShareOperation::WebSearch;
    use crate::share_value_pricing::{RESOURCE_TARIFF_POLICY, TARIFF_POLICY};
    let store = examples().await;
    let user = saved_route(&store, READER).await;
    let future = (Utc::now().timestamp_millis() / 60_000 + 5) * 60_000;
    let metering = json!({"quotaPolicyEpoch":"q","pricingRevision":"r","valueMeteredFromMs":0,"effectiveFromMs":0});
    let usd = json!({"limitUsdMicros":"1","tariffPolicyId":TARIFF_POLICY});
    let resource = json!({"limitUsdMicros":"1","tariffPolicyId":RESOURCE_TARIFF_POLICY});
    for (version, fields, expected) in [
        (
            9,
            json!({"policy":{"valueQuota":usd},"valueMetering":metering}),
            "USD-equivalent quota fields require Share contract v10",
        ),
        (
            10,
            json!({"policy":{"valueQuota":resource},"valueMetering":metering}),
            "resource quotas require Share contract v11",
        ),
        (
            11,
            json!({"quotaConversionId":"op","valueMetering":metering}),
            "quota conversion requires Share contract v12",
        ),
        (
            12,
            json!({"policy":{"valueQuota":usd}}),
            "USD-equivalent quota requires Server metering evidence",
        ),
        (
            12,
            json!({"quotaConversionId":" "}),
            "invalid quota conversion binding",
        ),
        (
            12,
            json!({"pendingValueQuota":{"policy":{},"effectiveFromMs":0,"retainAccess":true}}),
            "invalid scheduled value quota",
        ),
        (
            12,
            json!({"pendingValueQuota":{"policy":{"tokenLimit":1,"valueQuota":usd},
                "effectiveFromMs":0,"retainAccess":false},"valueMetering":metering}),
            "tokenLimit and valueQuota are mutually exclusive",
        ),
        (
            12,
            json!({"manager":"routerShareMarket","pendingValueQuota":{"policy":{"valueQuota":usd},
                "effectiveFromMs":0,"retainAccess":false},"valueMetering":metering}),
            "Share Market managed terms cannot schedule a USD-equivalent quota",
        ),
        (
            12,
            json!({"policy":{"tokenPeriod":"sevenDays"},"valueMetering":metering}),
            "tokenPeriodAnchorAtMs is required for fixed token periods",
        ),
        (
            12,
            json!({"policy":{"tokenPeriod":"day","tokenPeriodAnchorAtMs":0}}),
            "tokenPeriodAnchorAtMs is only allowed for sevenDays or thirtyDays",
        ),
        (
            12,
            json!({"policy":{"tokenPeriod":"thirtyDays","tokenPeriodAnchorAtMs":-1}}),
            "tokenPeriodAnchorAtMs must be a non-negative UTC timestamp",
        ),
        (
            12,
            json!({"policy":{"tokenPeriod":"sevenDays","tokenPeriodAnchorAtMs":1}}),
            "tokenPeriodAnchorAtMs must use minute precision",
        ),
        (
            12,
            json!({"policy":{"tokenPeriod":"sevenDays","tokenPeriodAnchorAtMs":future}}),
            "tokenPeriodAnchorAtMs cannot be in the future",
        ),
        (
            12,
            json!({"policy":{"tokenPeriod":"billingMonth","tokenPeriodAnchorAtMs":future}}),
            "tokenPeriodAnchorAtMs cannot be in the future",
        ),
        (
            14,
            json!({"policy":{"allowedOperations":["tool.web_search"]}}),
            "v14 grant must project effectiveOperations",
        ),
        (
            14,
            json!({"effectiveOperations":["tool.web_search","tool.web_search"],"policy":{"allowedOperations":["tool.web_search"]}}),
            "duplicate or too many capability operations",
        ),
        (
            14,
            json!({"effectiveOperations":["tool.web_search"],"policy":{"allowedOperations":["tool.web_search","tool.web_search"]}}),
            "duplicate or too many capability operations",
        ),
        (
            14,
            json!({"effectiveOperations":["tool.web_search"]}),
            "effectiveOperations exceeds grant intent",
        ),
        (
            14,
            json!({"effectiveOperations":["tool.web_search","image.edit"],"policy":{"allowedOperations":["tool.web_search"]}}),
            "effectiveOperations exceeds grant intent",
        ),
    ] {
        let mut grant = fields;
        grant["email"] = json!(READER);
        grant["role"] = json!("shareto");
        let raw=json!({(READER):grant,"inactive@example.com":{"email":"inactive@example.com","active":false,
            "policy":{"allowedOperations":["tool.web_search"]},"effectiveOperations":["tool.web_search"]}}).to_string();
        {
            let c = store.conn.lock().await;
            c.execute("UPDATE shares SET user_grants_json=?1,share_access_policy_version=?2 WHERE share_id='sample-a'",params![raw,version]).unwrap();
            let mut incoming = test_share_descriptor("sample-write", "sample-write");
            incoming.contract_version = version;
            incoming.user_grants = serde_json::from_value(json!({(READER):grant})).unwrap();
            assert!(
                matches!(upsert_share_tx(&c,"sample",incoming),Err(AppError::BadRequest(s)) if s==expected),
                "{expected}"
            );
        }
        let item = check_read(&store, &user, READER, Full).await.unwrap();
        let g = &item.user_grants[READER];
        if version >= 14 {
            let allowed =
                if grant["effectiveOperations"] == json!(["tool.web_search", "image.edit"]) {
                    vec![WebSearch]
                } else {
                    vec![]
                };
            assert_eq!(g.effective_operations.as_ref(), Some(&allowed));
        }
        assert_eq!(
            item.user_grants["inactive@example.com"].effective_operations,
            Some(vec![])
        );
        if g.policy.token_period == ShareTokenPeriod::SevenDays
            && g.policy.token_period_anchor_at_ms.is_none()
        {
            assert!(g.value_metering.is_none());
        }
        let c = store.conn.lock().await;
        assert_eq!(
            super::super::share_read::reconciliation(&c, "sample-a")
                .unwrap()
                .unwrap()
                .grants
                .as_deref(),
            Some(raw.as_str())
        );
    }
}

#[tokio::test]
async fn only_the_binding_table_decides_direct_and_saved_route_access() {
    use super::super::share_read::ReconciliationScope::{AccessOnly, Full, Unavailable};
    let store = examples().await;
    let reader = saved_route(&store, READER).await;
    let owner = saved_route(&store, OWNER).await;
    for raw in [
        None,
        Some(" "),
        Some("{}"),
        Some(r#"{"other":"p","codex":" p","gemini":"","claude":"keep"}"#),
        Some(r#"{"codex":"p "}"#),
    ] {
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE shares SET bindings_json=?1 WHERE share_id='sample-a'",
                params![raw],
            )
            .unwrap();
        let item = check_read(&store, &reader, READER, Full).await.unwrap();
        assert!(!item.bindings.contains_key("codex"));
        assert_eq!(
            item.bindings.len(),
            usize::from(raw.is_some_and(|v| v.contains("keep")))
        );
        let mut incoming = test_share_descriptor("sample-write", "sample-write");
        incoming.bindings = parse_share_bindings(raw.map(str::to_owned)).unwrap();
        assert!(matches!(
            validate_share_descriptor_bindings(&incoming),
            Err(AppError::BadRequest(_))
        ));
    }
    for raw in ["{", r#"{"codex":false}"#] {
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE shares SET bindings_json=?1 WHERE share_id='sample-a'",
                params![raw],
            )
            .unwrap();
        assert!(
            check_read(&store, &reader, READER, AccessOnly)
                .await
                .is_none()
        );
        assert!(
            store
                .list_share_route_targets()
                .await
                .unwrap()
                .iter()
                .all(|t| t.share_id != "sample-a")
        );
        assert!(parse_share_bindings(Some(raw.into())).is_err());
    }
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET bindings_json='{}',user_grants_json='  ' WHERE share_id='sample-a'",
            [],
        )
        .unwrap();
    assert!(
        check_read(&store, &owner, OWNER, Unavailable)
            .await
            .unwrap()
            .user_grants
            .is_empty()
    );
    // A historical nullable column cannot be written to today's NOT NULL table.
    store
        .conn
        .lock()
        .await
        .execute_batch(
            "CREATE TEMP VIEW shares AS SELECT NULL AS user_grants_json, s.* FROM main.shares s;",
        )
        .unwrap();
    assert!(
        check_read(&store, &owner, OWNER, Unavailable)
            .await
            .unwrap()
            .user_grants
            .is_empty()
    );
    let c = store.conn.lock().await;
    c.execute_batch(
        "DROP VIEW temp.shares;
        UPDATE shares SET bindings_json='{\"codex\":\"p\"}' WHERE share_id='sample-a';
        DELETE FROM share_bindings WHERE share_id='sample-a' AND app_type='codex';",
    )
    .unwrap();
    assert!(matches!(
        inspect_model_route_target(&c, OWNER, "sample-a", "codex").unwrap(),
        ModelRouteTargetAccess::AppUnavailable
    ));
}

#[tokio::test]
async fn versions_and_capabilities_fall_back_only_on_read() {
    use super::super::share_read::ReconciliationScope::Full;
    let store = examples().await;
    let user = saved_route(&store, READER).await;
    for (version, expected) in [
        ("0", 12),
        ("1", 12),
        ("-1", 12),
        ("1.5", 12),
        ("unknown", 12),
        ("17", 16),
        ("99999", 16),
    ] {
        {
            let c = store.conn.lock().await;
            // Include old column shapes forbidden by the current CHECK and downgrade trigger.
            c.execute_batch(&format!("CREATE TEMP VIEW shares AS SELECT {version} AS share_access_policy_version,s.* FROM main.shares s;",version=if version=="unknown" {"'unknown'"} else {version})).unwrap();
        }
        assert_eq!(
            check_read(&store, &user, READER, Full)
                .await
                .unwrap()
                .contract_version,
            expected
        );
        assert_eq!(
            store.list_share_route_targets().await.unwrap()[0].contract_version,
            expected
        );
        store
            .conn
            .lock()
            .await
            .execute_batch("DROP VIEW temp.shares;")
            .unwrap();
        if let Ok(v) = version.parse::<u16>() {
            assert!(validate_share_contract(v, None).is_err());
        }
    }
    for (version, policy) in [
        (
            12,
            Some(r#"{"version":1,"allowedOperations":["tool.web_search"]}"#),
        ),
        (13, None),
        (13, Some("{}")),
        (
            13,
            Some(r#"{"version":2,"allowedOperations":["tool.web_search"]}"#),
        ),
        (
            13,
            Some(r#"{"version":1,"allowedOperations":["tool.web_search","tool.web_search"]}"#),
        ),
    ] {
        store.conn.lock().await.execute("UPDATE shares SET share_access_policy_version=?1,capability_policy_json=?2 WHERE share_id='sample-a'",params![version,policy]).unwrap();
        let item = check_read(&store, &user, READER, Full).await.unwrap();
        assert_eq!(item.capability_policy, Some(Default::default()));
        if let Ok(parsed) = policy.map(serde_json::from_str).transpose() {
            assert!(validate_share_contract(version, parsed.as_ref()).is_err());
        } else {
            assert_eq!(policy, Some("{}"));
        }
    }
}

#[tokio::test]
async fn access_warnings_exclude_legacy_versions_and_private_values() {
    let store = examples().await;
    let c = store.conn.lock().await;
    let read = |version: i64, id: &str, grants: &str| {
        c.query_row("SELECT ?1, bindings_json, ?2, capability_policy_json FROM shares WHERE share_id='sample-a'",
            params![version,grants], |r| super::super::share_read::access(r,id,[0,1,2,3])).unwrap().unwrap()
    };
    let log = capture_log(|| {
        for v in [0, 1] {
            assert_eq!(read(v, "sample-legacy-log", "{}").version, 12);
        }
        let raw =
            json!({(READER):{"email":READER,"policy":{"tokenPeriod":"sevenDays"}}}).to_string();
        for _ in 0..3 {
            assert_eq!(read(17, "sample-access-log", &raw).version, 16);
        }
    });
    assert!(!log.contains("sample-legacy-log") && !log.contains('@') && !log.contains('{'));
    assert_eq!(log.matches("share_access_policy_version").count(), 1);
    assert_eq!(log.matches("user_grants_json").count(), 1);
}

#[tokio::test]
async fn routing_shows_search_only_with_effective_permission() {
    let store = examples().await;
    let search = json!(["tool.web_search"]);
    let policy = json!({"version":1,"allowedOperations":search}).to_string();
    let duplicate = json!(["tool.web_search", "tool.web_search"]);
    for (version, capability, allowed, effective, shown) in [
        (13, None, &search, json!(null), false),
        (13, Some(&policy), &search, json!(null), true),
        (13, Some(&policy), &duplicate, json!(null), false),
        (14, None, &search, json!(null), false),
        (14, None, &search, json!([]), false),
        (14, None, &search, json!(["image.edit"]), false),
        (
            14,
            None,
            &search,
            json!(["image.edit", "tool.web_search"]),
            true,
        ),
        (14, Some(&policy), &search, search.clone(), false),
    ] {
        let grants = json!({(READER):{"email":READER,"role":"shareto","manager":"routerShareMarket",
            "policy":{"allowedOperations":allowed},"effectiveOperations":effective}});
        store.conn.lock().await.execute(
            "UPDATE shares SET share_access_policy_version=?1,capability_policy_json=?2,user_grants_json=?3 WHERE share_id='sample-a'",
            params![version,capability,grants.to_string()]).unwrap();
        let response = store
            .get_user_model_routing(&test_config("sample"), READER, &HashSet::new())
            .await
            .unwrap();
        let view = response
            .eligible_shares
            .iter()
            .find(|s| s.share_id == "sample-a")
            .unwrap();
        assert_eq!(view.allow_web_search, shown, "{version} {effective}");
    }
}

#[tokio::test]
async fn an_unknown_or_not_started_window_does_not_become_lifetime_usage() {
    let store = examples().await;
    let future = (Utc::now().timestamp_millis() / 60_000 + 5) * 60_000;
    for policy in [
        json!({"tokenPeriod":"sevenDays"}),
        json!({"tokenPeriod":"billingMonth"}),
        json!({"tokenPeriod":"sevenDays","tokenPeriodAnchorAtMs":future}),
        json!({"tokenPeriod":"billingMonth","tokenPeriodAnchorAtMs":future}),
    ] {
        let mut policy = policy;
        policy["valueQuota"] = json!({"limitUsdMicros":"1","tariffPolicyId":crate::share_value_pricing::TARIFF_POLICY});
        let grants = json!({(READER):{"email":READER,"role":"shareto","policy":policy},
            (OWNER):{"email":OWNER,"role":"owner","policy":{"tokenLimit":100,"tokenPeriod":"day"}}});
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE shares SET user_grants_json=?1 WHERE share_id='sample-a'",
                params![grants.to_string()],
            )
            .unwrap();
        let limits = store
            .share_user_limit_status("sample-a")
            .await
            .unwrap()
            .rows;
        assert_eq!(limits.len(), 2);
        assert!(limits[0].tokens_used.is_some() && limits[0].window_starts_at.is_some());
        let bad = limits.iter().find(|g| g.email == READER).unwrap();
        assert!(
            bad.tokens_used.is_none()
                && bad.window_starts_at.is_none()
                && bad.resets_at.is_none()
                && bad.percent.is_none()
        );
        assert!(bad.value_quota.as_ref().unwrap().used_picos.is_none());
        assert!(
            store
                .cached_quota_breakdown("sample-a", READER)
                .await
                .unwrap()
                .is_none()
        );
        let rows = store
            .share_user_usage_breakdown("sample-a", None)
            .await
            .unwrap()
            .rows;
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .find(|g| g.email == OWNER)
                .unwrap()
                .window_starts_at
                .is_some()
        );
        let bad = rows.iter().find(|g| g.email == READER).unwrap();
        assert!(
            bad.window_starts_at.is_none() && bad.resets_at.is_none() && bad.by_model.is_empty()
        );
    }
}

#[tokio::test]
async fn strict_writes_still_reject_invalid_current_limits() {
    let store = examples().await;
    let c = store.conn.lock().await;
    for (field, value) in [
        ("contractVersion", json!(-1)),
        ("contractVersion", json!(1.5)),
        ("contractVersion", json!("unknown")),
        ("userGrants", json!(null)),
        ("userGrants", json!(" ")),
        ("userGrants", json!({(READER):false})),
        ("bindings", json!({"codex":false})),
        ("capabilityPolicy", json!({})),
    ] {
        let mut incoming = json!(test_share_descriptor("sample-write", "sample-write"));
        incoming[field] = value;
        assert!(
            serde_json::from_value::<ShareDescriptor>(incoming).is_err(),
            "{field}"
        );
    }
    let usd =
        json!({"limitUsdMicros":"1","tariffPolicyId":crate::share_value_pricing::TARIFF_POLICY});
    for policy in [
        json!({"parallelLimit":0}),
        json!({"tokenLimit":0}),
        json!({"tokenLimit":1,"valueQuota":usd}),
        json!({"valueQuota":{"limitUsdMicros":"0","tariffPolicyId":crate::share_value_pricing::TARIFF_POLICY}}),
        json!({"valueQuota":{"limitUsdMicros":"1","tariffPolicyId":"bad"}}),
    ] {
        let mut incoming = test_share_descriptor("sample-write", "sample-write");
        incoming.user_grants = serde_json::from_value(
            json!({(READER):{"email":READER,"role":"shareto","policy":policy}}),
        )
        .unwrap();
        assert!(matches!(
            upsert_share_tx(&c, "sample", incoming),
            Err(AppError::BadRequest(_))
        ));
    }
}
