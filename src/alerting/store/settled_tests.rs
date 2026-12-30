use super::*;
use crate::alerting::models::AlertChannelPolicy;
use crate::db::Connection as Main;
use crate::test_support::TestDirectory;
use serde_json::json;

const NOW: i64 = 1_700_000_000;

const CHECKED: &[(&str, &str)] = &[
    ("market_token_usage_rejected", "token_order"),
    ("market_share_daily_claim", "share_daily_claim"),
    ("market_token_dispute", "token_order"),
    ("market_finance_audit_mismatch", "finance_control"),
    ("market_topup_review_stale", "finance_control"),
    ("market_topup_payment_reported", "topup"),
    ("market_topup_review_stale", "topup"),
    ("market_topup_reconcile_failing", "topup"),
    ("market_gateway_identity_conflict", "topup"),
    ("market_gateway_external_refund", "topup"),
    ("market_gateway_orphan_paid_order", "topup"),
    ("market_gateway_orphan_paid_order", "payment_channel"),
    ("market_gateway_orphan_paid_order", "gateway_order"),
    ("market_payment_channel_auth_failed", "payment_channel"),
    ("market_payment_channel_stopped", "payment_channel"),
    ("market_payment_secret_unreadable", "payment_channel"),
    ("market_topup_reconcile_failing", "payment_channel"),
    ("market_payment_secret_unreadable", "binance_pay_account"),
    ("market_topup_risk_circuit", "topup"),
    ("market_earning_unlock_failed", "earning_lot"),
    ("market_dispute_opened", "service_dispute"),
    (
        "market_share_termination_finance_pending",
        "share_termination",
    ),
];
const RECORDS: &[(&str, &str)] = &[
    ("market_commission_policy_changed", "commission_policy"),
    ("market_wallet_policy_changed", "wallet_policy"),
    ("market_channel_promoted_live", "payment_channel"),
    ("market_service_notice_circuit", "notification_policy"),
];

fn signal(kind: &str, entity: &str, id: &str) -> OperatorAlertSignal {
    OperatorAlertSignal {
        source_event_id: Uuid::new_v4().to_string(),
        fingerprint: format!("{kind}:{entity}:{id}"),
        transition: "firing".into(),
        kind: kind.into(),
        entity_kind: entity.into(),
        entity_id: Some(id.into()),
        severity: "critical".into(),
        title: kind.into(),
        message: "original message".into(),
        details: json!({"shareId":"s", "orderId":id, "channelId":"x", "findings":5, "reason":"too high"}),
        occurred_at: NOW,
        attempts: 1,
    }
}

fn policy() -> AlertDeliveryPolicy {
    AlertDeliveryPolicy {
        enabled: true,
        channels: ["telegram", "bark"]
            .map(|channel| AlertChannelPolicy {
                channel: channel.into(),
                min_severity: "record".into(),
            })
            .to_vec(),
        ..Default::default()
    }
}

#[test]
fn close_modes_cover_market_producers_and_default_to_manual() {
    let signals = [
        ("client_offline", "client"),
        ("share_control_dead_letter", "share"),
        ("market_voucher_dispute", "voucher_order"),
        (
            "market_token_source_review_requested",
            "token_source_request",
        ),
        ("market_token_review_due", "token_market_stop"),
        ("market_share_daily_control_failed", "share_daily"),
        ("market_share_usage_high", "usage_comparison"),
        ("market_share_daily_private_use", "share_daily"),
        ("market_client_compensation_dispute", "client_termination"),
        (
            "market_client_compensation_dispute_overdue",
            "client_termination",
        ),
        (
            "market_wallet_contract_reconcile_failed",
            "platform_contract",
        ),
        ("market_client_cleanup_finalization_failed", "installation"),
        ("market_payment_channel_auth_failed", "binance_pay_account"),
        ("market_payment_channel_failing", "binance_pay_account"),
        ("market_payment_channel_failing", "payment_channel"),
        ("market_payment_fx_stale", "payment_channel"),
        ("market_payment_fx_stale", "voucher_market"),
        ("market_gateway_orphan_paid_order", "binance_pay_transfer"),
    ];
    let manual = [
        ("share_grant_contract_violation", "share"),
        ("market_share_daily_usage_conflict", "share_daily"),
        ("market_topup_reconcile_failing", "binance_pay_transfer"),
        ("market_topup_reconcile_failing", "perpay_event"),
        ("market_finance_critical_case", "finance_case"),
        ("market_duplicate_external_reference", "topup"),
        ("market_binance_possible_refund", "binance_pay_refund"),
        ("market_refund_requested", "refund"),
        ("market_earning_hold_legacy", "provider"),
        ("market_future_kind", "topup"),
    ];
    crate::db::initialize_sqlite_runtime().unwrap();
    let mut metrics = Connection::open_in_memory().unwrap();
    init_alert_db(&metrics).unwrap();
    let tx = metrics.transaction().unwrap();
    let mut covered = HashSet::new();
    for (pairs, mode) in [
        (CHECKED, "auto"),
        (RECORDS, "record"),
        (&signals[..], "auto"),
        (&manual[..], "manual"),
    ] {
        for &(kind, entity) in pairs {
            covered.insert(kind);
            let event = signal(kind, entity, "x");
            observe_signal_tx(&tx, &event, &AlertDeliveryPolicy::default()).unwrap();
            let row = load_active_incident_by_fingerprint_tx(&tx, &event.fingerprint)
                .unwrap()
                .unwrap();
            let incident = serde_json::to_value(AlertIncident::from(row)).unwrap();
            assert_eq!(incident["closeMode"], mode, "{kind}/{entity}");
        }
    }
    for item in crate::notification_kinds::KINDS
        .iter()
        .filter(|k| k.kind.starts_with("market_"))
    {
        assert!(
            covered.contains(item.kind),
            "missing fixture for {}",
            item.kind
        );
    }
    for details in [json!({}), json!({"shareId":null}), json!({"shareId":"  "})] {
        assert!(matches!(
            settled::rule(
                "client",
                "market_token_usage_rejected",
                "token_order",
                &details
            ),
            Rule::Manual
        ));
    }
}

