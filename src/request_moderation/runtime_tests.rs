use super::*;
use crate::request_moderation::builtin::BUILTIN_RULES;

fn category(key: &str, mode: CategoryMode) -> CategoryRow {
    CategoryRow {
        key: key.to_string(),
        name: key.to_string(),
        builtin: true,
        mode,
        model_blockable: true,
        rule_count_policy: CountPolicy::Auto,
        model_count_policy: CountPolicy::Auto,
        guard_category: None,
        sort: 0,
        revision: 1,
    }
}

#[test]
fn category_mode_follows_global_switch() {
    let mut snap = Snapshot::empty();
    snap.categories = vec![
        category("terror", CategoryMode::Enforce),
        category("political", CategoryMode::Inherit),
        category("sexual", CategoryMode::Observe),
    ];
    assert_eq!(snap.effective_mode("terror"), Mode::Off);
    snap.settings.mode = Mode::Observe;
    assert_eq!(snap.effective_mode("terror"), Mode::Enforce);
    assert_eq!(snap.effective_mode("political"), Mode::Observe);
    assert_eq!(snap.effective_mode("unknown"), Mode::Observe);
    snap.settings.mode = Mode::Enforce;
    assert_eq!(snap.effective_mode("sexual"), Mode::Observe);
    assert_eq!(snap.effective_mode("political"), Mode::Enforce);
    snap.settings.force_observe = true;
    assert_eq!(snap.effective_mode("terror"), Mode::Observe);
    snap.settings.mode = Mode::Off;
    assert_eq!(snap.effective_mode("terror"), Mode::Off);
}

#[test]
fn builtin_rules_compile_into_one_set() {
    let defs = BUILTIN_RULES
        .iter()
        .enumerate()
        .map(|(i, rule)| rule.def(i as i64 + 1))
        .collect();
    let (set, errors) = RuleSet::compile(1, defs);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(set.rules.len(), BUILTIN_RULES.len());
}

#[test]
fn metrics_json_lists_every_failure_kind() {
    let metrics = Metrics::default();
    metrics.failure(GuardFailure::Timeout);
    let json = metrics.to_json();
    assert_eq!(json["guardFailures"]["timeout"], 1);
    assert_eq!(
        json["guardFailures"].as_object().unwrap().len(),
        FAILURES.len()
    );
}

fn draft(pattern: &str) -> manage::RuleDraft {
    serde_json::from_value(json!({"name":"test","category":"terror","tier":"strict",
        "match":{"kind":"regex","pattern":pattern}}))
    .unwrap()
}
async fn submit(
    runtime: &Arc<ModerationRuntime>,
    id: &str,
    text: &str,
    ingress: Ingress,
) -> Verdict {
    let body = serde_json::to_vec(&json!({"input":text})).unwrap();
    runtime
        .moderate(ModerationRequest {
            request_id: id,
            ingress,
            app: "codex",
            method: "POST",
            path: "/v1/responses",
            content_type: Some("application/json"),
            body: &body,
            model: None,
            user_id: Some("u1"),
            gateway_id: None,
            share_id: Some("s1"),
            share_name: None,
        })
        .await
}

#[tokio::test]
async fn pausing_a_trial_keeps_both_definitions_editable_and_inactive() {
    use manage::RuleEdit::*;
    let db = AppStore::new_in_memory_for_tests().unwrap();
    let actor = "owner@example.org";
    let now = now_ms();
    let (edited, resumed) = {
        let conn = db.conn.lock().await;
        let change =
            |row: &store::RuleRow, edit| manage::prepare_rule(&conn, Some(row), edit, actor, now);
        let live =
            manage::prepare_rule(&conn, None, Save(draft("original"), true), actor, now).unwrap();
        let trial = change(&live, Save(draft("draft"), false)).unwrap();
        let paused = change(&trial, Status(RuleStatus::Disabled)).unwrap();
        let edited = change(&paused, Save(draft("revised"), false)).unwrap();
        assert_eq!(edited.def.status, RuleStatus::Disabled);
        assert_eq!(edited.live_revision, Some(live.def.revision));
        assert_eq!(edited.def.spec, live.def.spec);
        assert_eq!(edited.trial.as_ref().unwrap().spec, draft("revised").spec);
        assert!(change(&edited, Publish).is_err());
        let resumed = change(&edited, Status(RuleStatus::Active)).unwrap();
        assert_eq!(
            change(&resumed, Publish).unwrap().def.spec,
            draft("revised").spec
        );
        (edited, resumed)
    };
    let paused = compile_rows(1, vec![edited]).await.unwrap();
    assert!(paused.rules.is_empty() && paused.trials.is_empty());
    let active = compile_rows(2, vec![resumed]).await.unwrap();
    assert_eq!(active.rules.rules.len(), 1);
    assert_eq!(active.trials.rules.len(), 1);
}

