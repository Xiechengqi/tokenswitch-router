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
    let future = (Utc::now().timestamp_millis() / 60_000 + 60) * 60_000;
    let bad_policy = json!({"reader@example.com":{"email":"reader@example.com","role":"shareto",
        "policy":{"tokenPeriod":"sevenDays","tokenPeriodAnchorAtMs":future}}})
    .to_string();
    for (field, bad) in [
        ("bindings_json", "{"),
        ("bindings_json", r#"{"codex":" "}"#),
        ("user_grants_json", "{"),
        ("user_grants_json", &bad_policy),
        ("capability_policy_json", "{}"),
        ("share_access_policy_version", "1.5"),
        ("share_access_policy_version", "99999"),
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
        if bad != "99999" {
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
    for (column, value) in [
        ("bindings_json", "{"),
        ("capability_policy_json", "{}"),
        ("user_grants_json", "{"),
    ] {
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