#[test]
fn business_checks_require_positive_evidence_and_wait_for_all_cases() {
    let c = Main::open_in_memory().unwrap();
    let facts = json!({"shareId":"s", "channelId":"x"});
    let check = |kind, entity| settled::rule("client", kind, entity, &facts).check(&c, "x", NOW);
    for &(kind, entity) in CHECKED {
        assert!(
            check(kind, entity).is_err(),
            "missing table: {kind}/{entity}"
        );
    }
    crate::schema::apply(&c).unwrap();
    for &(kind, entity) in CHECKED {
        if entity != "finance_control"
            && !matches!(
                kind,
                "market_token_usage_rejected" | "market_topup_risk_circuit"
            )
        {
            assert!(
                !check(kind, entity).unwrap(),
                "missing row: {kind}/{entity}"
            );
        }
    }

    // Only seed the rows read by the checks, without unrelated parent records.
    c.execute_batch(r#"
        PRAGMA foreign_keys=OFF;
        INSERT INTO token_market_blocks VALUES ('share','s','review');
        INSERT INTO share_daily_claims(id,subscription_id,buyer_user_id,day,reason,opened_ms)
            VALUES('x','sub','b',1,'review',1);
        INSERT INTO token_market_claims(order_id,buyer,reason,created_ms) VALUES('x','b','review',1);
        INSERT INTO market_payment_channels(id,gateway_kind,display_name,created_at,updated_at)
            VALUES('x','dujiaopay','test','t','t');
        INSERT INTO market_payment_channel_revisions(channel_id,revision,merchant_id,merchant_fingerprint,
            api_key_id,api_secret_ciphertext,api_secret_nonce,webhook_secret_ciphertext,webhook_secret_nonce,key_version,created_at)
            VALUES('x',1,'m','old','','','','','',1,'t'),('x',2,'m','new','','','','','',1,'t');
        INSERT INTO market_binance_pay_accounts(id,channel_id,label,binance_uid,api_key_ciphertext,api_key_nonce,
            api_secret_ciphertext,api_secret_nonce,proxy_ciphertext,proxy_nonce,api_key_hint,proxy_hint,
            key_version,last_error_code,verified_at,created_at,updated_at)
            VALUES('x','x','test','uid','','','','','','','','',1,'SECRET_UNREADABLE','t','t','t');
        INSERT INTO market_topup_orders(id,user_id,channel_id,channel_revision,merchant_fingerprint,merchant_order_id,
            idempotency_key,request_fingerprint,amount_minor,status,created_at,updated_at)
            VALUES('x','b','x',1,'old','order','key','req',100,'review_required','t','t');
        UPDATE market_financial_risk_policy SET topup_circuit_open=1 WHERE id=1;
        INSERT INTO market_service_disputes(id,contract_id,buyer_user_id,provider_user_id,reason_code,status,created_at)
            VALUES('x','c','b','p','review','open','t');
        INSERT INTO share_market_terminations(id,subscription_id,share_id,buyer_user_id,provider_user_id,
            status,cutoff_at,updated_at,version,entitlement_id,payload_json)
            VALUES('x','sub','s','b','p','finance_pending','t','t',1,'e',
            '{"id":"x","subscriptionId":"sub","shareId":"s","entitlementId":"e","buyerUserId":"b","providerUserId":"p","cutoffAt":"t","version":1,"status":"finance_pending"}');
    "#).unwrap();
    let at = |age| {
        chrono::DateTime::from_timestamp(NOW - age, 0)
            .unwrap()
            .to_rfc3339()
    };
    let open = |code, entity, id| {
        crate::market_reconcile::case_tx(&c, code, entity, id, &at(86_400)).unwrap()
    };
    c.execute("UPDATE market_topup_orders SET payment_reported_at='t',payment_report_count=1 WHERE id='x'",[]).unwrap();
    for result in ["not_found", "refunded", "credited"] {
        c.execute("UPDATE market_topup_orders SET payment_report_ended_at='u',payment_report_result=?1 WHERE id='x'",crate::db::params![result]).unwrap();
        assert!(check("market_topup_payment_reported", "topup").unwrap());
    }
    c.execute("UPDATE market_topup_orders SET payment_report_ended_at=NULL,payment_report_result=NULL WHERE id='x'",[]).unwrap();
    assert_eq!(open("voucher_card_mismatch", "voucher_card", "card"), 1);
    assert_eq!(open("voucher_card_mismatch", "voucher_card", "card"), 0);
    open("topup_verification_failed", "topup", "x");
    open("gateway_unmatched_claim", "payment_channel", "x");
    open("earning_unlock_failed", "earning_lot", "x");
    open("gateway_orphan_paid_order", "gateway_order", "old:x");
    open("gateway_orphan_paid_order", "gateway_order", "new:x");
    c.execute(
        "UPDATE market_finance_reconciliation_cases SET status='resolved' WHERE object_id='new:x'",
        [],
    )
    .unwrap();
    for &(kind, entity) in CHECKED {
        assert!(!check(kind, entity).unwrap(), "still open: {kind}/{entity}");
    }
    c.execute(
        "UPDATE market_finance_reconciliation_cases SET created_at=?1 WHERE object_kind='topup'",
        crate::db::params![at(86_399)],
    )
    .unwrap();
    assert!(check("market_topup_review_stale", "finance_control").unwrap());
    c.execute(
        "UPDATE market_topup_orders SET status='credited' WHERE id='x'",
        [],
    )
    .unwrap();
    assert!(!check("market_gateway_external_refund", "topup").unwrap());
    c.execute_batch("
        UPDATE market_topup_orders SET payment_report_ended_at='u',payment_report_result='credited' WHERE id='x';
        DELETE FROM token_market_blocks WHERE kind='share' AND subject='s';
        UPDATE share_daily_claims SET resolved_ms=2,resolution='refund' WHERE id='x';
        UPDATE token_market_claims SET resolved_ms=2,resolution='refunded' WHERE order_id='x';
        UPDATE market_finance_reconciliation_cases SET status='resolved' WHERE status='open';
        UPDATE market_payment_channels SET rollout_state='canary' WHERE id='x';
        UPDATE market_binance_pay_accounts SET last_error_code=NULL WHERE id='x';
        UPDATE market_financial_risk_policy SET topup_circuit_open=0 WHERE id=1;
        UPDATE market_service_disputes SET status='resolved' WHERE id='x';
        UPDATE share_market_terminations SET status='completed',payload_json=json_set(payload_json,'$.status','completed') WHERE id='x';
    ").unwrap();
    for &(kind, entity) in CHECKED {
        assert!(check(kind, entity).unwrap(), "handled: {kind}/{entity}");
    }
    let orphan = "market_gateway_orphan_paid_order";
    assert!(
        !settled::rule("client", orphan, "gateway_order", &json!({}))
            .check(&c, "x", NOW)
            .unwrap()
    );
    open("gateway_orphan_paid_order", "gateway_order", "other:x");
    assert!(!check(orphan, "gateway_order").unwrap());
    for status in ["expired", "cancelled", "pending"] {
        c.execute(
            "UPDATE market_topup_orders SET status=?1 WHERE id='x'",
            crate::db::params![status],
        )
        .unwrap();
        assert_eq!(
            check("market_topup_reconcile_failing", "topup").unwrap(),
            status != "pending"
        );
    }
    c.execute_batch("UPDATE market_payment_channels SET rollout_state='off', archived_at='t' WHERE id='x';
        UPDATE market_binance_pay_accounts SET last_error_code='SECRET_UNREADABLE', archived_at='t' WHERE id='x';").unwrap();
    assert!(check("market_payment_secret_unreadable", "payment_channel").unwrap());
    assert!(check("market_payment_secret_unreadable", "binance_pay_account").unwrap());
}

fn fixture() -> (TestDirectory, crate::ServerState) {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    let dir = TestDirectory::new().unwrap();
    let mut config = proxy_test_config("market-alerts");
    config.database.path = dir.path().join("main.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.admin_emails.insert("owner@example.test".into());
    (dir, proxy_test_state(&config, Arc::default()))
}

async fn fire(store: &AlertStore, kind: &str, entity: &str, id: &str) -> String {
    store
        .ingest_signal(signal(kind, entity, id), policy())
        .await
        .unwrap()
        .unwrap()
        .incident_id
}

async fn reminders(store: &AlertStore, elapsed: i64) -> Vec<AlertTransition> {
    store
        .remind_signals(NOW + elapsed, 300, policy())
        .await
        .unwrap()
}

#[tokio::test]
async fn payment_report_replay_after_restart_does_not_send_twice() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join("metrics.db");
    let event = signal("market_topup_payment_reported", "topup", "o");
    let store = AlertStore::new(path.clone());
    let first = store
        .ingest_signal(event.clone(), policy())
        .await
        .unwrap()
        .unwrap();
    store
        .complete_in_app_events(vec![first.id], NOW)
        .await
        .unwrap();
    let store = AlertStore::new(path);
    assert!(
        store
            .ingest_signal(event, policy())
            .await
            .unwrap()
            .is_none()
    );
    assert!(store.pending_in_app_events().await.unwrap().is_empty());
    assert!(reminders(&store, 86400).await.is_empty());
}

#[tokio::test]
async fn market_reminders_back_off_across_restarts_and_replace_pending_deliveries() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join("metrics.db");
    let store = AlertStore::new(path.clone());
    let mut action = policy();
    for channel in &mut action.channels {
        channel.min_severity = "action".into();
    }
    let audit = || signal("market_finance_audit_mismatch", "finance_control", "audit");
    let firing = store
        .ingest_signal(audit(), action.clone())
        .await
        .unwrap()
        .unwrap();
    store
        .complete_in_app_events(vec![firing.id], NOW)
        .await
        .unwrap();
    let mut repeat = audit();
    repeat.occurred_at += 299;
    repeat.details["findings"] = 8.into();
    let observed = store
        .ingest_signal(repeat, action.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(observed.transition, "observed");
    assert!(reminders(&store, 299).await.is_empty());
    let first = store
        .remind_signals(NOW + 300, 300, action.clone())
        .await
        .unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].incident_id, firing.incident_id);
    let mut expected = observed.details.clone();
    expected["durationSecs"] = 300.into();
    expected["openCount"] = 1.into();
    assert_eq!(first[0].details, expected);
    let incident = store.incident(firing.incident_id).await.unwrap().unwrap();
    assert_eq!(incident.details, observed.details);
    assert_eq!(incident.last_seen_at, NOW + 299);
    assert_eq!(incident.occurrence_count, 2);
    assert_eq!(incident.last_transition_at, NOW + 300);
    assert!(reminders(&store, 300).await.is_empty());
    assert!(store.pending_in_app_events().await.unwrap().is_empty());

    let deliveries = store.list_deliveries(10).await.unwrap();
    assert_eq!(deliveries.len(), 4);
    for delivery in deliveries {
        if delivery.transition == "firing" {
            assert_eq!(delivery.status, "superseded");
        } else {
            assert_eq!(delivery.transition, "reminder");
            assert_eq!(delivery.status, "pending");
            let suffix = if delivery.channel == "telegram" {
                " · 仍未解决"
            } else {
                "（仍未解决）"
            };
            assert!(
                delivery
                    .body_preview
                    .lines()
                    .next()
                    .unwrap()
                    .ends_with(suffix)
            );
            assert!(delivery.body_preview.contains("已持续 5 分钟。"));
        }
    }

    drop(store);
    let store = AlertStore::new(path);
    for elapsed in [300, 899] {
        assert!(reminders(&store, elapsed).await.is_empty());
    }
    action.enabled = false;
    let second = store.remind_signals(NOW + 900, 300, action).await.unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].details["durationSecs"], 900);
    let deliveries = store.list_deliveries(10).await.unwrap();
    assert_eq!(deliveries.len(), 4);
    assert!(deliveries.iter().all(|d| d.status == "superseded"));
}