#[tokio::test]
async fn full_observation_queue_never_consumes_block_capacity() {
    let db = AppStore::new_in_memory_for_tests().unwrap();
    let runtime = Arc::new(ModerationRuntime::for_test());
    let mut def = {
        let conn = db.conn.lock().await;
        draft("alpha").to_def(&conn).unwrap()
    };
    def.id = 1;
    def.status = RuleStatus::Active;
    let install = |observe| {
        let mut snapshot = Snapshot::empty();
        snapshot.settings.mode = Mode::Enforce;
        snapshot.settings.force_observe = observe;
        let mut policy = category("terror", CategoryMode::Enforce);
        policy.rule_count_policy = CountPolicy::None;
        snapshot.categories.push(policy);
        snapshot.rules = RuleSet::compile(1, vec![def.clone()]).0;
        *runtime.state.write().unwrap() = Arc::new(snapshot);
    };
    // Keep the consumer stopped until both queues have work.
    install(true);
    for i in 0..129 {
        assert_eq!(
            submit(&runtime, &format!("obs-{i}"), "alpha", Ingress::Share).await,
            Verdict::Allow
        );
    }
    assert_eq!(runtime.writer.status()["dropped"], 1);
    install(false);
    assert!(matches!(
        submit(&runtime, "block", "alpha", Ingress::Share).await,
        Verdict::Block(_)
    ));
    assert_eq!(runtime.writer.status()["blocks"], 1);
    let (tx, rx) = tokio::sync::watch::channel(false);
    tx.send(true).unwrap();
    run_writer(runtime.clone(), db.clone(), rx).await.unwrap();
    assert_eq!(runtime.metrics.to_json()["eventWriteFailures"], 0);
    let conn = db.conn.lock().await;
    let (id, status, counted): (i64, String, bool) = conn.query_row(
        "SELECT id, count_status, counted FROM request_moderation_events WHERE request_id='block'",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap();
    assert_eq!(id, 1);
    assert_eq!(status, "exempt");
    assert!(!counted);
    let observed: i64 = conn.query_row(
        "SELECT COUNT(*) FROM request_moderation_events WHERE count_status='observed' AND counted=0",
        [], |r| r.get(0),
    ).unwrap();
    assert_eq!(observed, 128);
}

#[tokio::test]
async fn live_and_trial_decisions_counting_preview_and_retention() {
    let db = AppStore::new_in_memory_for_tests().unwrap();
    let runtime = Arc::new(ModerationRuntime::for_test());
    let actor = "owner@example.org";
    let now = now_ms();
    let id = {
        let conn = db.conn.lock().await;
        let initial = store::load_settings(&conn).unwrap();
        let change = store::SettingsUpdate {
            mode: Mode::Enforce,
            force_observe: false,
            guard_url: String::new(),
            guard_model: String::new(),
            guard_scope: GuardScope::Signal,
            guard_timeout_ms: 500,
            guard_concurrency: 2,
            guard_key: Some(None),
        };
        assert!(store::save_settings(&conn, &change, initial.revision, actor, now).unwrap());
        assert!(!store::save_settings(&conn, &change, initial.revision, actor, now).unwrap());
        conn.execute("UPDATE request_moderation_categories SET rule_count_policy='manual' WHERE key='terror'",[]).unwrap();
        let live = manage::prepare_rule(
            &conn,
            None,
            manage::RuleEdit::Save(draft("alpha|both"), true),
            actor,
            now,
        )
        .unwrap();
        store::load_rules(&conn).unwrap();
        manage::persist(&conn, &live, "create", actor, now).unwrap();
        let trial = manage::prepare_rule(
            &conn,
            Some(&live),
            manage::RuleEdit::Save(draft("beta|both"), false),
            actor,
            now,
        )
        .unwrap();
        manage::persist(&conn, &trial, "update", actor, now).unwrap();
        let other = manage::prepare_rule(
            &conn,
            None,
            manage::RuleEdit::Save(draft("other"), true),
            actor,
            now,
        )
        .unwrap();
        manage::persist(&conn, &other, "create", actor, now).unwrap();
        let stored = store::load_rule(&conn, live.def.id).unwrap().unwrap();
        assert_eq!(stored.live_revision, Some(1));
        assert!(stored.trial.is_some());
        for (edit, pattern) in [
            (manage::RuleEdit::Publish, "beta|both"),
            (manage::RuleEdit::Discard, "alpha|both"),
        ] {
            let prepared = manage::prepare_rule(&conn, Some(&stored), edit, actor, now).unwrap();
            assert!(prepared.trial.is_none());
            assert_eq!(prepared.def.spec, draft(pattern).spec);
        }
        live.def.id
    };
    runtime.reload(&db).await.unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let writer = tokio::spawn(run_writer(runtime.clone(), db.clone(), stopped));
    for (key, text, ingress) in [
        ("one", "both", Ingress::Share),
        ("two", "both", Ingress::Unified),
        ("three", "alpha other", Ingress::Image),
        ("four", "alpha gw", Ingress::Gateway),
    ] {
        assert!(matches!(
            submit(&runtime, key, text, ingress).await,
            Verdict::Block(_)
        ));
    }
    assert_eq!(
        submit(&runtime, "trial", "beta", Ingress::Share).await,
        Verdict::Allow
    );
    stop.send(true).unwrap();
    writer.await.unwrap().unwrap();
    assert_eq!(runtime.metrics.to_json()["eventWriteFailures"], 0);
    {
        let conn = db.conn.lock().await;
        let page = events::admin_list(&conn, &Default::default()).unwrap();
        assert_eq!(page.items.len(), 5);
        let event = |id: &str| page.items.iter().find(|e| e.request_id == id).unwrap();
        let primary = event("one");
        assert_eq!(primary.count_status, "pending");
        assert_eq!(primary.hits.len(), 2);
        assert_eq!(primary.decision_rule_revision, Some(1));
        assert_eq!(event("two").duplicate_of_event_id, Some(primary.id));
        assert_eq!(event("three").decision_reason, "multiple");
        assert_eq!(event("four").count_status, "exempt");
        assert_eq!(event("trial").count_status, "observed");
        let stats = activity::trial_stats(&conn).unwrap();
        assert_eq!(stats[&id]["same"], 2);
        assert_eq!(stats[&id]["lost"], 2);
        assert_eq!(stats[&id]["added"], 1);
        let overview = activity::overview(&conn, 7).unwrap();
        assert_eq!(overview["totals"]["full"], 5);
        assert_eq!(overview["pendingCounts"], 2);
        let confirmed = events::confirm_count(&conn, primary.id, primary.version, now).unwrap();
        assert!(events::confirm_count(&conn, primary.id, primary.version, now).is_err());
        let counts = || store::violations_30d(&conn, &["u1".into()], now).unwrap();
        assert_eq!(counts()["u1"], 1);
        let mut input = events::RevokeByRuleInput {
            rule_id: id,
            revision: 2,
            from_ms: now - 1000,
            to_ms: now + 60000,
            reason: "test".into(),
            confirm: false,
            preview_token: None,
        };
        let preview = events::revoke_by_rule(&conn, &input, actor, now).unwrap();
        assert_eq!(preview["total"], 0);
        assert_eq!(preview["excluded"], 2);
        input.revision = 1;
        let preview = events::revoke_by_rule(&conn, &input, actor, now).unwrap();
        assert_eq!(preview["total"], 3);
        assert_eq!(preview["counted"], 1);
        assert_eq!(preview["excluded"], 1);
        input.preview_token = Some(preview["previewToken"].as_str().unwrap().into());
        input.confirm = true;
        assert!(events::revoke_by_rule(&conn, &input, "different", now).is_err());
        assert!(events::revoke_by_rule(&conn, &input, actor, now + 300000).is_err());
        assert!(events::appeal(&conn, "u2", primary.id, "review", now).is_err());
        events::appeal(&conn, "u1", primary.id, "review", now).unwrap();
        assert!(events::revoke_by_rule(&conn, &input, actor, now).is_err());
        input.confirm = false;
        let preview = events::revoke_by_rule(&conn, &input, actor, now).unwrap();
        input.preview_token = Some(preview["previewToken"].as_str().unwrap().into());
        input.confirm = true;
        {
            let tx = conn
                .transaction_with_behavior(crate::db::TransactionBehavior::Immediate)
                .unwrap();
            assert_eq!(
                events::revoke_by_rule(&tx, &input, actor, now).unwrap()["revoked"],
                3
            );
            // An audit failure must roll back both mutation and token consumption.
        }
        assert_eq!(counts()["u1"], 1);
        assert_eq!(
            events::revoke_by_rule(&conn, &input, actor, now).unwrap()["revoked"],
            3
        );
        assert!(events::revoke_by_rule(&conn, &input, actor, now).is_err());
        assert!(counts().is_empty());
        let stats = manage::rule_stats(&conn, now_ms(), &[]).unwrap();
        assert_eq!(stats[&id].revoke_rate(), 75);
        assert_eq!(events::pending_appeals(&conn).unwrap(), 0);
        assert!(
            events::sealed_evidence(&conn, confirmed.id)
                .unwrap()
                .is_some()
        );
        conn.execute(
            "UPDATE request_moderation_evidence SET created_ms=?1",
            crate::db::params![now - 31 * store::DAY_MS],
        )
        .unwrap();
        assert!(
            events::sealed_evidence(&conn, confirmed.id)
                .unwrap()
                .is_none()
        );
    }
    store::drain_expired(&db).await.unwrap();
    let conn = db.conn.lock().await;
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM request_moderation_evidence",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}