#[tokio::test]
async fn only_firing_action_signals_count_and_unsilencing_starts_a_new_interval() {
    let dir = TestDirectory::new().unwrap();
    let store = AlertStore::new(dir.path().join("metrics.db"));
    let case = |id| fire(&store, "market_finance_critical_case", "finance_case", id);
    let ack = case("ack").await;
    let silent = case("silent").await;
    let closed = case("closed").await;
    let owner = "owner@example.test";
    store
        .acknowledge(ack, owner.into(), None, NOW)
        .await
        .unwrap();
    store
        .silence(silent.clone(), owner.into(), None, NOW, 600)
        .await
        .unwrap();
    store.close(closed, owner.into(), None, NOW).await.unwrap();
    fire(&store, "market_token_dispute", "token_order", "x").await;
    // A repeated signal's raw severity cannot turn an Attention kind into Action.
    for _ in 0..2 {
        fire(&store, "client_offline", "client", "x").await;
    }
    assert!(reminders(&store, 599).await.is_empty());
    let expired = store.expire_silences(NOW + 600, policy()).await.unwrap();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].transition, "unsilenced");
    for elapsed in [600, 899] {
        assert!(reminders(&store, elapsed).await.is_empty());
    }
    let due = reminders(&store, 900).await;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].incident_id, silent);
    assert_eq!(due[0].details["openCount"], 1);
}

#[tokio::test]
async fn reminders_group_by_kind_and_wait_after_the_oldest_case_closes() {
    let dir = TestDirectory::new().unwrap();
    let store = AlertStore::new(dir.path().join("metrics.db"));
    let mut cases = HashMap::new();
    for offset in [1, 0, 2, 3, 299] {
        let mut event = signal(
            "market_finance_critical_case",
            "finance_case",
            &offset.to_string(),
        );
        event.occurred_at += offset;
        let transition = store.ingest_signal(event, policy()).await.unwrap().unwrap();
        assert_eq!(transition.transition, "firing");
        cases.insert(offset, transition.incident_id);
    }
    let share = fire(&store, "share_control_dead_letter", "share", "s").await;
    let first = reminders(&store, 300).await;
    assert_eq!(first.len(), 2);
    let count = |id: &str| {
        first.iter().find(|t| t.incident_id == id).unwrap().details["openCount"].as_u64()
    };
    assert_eq!(count(&cases[&0]), Some(5));
    assert_eq!(count(&share), Some(1));

    store
        .close(
            cases[&0].clone(),
            "owner@example.test".into(),
            None,
            NOW + 301,
        )
        .await
        .unwrap();
    assert!(reminders(&store, 599).await.is_empty());
    let next = reminders(&store, 600).await;
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].incident_id, cases[&1]);
    assert_eq!(next[0].details["openCount"], 4);
    assert_eq!(next[0].details["durationSecs"], 599);
}

#[tokio::test(start_paused = true)]
async fn busy_checks_finish_without_leaving_blocking_workers_queued() {
    let (_dir, state) = fixture();
    let store = state.alerting.store();
    let id = fire(store, "market_token_usage_rejected", "token_order", "busy").await;
    let busy = state.store.conn.lock().await;
    for at in [NOW, NOW + 60, NOW + 120] {
        assert!(!store.close_settled(&state.store, at).await.unwrap());
    }
    assert_eq!(
        store.incident(id.clone()).await.unwrap().unwrap().status,
        "firing"
    );
    drop(busy);
    assert!(store.close_settled(&state.store, NOW + 180).await.unwrap());
    assert_eq!(
        store.incident(id).await.unwrap().unwrap().status,
        "resolved"
    );
}

#[tokio::test(start_paused = true)]
async fn cycle_attempts_delivery_while_locked_and_catches_up_once() {
    use tokio::time::{Duration, timeout};
    let (_dir, mut state) = fixture();
    // Exercise the real send/finish path. The HTTPS-only client rejects
    // loopback HTTP locally, before opening any socket.
    Arc::get_mut(&mut state.alerting).unwrap().bark_http =
        reqwest::Client::builder().https_only(true).build().unwrap();
    {
        let mut settings = state.dynamic.write().await;
        settings.alerting.bark_enabled = true;
        settings.alerting.bark_device_key = Some("fixture-key".into());
        settings.alerting.bark_server_url = "http://127.0.0.1".into();
    }
    let service = &state.alerting;
    let store = service.store();
    let queued = fire(store, "share_control_dead_letter", "share", "s").await;
    let busy = state.store.conn.lock().await;
    crate::store::enqueue_operator_alert_signal_tx(
        &busy,
        "delayed",
        "client_offline:client:x",
        "firing",
        "client_offline",
        "client",
        Some("x"),
        "warning",
        "offline",
        "offline",
        json!({}),
        chrono::DateTime::from_timestamp(NOW, 0).unwrap(),
    )
    .unwrap();
    let mut last_check = None;
    timeout(
        Duration::from_secs(6),
        service.process_cycle(&state.store, "worker", &mut last_check),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(last_check.is_none());
    let deliveries = store.list_deliveries(10).await.unwrap();
    let bark = deliveries.iter().find(|d| d.channel == "bark").unwrap();
    assert_eq!(bark.incident_id, queued);
    assert_eq!((bark.status.as_str(), bark.attempts), ("retry", 1));
    assert_eq!(store.overview_counts().await.unwrap().active, 1);
    drop(busy);
    for _ in 0..2 {
        service
            .process_cycle(&state.store, "worker", &mut last_check)
            .await
            .unwrap();
    }
    assert!(last_check.is_some());
    let incidents = store.list_incidents(10, true).await.unwrap();
    assert_eq!(incidents.len(), 2);
    let delayed = incidents
        .iter()
        .find(|i| i.kind == "client_offline")
        .unwrap();
    assert_eq!(delayed.occurrence_count, 1);
    assert!(store.pending_in_app_events().await.unwrap().is_empty());
    let main = state.store.conn.lock().await;
    assert!(main.query_row(
        "SELECT status='completed' AND attempts=1 FROM operator_alert_signal_outbox WHERE source_event_id='delayed'",
        [], |r| r.get::<_, bool>(0)).unwrap());
    assert_eq!(
        main.query_row(
            "SELECT COUNT(*) FROM user_notification_events WHERE id='alert-incident:'||?1",
            crate::db::params![delayed.id],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn a_connection_lost_mid_batch_keeps_the_signal_order_and_repeats_nothing() {
    use tokio::time::{Duration, sleep};
    let (_dir, state) = fixture();
    let service = &state.alerting;
    let store = service.store();
    let signal = |conn: &crate::db::Connection, id: &str, client: &str, transition: &str, at| {
        crate::store::enqueue_operator_alert_signal_tx(
            conn,
            id,
            &format!("client_offline:client:{client}"),
            transition,
            "client_offline",
            "client",
            Some(client),
            "warning",
            "offline",
            "offline",
            json!({}),
            chrono::DateTime::from_timestamp(at, 0).unwrap(),
        )
        .unwrap();
    };
    let busy = state.store.conn.lock().await;
    signal(&busy, "a-down", "a", "firing", NOW);
    signal(&busy, "b-down", "b", "firing", NOW + 1);
    let mut last_check = None;
    // The claim is first in the queue. The next holder keeps the connection
    // for longer than the whole limit, before anything is acknowledged.
    let (checked, _, _) = tokio::join!(
        biased;
        service.process_main_database(
            &state.store,
            "worker",
            &mut last_check,
            3600,
            Default::default(),
        ),
        async {
            let _held = state.store.conn.lock().await;
            sleep(Duration::from_secs(10)).await;
        },
        async { drop(busy) },
    );
    assert!(!checked && last_check.is_none());
    assert_eq!(store.overview_counts().await.unwrap().active, 2);
    {
        let conn = state.store.conn.lock().await;
        // B recovers while its first signal still waits for the lease.
        signal(&conn, "b-up", "b", "resolved", NOW + 2);
    }
    for _ in 0..2 {
        service
            .process_cycle(&state.store, "worker", &mut last_check)
            .await
            .unwrap();
        let conn = state.store.conn.lock().await;
        conn.execute(
            "UPDATE operator_alert_signal_outbox SET claim_expires_at='2000-01-01T00:00:00+00:00'
             WHERE status='claimed'",
            [],
        )
        .unwrap();
    }
    let incidents = store.list_incidents(10, false).await.unwrap();
    assert_eq!(incidents.len(), 2);
    for incident in incidents {
        let open = incident.entity_id.as_deref() == Some("a");
        assert_eq!(incident.status, if open { "firing" } else { "resolved" });
        assert_eq!(incident.occurrence_count, 1);
    }
    let conn = state.store.conn.lock().await;
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM operator_alert_signal_outbox WHERE status!='completed'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[tokio::test]
async fn cycle_only_reminds_after_settled_incidents_close_successfully() {
    let (_dir, state) = fixture();
    let store = state.alerting.store();
    // The share has no block, so the order is ready to close.
    let settled = fire(store, "market_token_usage_rejected", "token_order", "order").await;
    let open = fire(store, "share_control_dead_letter", "share", "s").await;
    let conn = store.open().unwrap();
    let count =
        |id: &str| {
            conn.query_row(
        "SELECT COUNT(*) FROM alert_transitions WHERE incident_id=?1 AND transition='reminder'",
        [id], |row| row.get::<_,i64>(0),
    ).unwrap()
        };
    conn.execute_batch(
        "CREATE TRIGGER fail_close BEFORE INSERT ON alert_transitions
        WHEN NEW.transition='resolved' BEGIN SELECT RAISE(ABORT, 'closure failed'); END;",
    )
    .unwrap();
    state
        .alerting
        .process_cycle(&state.store, "worker", &mut None)
        .await
        .unwrap();
    assert_eq!(store.overview_counts().await.unwrap().active, 2);
    assert_eq!((count(&settled), count(&open)), (0, 0));

    conn.execute_batch("DROP TRIGGER fail_close").unwrap();
    state
        .alerting
        .process_cycle(&state.store, "worker", &mut None)
        .await
        .unwrap();
    assert_eq!((count(&settled), count(&open)), (0, 1));
    assert_eq!(
        store.incident(settled).await.unwrap().unwrap().status,
        "resolved"
    );
}

async fn assert_closed(state: &crate::ServerState, id: &str, closed_by: &str, order: &str) {
    let store = state.alerting.store();
    let row = store.incident(id.to_owned()).await.unwrap().unwrap();
    assert_eq!(row.status, "resolved");
    assert_eq!(row.details["closedBy"], closed_by);
    assert_eq!(row.details["reason"], "too high");
    assert_eq!(row.details["orderId"], order);
    assert_eq!(row.details["shareId"], "s");
    let deliveries = store.list_deliveries(100).await.unwrap();
    let sent: Vec<_> = deliveries.iter().filter(|d| d.incident_id == id).collect();
    assert_eq!(sent.len(), 2);
    assert!(
        sent.iter()
            .all(|d| d.status == "superseded" && d.transition == "firing")
    );
    state
        .alerting
        .mirror_in_app_events(&state.store, NOW + 60)
        .await
        .unwrap();
    let c = state.store.conn.lock().await;
    assert!(c.query_row("SELECT event_kind='operator_alert_resolved' AND json_extract(payload_json,'$.reason')='too high'
        FROM user_notification_events WHERE id='alert-incident:' || ?1",
        crate::db::params![id], |r|r.get::<_,bool>(0)).unwrap());
}

#[tokio::test]
async fn unblocking_one_share_closes_both_orders_but_not_a_failed_query() {
    let (_dir, state) = fixture();
    let store = state.alerting.store();
    let usage = "market_token_usage_rejected";
    let first = fire(store, usage, "token_order", "one").await;
    let second = fire(store, usage, "token_order", "two").await;
    let failed = fire(
        store,
        "market_share_daily_claim",
        "share_daily_claim",
        "bad",
    )
    .await;
    state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "
        INSERT INTO token_market_blocks VALUES ('share','s','review');
        CREATE TEMP VIEW share_daily_claims AS SELECT * FROM missing_source;
    ",
        )
        .unwrap();
    state
        .alerting
        .mirror_in_app_events(&state.store, NOW)
        .await
        .unwrap();
    store.close_settled(&state.store, NOW + 30).await.unwrap();
    assert_eq!(store.overview_counts().await.unwrap().active, 3);
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "DELETE FROM token_market_blocks WHERE kind='share' AND subject='s'",
            [],
        )
        .unwrap();

    // A second source event can arrive in the very same second.
    let snapshot = load_incident_by_id_tx(&store.open().unwrap(), &first)
        .unwrap()
        .unwrap();
    assert!(
        snapshot
            .close_rule()
            .check(&*state.store.conn.lock().await, "one", NOW)
            .unwrap()
    );
    assert_eq!(fire(store, usage, "token_order", "one").await, first);
    {
        let mut metrics = store.open().unwrap();
        let tx = metrics
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        close_if_unchanged_tx(&tx, &snapshot, NOW + 31).unwrap();
        tx.commit().unwrap();
    }
    let repeated = store.incident(first.clone()).await.unwrap().unwrap();
    assert_eq!(repeated.occurrence_count, 2);
    assert_eq!(repeated.last_seen_at, snapshot.last_seen_at);
    assert!(repeated.resolved_at.is_none());

    store.close_settled(&state.store, NOW + 60).await.unwrap();
    assert_closed(&state, &first, "settled", "one").await;
    assert_closed(&state, &second, "settled", "two").await;
    assert_eq!(store.list_incidents(10, true).await.unwrap()[0].id, failed);
    assert_ne!(fire(store, usage, "token_order", "one").await, first);
}

#[tokio::test]
async fn records_age_from_last_signal_without_refreshing_the_inbox_or_querying_business_data() {
    let (_dir, state) = fixture();
    let store = state.alerting.store();
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    state.store.conn.lock().await.query_log = Some(log.clone());
    store.close_settled(&state.store, NOW).await.unwrap();
    assert!(log.lock().unwrap().is_empty());
    for &(kind, entity) in RECORDS {
        fire(store, kind, entity, "x").await;
    }
    state
        .alerting
        .mirror_in_app_events(&state.store, NOW)
        .await
        .unwrap();
    let mut repeat = signal(RECORDS[0].0, RECORDS[0].1, "x");
    repeat.occurred_at += 1;
    store.ingest_signal(repeat, policy()).await.unwrap();
    log.lock().unwrap().clear();
    for (elapsed, active) in [(86_399, 4), (86_400, 1), (86_401, 0)] {
        store
            .close_settled(&state.store, NOW + elapsed)
            .await
            .unwrap();
        assert_eq!(store.overview_counts().await.unwrap().active, active);
        assert!(store.pending_in_app_events().await.unwrap().is_empty());
    }
    assert!(log.lock().unwrap().is_empty());
    assert_eq!(store.list_deliveries(100).await.unwrap().len(), 8);
    let c = state.store.conn.lock().await;
    assert_eq!(
        c.query_row(
            "SELECT COUNT(*) FROM user_notification_events
        WHERE event_kind='operator_alert_firing' AND created_at_ms=?1",
            crate::db::params![NOW * 1000],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        4
    );
}

#[tokio::test]
async fn close_endpoint_requires_admin_and_only_accepts_active_manual_incidents() {
    use axum::{
        body::Body,
        extract::ConnectInfo,
        http::{Request, StatusCode},
    };
    use std::net::SocketAddr;
    use tower::ServiceExt;
    let (_dir, state) = fixture();
    {
        let c = state.store.conn.lock().await;
        for user in ["owner", "member"] {
            let actor = crate::market_finance_auth::test_session(&c, user);
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                crate::db::params![crate::store::hash_token(user), actor.session_id],
            )
            .unwrap();
        }
    }
    let app = crate::api::router(state.clone());
    let close = |id: &str, user: &str| {
        let req = Request::post(format!("/v1/admin/alerting/incidents/{id}/close"))
            .header("host", "router.test")
            .header("authorization", format!("Bearer {user}"))
            .header("content-type", "application/json")
            .extension(ConnectInfo("127.0.0.1:2323".parse::<SocketAddr>().unwrap()))
            .body(Body::from(r#"{"note":"  checked  "}"#))
            .unwrap();
        app.clone().oneshot(req)
    };
    let store = state.alerting.store();
    let id = fire(
        store,
        "market_share_daily_usage_conflict",
        "share_daily",
        "sub",
    )
    .await;
    state
        .alerting
        .mirror_in_app_events(&state.store, NOW)
        .await
        .unwrap();
    assert_eq!(
        close(&id, "member").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(close(&id, "owner").await.unwrap().status(), StatusCode::OK);
    assert_closed(&state, &id, "owner", "sub").await;
    let (actor, note): (String,String) = store.open().unwrap().query_row(
        "SELECT actor_email,note FROM alert_transitions WHERE incident_id=?1 AND transition='resolved'",
        [&id], |r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(
        (actor.as_str(), note.as_str()),
        ("owner@example.test", "checked")
    );
    let audit = state.store.list_admin_audit(5).await.unwrap();
    assert!(audit.iter().any(|a| a.action == "alerting.incident.close"
        && a.actor_email.as_deref() == Some("owner@example.test")
        && a.payload_json.as_ref().is_some_and(|p| p.contains(&id))));
    assert_eq!(
        close(&id, "owner").await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_ne!(
        fire(
            store,
            "market_share_daily_usage_conflict",
            "share_daily",
            "sub"
        )
        .await,
        id
    );

    for (kind, entity) in [
        ("market_token_usage_rejected", "token_order"),
        ("client_offline", "client"),
        ("market_payment_channel_auth_failed", "binance_pay_account"),
        RECORDS[0],
    ] {
        let id = fire(store, kind, entity, "x").await;
        assert_eq!(
            close(&id, "owner").await.unwrap().status(),
            StatusCode::CONFLICT,
            "{kind}"
        );
    }
    for (scope, kind) in [
        ("metrics", "route_lifecycle"),
        ("clock", "router_clock_skew"),
    ] {
        let condition = AlertCondition {
            scope: scope.into(),
            kind: kind.into(),
            fingerprint: kind.into(),
            entity_kind: "router".into(),
            entity_id: None,
            severity: "critical".into(),
            title: kind.into(),
            message: kind.into(),
            details: json!({}),
        };
        let incident = store
            .reconcile_conditions(scope.into(), vec![condition], NOW, 300, policy())
            .await
            .unwrap();
        assert_eq!(
            close(&incident[0].incident_id, "owner")
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
    }
}

#[tokio::test]
async fn channel_health_reads_active_fingerprints_across_restarts() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join("metrics.db");
    let mut event = signal("market_payment_channel_failing", "payment_channel", "ch");
    event.fingerprint = "market:payment_channel_failing:payment_channel:ch".into();
    let observed = "2026-12-29T09:00:00.123456+00:00";
    event.details = json!({"observedAt":observed});
    AlertStore::new(path.clone())
        .ingest_signal(event.clone(), policy())
        .await
        .unwrap();
    let restarted = AlertStore::new(path);
    let open = restarted.open_payment_alerts().await.unwrap();
    assert_eq!(open[&event.fingerprint], observed);
    event.transition = "resolved".into();
    event.source_event_id = Uuid::new_v4().to_string();
    event.occurred_at += 60;
    restarted.ingest_signal(event, policy()).await.unwrap();
    assert!(restarted.open_payment_alerts().await.unwrap().is_empty());
}
