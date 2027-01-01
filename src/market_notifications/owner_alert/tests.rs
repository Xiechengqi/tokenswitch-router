use super::*;
use crate::alerting::models::{AlertCondition, OperatorAlertSignal};
use crate::alerting::store::{AlertDeliveryResult, owner_alerts::WAITING_FOR_MONEY};
use crate::notification_kinds::{self, NoticeLevel};
use crate::proxy::tests::{proxy_test_config, proxy_test_state};
use crate::test_support::TestDirectory;
use delivery::{Prepared, finish_attempt_tx, prepare_tx};

const START: i64 = 1_780_000_000;
const OWNER: &str = "owner@example.test";
const CLAIM: &str = "market_token_dispute";
const REVIEW: &str = "market_token_review_due";
const ACTION: &str = "market_token_usage_rejected";
const SITE: &str = "https://router.example.test";

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(START + seconds, 0).unwrap()
}

fn time(seconds: i64) -> String {
    at(seconds).to_rfc3339()
}

async fn fixture() -> (TestDirectory, ServerState) {
    let dir = TestDirectory::new().unwrap();
    let mut config = proxy_test_config("owner-mail");
    config.database.path = dir.path().join("main.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.admin_emails.insert(OWNER.into());
    config.resend_from = Some("sender@example.test".into());
    config.resend_api_key = Some("unused".into());
    let state = proxy_test_state(&config, Default::default());
    state.store.conn.lock().await.execute(
        "INSERT INTO users(id,email_normalized,status,email_verified_at,created_at,last_login_at)
         VALUES('owner',?1,'active',?2,?2,?2)", params![OWNER,time(0)]).unwrap();
    (dir, state)
}

#[tokio::test]
async fn only_a_boolean_reports_platform_email_failure_in_notification_settings() {
    let (_dir, s) = fixture().await;
    let user = "member@example.test";
    let mut expected = json!(s.store.get_notification_settings(user).await.unwrap());
    assert_eq!(expected["emailDown"], false);
    s.store
        .platform_email
        .resume(&json!({"since":START, "count":2, "reason":"credentials"}));
    let settings = json!(s.store.get_notification_settings(user).await.unwrap());
    expected["emailDown"] = json!(true);
    assert!(settings == expected);
    let body = settings.to_string().to_lowercase();
    for private in ["reason", "count", "credentials", "resend", "emailhealth"] {
        assert!(!body.contains(private));
    }

    let conn = s.store.conn.lock().await;
    let status = status_tx(
        &conn,
        &OwnerMail::new(&s.config),
        true,
        s.store.platform_email.down(),
        &s.config.admin_emails,
        &time(1),
    )
    .unwrap();
    assert_eq!(status["down"], true);
}

async fn signal(
    state: &ServerState,
    kind: &str,
    id: &str,
    seconds: i64,
    transition: &str,
) -> String {
    let signal = OperatorAlertSignal {
        source_event_id: format!("{kind}:{id}:{transition}"),
        fingerprint: format!("{kind}:{id}"),
        transition: transition.into(),
        kind: kind.into(),
        entity_kind: if kind == "market_voucher_dispute" {
            "voucher_order"
        } else {
            "token_order"
        }
        .into(),
        entity_id: Some(id.into()),
        severity: "warning".into(),
        title: "PRIVATE_TITLE".into(),
        message: "PRIVATE_MESSAGE".into(),
        details: json!({"orderId":id, "reason":"PRIVATE_CLAIM", "proof":"PRIVATE_PROOF",
            "summary":"PRIVATE_SUMMARY", "buyerEmail":"buyer@example.test", "sellerEmail":"seller@example.test",
            "credential":"PRIVATE_CREDENTIAL"}),
        occurred_at: START + seconds,
        attempts: 0,
    };
    state
        .alerting
        .store()
        .ingest_signal(signal, state.alerting.current_delivery_policy().await)
        .await
        .unwrap()
        .unwrap()
        .incident_id
}

async fn fire(state: &ServerState, kind: &str, id: &str, seconds: i64) -> String {
    signal(state, kind, id, seconds, "firing").await
}

async fn mirror(state: &ServerState, seconds: i64) {
    let store = state.alerting.store();
    let events = store.pending_in_app_events().await.unwrap();
    crate::user_notifications::store_owner_alerts(&state.store, &events)
        .await
        .unwrap();
    store
        .complete_in_app_events(events.into_iter().map(|e| e.id).collect(), START + seconds)
        .await
        .unwrap();
}

async fn queue(state: &ServerState, seconds: i64) {
    let admins = state.dynamic.read().await.admin_emails.clone();
    OwnerMail::new(&state.config)
        .queue(&state.store, &state.alerting, admins, at(seconds))
        .await
        .unwrap();
}

async fn outbox(state: &ServerState) -> Vec<(String, Value)> {
    let conn = state.store.conn.lock().await;
    let mut query = conn
        .prepare(
            "SELECT recipient_user_id,payload_json FROM market_notification_outbox
        WHERE event_kind='owner_alert' ORDER BY created_at,recipient_user_id",
        )
        .unwrap();
    query
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                serde_json::from_str(&r.get::<_, String>(1)?).unwrap(),
            ))
        })
        .unwrap()
        .collect::<crate::db::Result<_>>()
        .unwrap()
}

async fn read(state: &ServerState, id: &str, seconds: i64) {
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "INSERT INTO user_notification_reads(user_id,notification_id,read_at)
         VALUES('owner','alert-incident:'||?1,?2)",
            params![id, time(seconds)],
        )
        .unwrap();
}

async fn claim(state: &ServerState, seconds: i64) -> Claimed {
    let conn = state.store.conn.lock().await;
    claim_tx(&conn, "worker", &time(seconds)).unwrap().remove(0)
}

#[tokio::test]
async fn ten_minutes_only_for_unhandled_unread_incidents_and_no_extra_bell_event() {
    let (_dir, s) = fixture().await;
    let alerts = s.alerting.store();
    let open = fire(&s, CLAIM, "T1", 0).await;
    let ack = fire(&s, CLAIM, "T2", 0).await;
    let muted = fire(&s, CLAIM, "T3", 0).await;
    let seen = fire(&s, CLAIM, "T4", 0).await;
    fire(&s, CLAIM, "T5", 0).await;
    alerts
        .acknowledge(ack, OWNER.into(), None, START + 1)
        .await
        .unwrap();
    alerts
        .silence(muted, OWNER.into(), None, START + 1, 3600)
        .await
        .unwrap();
    signal(&s, CLAIM, "T5", 1, "resolved").await;
    mirror(&s, 2).await;
    read(&s, &seen, 3).await;
    queue(&s, 599).await;
    assert!(outbox(&s).await.is_empty());
    s.dynamic.write().await.alerting.enabled = false;
    queue(&s, 600).await;
    assert!(outbox(&s).await.is_empty());
    s.dynamic.write().await.alerting.enabled = true;
    queue(&s, 600).await;
    let rows = outbox(&s).await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].1["incidentIds"] == json!([open]));
    let item = claim(&s, 600).await;
    assert!(kind(&item.event_kind).unwrap().mandatory);
    assert_eq!(delivery::purpose(&item), Some("owner_alert"));
    let conn = s.store.conn.lock().await;
    let page = feed_tx(&conn, "owner", None).unwrap();
    assert!(page.items.is_empty() && page.unread == 0);
    assert!(feed_tx(&conn, "owner", Some(&item.id)).is_err());
    assert!(
        !preferences_tx(&conn, "owner")
            .unwrap()
            .iter()
            .any(|p| p.event_kind == "owner_alert")
    );
    crate::user_notifications::assert_owner_bell(&conn, OWNER, 5, 3);
}

#[tokio::test]
async fn read_warning_escalates_on_the_original_clock_and_keeps_the_daily_mail_limit() {
    let (_dir, s) = fixture().await;
    let policy = s.alerting.current_delivery_policy().await;
    let sample = |seconds, severity: &str| {
        s.alerting.store().reconcile_conditions(
            "metrics".into(),
            vec![AlertCondition {
                fingerprint: "fd_pressure:router:router".into(),
                scope: "metrics".into(),
                kind: "fd_pressure".into(),
                entity_kind: "router".into(),
                entity_id: None,
                severity: severity.into(),
                title: "FD pressure".into(),
                message: String::new(),
                details: json!({}),
            }],
            START + seconds,
            3600,
            policy.clone(),
        )
    };
    sample(0, "warning").await.unwrap();
    let id = sample(30, "warning").await.unwrap().remove(0).incident_id;
    mirror(&s, 30).await;
    read(&s, &id, 31).await;

    // Ten minutes since the warning, with no extra wait after escalation.
    sample(630, "critical").await.unwrap();
    mirror(&s, 630).await;
    queue(&s, 630).await;
    let rows = outbox(&s).await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].1["incidentIds"] == json!([id]));
    let item = claim(&s, 630).await;
    assert!(current(&s, &item, 630).await);
    {
        let c = s.store.conn.lock().await;
        let Prepared::Send(sent) = prepare(&c, &item, 630, "original") else {
            panic!()
        };
        finish_attempt_tx(&c, &sent, &Ok("receipt".into()), &time(630)).unwrap();
    }
    read(&s, &id, 631).await;

    // Sustain warning pressure for the downgrade, then escalate after the hourly limit.
    for t in (3300..=4200).step_by(60) {
        sample(t, "warning").await.unwrap();
    }
    let again = sample(4231, "critical").await.unwrap().remove(0);
    assert_eq!(again.transition, "escalated");
    assert_eq!(again.incident_id, id);
    mirror(&s, 4231).await;
    crate::user_notifications::assert_owner_bell(&*s.store.conn.lock().await, OWNER, 1, 1);
    for (elapsed, count) in [(3601, 1), (86399, 1), (86400, 2)] {
        queue(&s, 630 + elapsed).await;
        assert_eq!(outbox(&s).await.len(), count);
    }
}

#[tokio::test]
async fn every_action_and_money_kind_but_not_cpu_or_the_mail_failure_itself() {
    let (_dir, s) = fixture().await;
    let mut expected = HashSet::new();
    let mut metrics = Vec::new();
    assert_eq!(WAITING_FOR_MONEY.len(), 10);
    for k in notification_kinds::KINDS {
        let action = notification_kinds::alert_level(k.kind, "critical") == NoticeLevel::Action;
        if !action && !WAITING_FOR_MONEY.contains(&k.kind) && k.kind != "host_cpu_pressure" {
            continue;
        }
        if crate::notification_compose::is_market_alert(k.kind) {
            expected.insert(fire(&s, k.kind, k.kind, 1).await);
        } else {
            metrics.push(AlertCondition {
                fingerprint: format!("metric:{}", k.kind),
                scope: "metrics".into(),
                kind: k.kind.into(),
                entity_kind: "router".into(),
                entity_id: None,
                severity: if action { "critical" } else { "warning" }.into(),
                title: k.kind.into(),
                message: String::new(),
                details: json!({}),
            });
        }
    }
    let store = s.alerting.store();
    for sample in [0, 30] {
        store
            .reconcile_conditions(
                "metrics".into(),
                metrics.clone(),
                START + sample,
                3600,
                s.alerting.current_delivery_policy().await,
            )
            .await
            .unwrap();
    }
    let active = store.list_incidents(100, true).await.unwrap();
    for k in metrics {
        let i = active.iter().find(|i| i.kind == k.kind).unwrap();
        if k.kind == "host_cpu_pressure" {
            assert_eq!(i.started_at, START + 30);
        } else if k.kind != "platform_email_failing" {
            expected.insert(i.id.clone());
        }
    }
    mirror(&s, 630).await;
    queue(&s, 630).await;
    let rows = outbox(&s).await;
    assert_eq!(rows.len(), 1);
    let ids: HashSet<String> = serde_json::from_value(rows[0].1["incidentIds"].clone()).unwrap();
    assert_eq!(ids, expected);
    assert!(rows[0].1["items"].as_array().unwrap().iter().any(|i| {
        i["path"]
            .as_str()
            .unwrap()
            .starts_with("/metrics/?tab=alerts&incident=")
    }));
}

async fn channels(s: &ServerState, bark: bool, minimum: &str) {
    let mut d = s.dynamic.write().await;
    let a = &mut d.alerting;
    a.telegram_enabled = true;
    a.telegram_bot_token = Some("unused".into());
    a.telegram_chat_id = Some("123".into());
    a.telegram_min_severity = minimum.into();
    a.bark_enabled = bark;
    a.bark_device_key = Some("unused-test".into());
    a.bark_min_severity = minimum.into();
}

async fn finish_push(s: &ServerState, result: &str, seconds: i64) -> String {
    let store = s.alerting.store();
    let claim = store
        .claim_delivery("worker".into(), START + seconds, 60)
        .await
        .unwrap()
        .unwrap();
    let channel = claim.channel.clone();
    let result = match result {
        "sent" => AlertDeliveryResult::Sent {
            provider_message_id: None,
            http_status: Some(200),
        },
        "retry" => AlertDeliveryResult::Retry {
            error: "retry".into(),
            failure_code: None,
            failure_hint: None,
            failure_details: None,
            next_attempt_at: START + 3600,
            http_status: None,
        },
        "dead_letter" => AlertDeliveryResult::DeadLetter {
            error: "declined".into(),
            failure_code: None,
            failure_hint: None,
            failure_details: None,
            http_status: None,
        },
        _ => unreachable!(),
    };
    store
        .finish_delivery(claim, result, START + seconds)
        .await
        .unwrap();
    channel
}

#[tokio::test]
async fn only_unsent_pushes_above_the_configured_threshold_qualify() {
    let (_dir, s) = fixture().await;
    channels(&s, false, "warning").await;
    fire(&s, CLAIM, "delivered", 0).await;
    assert_eq!(finish_push(&s, "sent", 0).await, "telegram");
    let retry = fire(&s, CLAIM, "retry", 0).await;
    finish_push(&s, "retry", 0).await;
    let dead = fire(&s, CLAIM, "dead", 0).await;
    finish_push(&s, "dead_letter", 0).await;
    channels(&s, true, "warning").await;
    fire(&s, CLAIM, "both", 0).await;
    let first = finish_push(&s, "dead_letter", 0).await;
    assert_ne!(first, finish_push(&s, "sent", 0).await);
    mirror(&s, 0).await;
    queue(&s, 599).await;
    assert!(outbox(&s).await.is_empty());
    queue(&s, 600).await;
    let rows = outbox(&s).await;
    assert_eq!(rows.len(), 1);
    let ids: HashSet<String> = serde_json::from_value(rows[0].1["incidentIds"].clone()).unwrap();
    assert_eq!(ids, HashSet::from([retry, dead]));
    channels(&s, false, "action").await;
    let below = fire(&s, REVIEW, "low", 601).await;
    mirror(&s, 601).await;
    queue(&s, 4200).await;
    assert_eq!(outbox(&s).await.len(), 1);
    s.dynamic.write().await.alerting.telegram_bot_token = None;
    queue(&s, 4200).await;
    let rows = outbox(&s).await;
    assert_eq!(rows.len(), 2);
    assert!(rows[1].1["incidentIds"] == json!([below]));
}

#[tokio::test]
async fn three_alerts_share_one_bilingual_message_in_priority_and_age_order() {
    let (_dir, s) = fixture().await;
    let first = fire(&s, CLAIM, "T1", 0).await;
    let next = fire(&s, REVIEW, "T2", 300).await;
    let urgent = fire(&s, ACTION, "T3", 600).await;
    mirror(&s, 600).await;
    tokio::join!(queue(&s, 1200), queue(&s, 1200));
    let rows = outbox(&s).await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].1["incidentIds"] == json!([urgent, first, next]));
    let item = claim(&s, 1200).await;
    let (title, html, text) = render_email(&item, SITE);
    assert_eq!(title, "有 3 件事等你处理 / 3 alerts need your attention");
    assert_eq!(super::super::render(&item, SITE).1, text);
    for value in [
        "已持续 10 分钟。",
        "Open for 20 minutes.",
        "已持续 15 分钟。",
        "/token-market/?view=manage&tab=risk#tm-claims",
        FASTER,
        "/settings/?section=telegram",
    ] {
        assert!(text.contains(value));
    }
    assert!(html.contains("manage&amp;tab=risk#tm-claims"));
    assert!(!html.contains("manage&tab="));
    for value in [&title, &html, &text, &item.payload.to_string()] {
        assert!(!value.contains("PRIVATE_") && !value.contains("@example.test"));
    }
    assert!(!text.contains("orderId") && !text.contains("market_token") && !text.contains("。 "));
    let mut long = item;
    long.payload["items"][0]["zh"] = json!("<img src=x> & \"".to_owned() + &"🟢".repeat(2500));
    let (_, html, _) = render_email(&long, SITE);
    assert!(html.contains("&lt;img src=x&gt; &amp; &quot;") && !html.contains("<img src=x>"));
    let plain = telegram(&long, SITE).1;
    assert!(plain.encode_utf16().count() <= crate::telegram::MAX_MESSAGE_CHARS);
    assert!(plain.ends_with("/settings/?section=telegram") && plain.contains("还有 3 条"));
}

#[tokio::test]
async fn overflow_counts_toward_the_same_budget_and_new_incidents_wait_a_rolling_hour() {
    let (_dir, s) = fixture().await;
    for i in 0..12 {
        fire(&s, CLAIM, &format!("C{i}"), i).await;
    }
    mirror(&s, 12).await;
    queue(&s, 700).await;
    let item = claim(&s, 700).await;
    assert_eq!(item.payload["items"].as_array().unwrap().len(), 10);
    let (title, _, text) = render_email(&item, SITE);
    assert!(title.contains("12 alerts"));
    assert_eq!(text.matches("Open for").count(), 10);
    assert!(text.contains("还有 2 条 / 2 more") && !text.contains("C10"));
    let new = fire(&s, CLAIM, "new", 701).await;
    mirror(&s, 701).await;
    queue(&s, 4299).await;
    assert_eq!(outbox(&s).await.len(), 1);
    queue(&s, 4300).await;
    let rows = outbox(&s).await;
    assert_eq!(rows.len(), 2);
    assert!(rows[1].1["incidentIds"] == json!([new]));
}

#[tokio::test]
async fn no_mail_budget_without_sender_and_a_restart_cannot_reset_the_three_reminders() {
    let (_dir, mut s) = fixture().await;
    fire(&s, CLAIM, "T1", 0).await;
    mirror(&s, 1).await;
    let sender = s.config.resend_from.take();
    queue(&s, 600).await;
    s.config.resend_from = sender;
    let credential = s.config.resend_api_key.take();
    queue(&s, 601).await;
    assert!(outbox(&s).await.is_empty());
    s.config.resend_api_key = credential;
    queue(&s, 602).await;
    let config = s.config.clone();
    drop(s);
    let s = proxy_test_state(&config, Default::default());
    for (elapsed, n) in [
        (0, 1),
        (3600, 1),
        (86399, 1),
        (86400, 2),
        (172799, 2),
        (172800, 3),
        (259200, 3),
    ] {
        queue(&s, 602 + elapsed).await;
        assert_eq!(outbox(&s).await.len(), n);
    }
}

#[tokio::test]
async fn recipients_are_verified_independent_and_handler_claims_are_not_duplicated() {
    let (_dir, s) = fixture().await;
    let derived = s.config.default_admin_email().unwrap();
    let mut admins = HashSet::from([
        OWNER.to_owned(),
        derived.clone(),
        "absent@example.test".into(),
    ]);
    {
        let c = s.store.conn.lock().await;
        for (id, status, verified) in [
            ("backup", "active", true),
            ("disabled", "disabled", true),
            ("unverified", "active", false),
            ("derived", "active", true),
            ("member", "active", true),
        ] {
            let address = if id == "derived" {
                derived.clone()
            } else {
                format!("{id}@example.test")
            };
            if id != "member" {
                admins.insert(address.clone());
            }
            c.execute("INSERT INTO users(id,email_normalized,status,email_verified_at,created_at,last_login_at)
                VALUES(?1,?2,?3,?4,?5,?5)", params![id,address,status,verified.then(|| time(0)),time(0)]).unwrap();
        }
        c.execute("INSERT INTO market_voucher_dispute_handlers(user_id,version,enabled,granted_by,updated_at)
            VALUES('backup',1,1,'owner',?1)",params![time(0)]).unwrap();
        c.execute("INSERT INTO user_notification_channels(user_id,channel,enabled,state,target,created_at,updated_at)
            VALUES('owner','telegram',1,'ready','123',?1,?1)",params![time(0)]).unwrap();
    }
    s.dynamic.write().await.admin_emails = admins.clone();
    let common = fire(&s, ACTION, "urgent", 0).await;
    let seen = fire(&s, CLAIM, "read", 0).await;
    let voucher = fire(&s, "market_voucher_dispute", &"a".repeat(48), 1).await;
    // Opened before "backup" became a handler, so no handler mail exists for it.
    let earlier = fire(&s, "market_voucher_dispute", &"b".repeat(48), 2).await;
    mirror(&s, 3).await;
    enqueue_user_notification_tx(
        &*s.store.conn.lock().await,
        "buyer",
        "backup",
        "voucher_order_updated",
        "voucher_order",
        &"a".repeat(48),
        "handler-mail",
        json!({"role":"handler","action":"disputed"}),
        &time(603),
    )
    .unwrap();
    read(&s, &seen, 4).await;
    queue(&s, 602).await;
    let rows = outbox(&s).await;
    assert_eq!(rows.len(), 2);
    assert!(rows[0].0 == "backup" && rows[0].1["incidentIds"] == json!([common, seen, earlier]));
    assert!(rows[1].0 == "owner" && rows[1].1["incidentIds"] == json!([common, voucher, earlier]));
    let c = s.store.conn.lock().await;
    for _ in 0..2 {
        let i = claim_tx(&c, "worker", &time(602)).unwrap().remove(0);
        let r = recipient_tx(&c, &i).unwrap();
        assert!(r.email == Some(format!("{}@example.test", i.recipient_user_id)));
        assert_eq!(r.telegram_chat.is_some(), i.recipient_user_id == "owner");
        assert!(!r.opted_out && !i.payload.to_string().contains('@'));
    }
    let status = status_tx(
        &c,
        &OwnerMail::new(&s.config),
        true,
        false,
        &admins,
        &time(602),
    )
    .unwrap();
    assert!(
        status["count"] == 2
            && status["first"] == "b***@example.test"
            && status["issues"] == json!([])
    );
    assert!(!status.to_string().contains("backup@"));
}

async fn refreshed(s: &ServerState, i: &Claimed, seconds: i64) -> Option<Value> {
    let r = {
        let c = s.store.conn.lock().await;
        recipient_tx(&c, i).unwrap()
    };
    let alerts = live(s, i, &r, START + seconds).await.unwrap();
    let c = s.store.conn.lock().await;
    let mut content = i.clone();
    refresh_tx(&c, i, &r, &alerts, &mut content, &time(seconds))
        .unwrap()
        .then_some(content.payload)
}

async fn current(s: &ServerState, i: &Claimed, seconds: i64) -> bool {
    refreshed(s, i, seconds).await.is_some()
}

#[tokio::test]
async fn before_each_attempt_recheck_the_same_unread_incidents_and_admin_grant() {
    let (_dir, s) = fixture().await;
    fire(&s, CLAIM, "one", 0).await;
    let two = fire(&s, CLAIM, "two", 0).await;
    mirror(&s, 1).await;
    queue(&s, 600).await;
    let i = claim(&s, 600).await;
    signal(&s, CLAIM, "one", 601, "resolved").await;
    mirror(&s, 602).await;
    // Held back for an hour: only the open alert, with its real duration.
    let late = refreshed(&s, &i, 4200).await.unwrap();
    assert!(late["incidentIds"] == json!([two]));
    assert!(
        late["items"][0]["zh"]
            .as_str()
            .unwrap()
            .ends_with("已持续 1 小时 10 分钟。")
    );
    {
        let r = recipient_tx(&*s.store.conn.lock().await, &i).unwrap();
        let alerts = live(&s, &i, &r, START + 602).await.unwrap();
        let moved = Recipient {
            telegram_chat: Some("456".into()),
            ..r
        };
        let c = s.store.conn.lock().await;
        // Neither sent to the old target nor dropped.
        assert!(refresh_tx(&c, &i, &moved, &alerts, &mut i.clone(), &time(602)).is_err());
    }
    s.dynamic.write().await.admin_emails.clear();
    assert!(!current(&s, &i, 603).await);
    s.dynamic.write().await.admin_emails.insert(OWNER.into());
    read(&s, &two, 604).await;
    assert!(!current(&s, &i, 604).await);
    {
        let c = s.store.conn.lock().await;
        assert_eq!(
            delivery::skip_obsolete_tx(&c, &i, &time(604), true).unwrap(),
            Some("superseded")
        );
    }
    signal(&s, CLAIM, "two", 605, "resolved").await;
    mirror(&s, 606).await;
    assert!(!current(&s, &i, 606).await);
    queue(&s, 87000).await;
    assert_eq!(outbox(&s).await.len(), 1);
}

#[tokio::test]
async fn a_push_that_succeeds_after_queueing_stops_the_email() {
    let (_dir, s) = fixture().await;
    channels(&s, false, "attention").await;
    fire(&s, CLAIM, "pending", 0).await;
    mirror(&s, 0).await;
    queue(&s, 600).await;
    let i = claim(&s, 600).await;
    assert!(current(&s, &i, 600).await);
    finish_push(&s, "sent", 601).await;
    assert!(!current(&s, &i, 602).await);
}

fn prepare(c: &Connection, item: &Claimed, seconds: i64, account: &str) -> Prepared {
    let (title, html, text) = render_email(item, SITE);
    let envelope = json!({"target":OWNER, "subject":title, "html":html, "text":text, "credentialFingerprint":account});
    prepare_tx(
        c,
        item,
        "email",
        "owner_alert",
        envelope,
        true,
        &time(seconds),
    )
    .unwrap()
}

#[tokio::test]
async fn an_unclear_attempt_never_changes_its_body_or_key_or_replays_under_another_account() {
    let (_dir, s) = fixture().await;
    fire(&s, CLAIM, "T1", 0).await;
    mirror(&s, 0).await;
    queue(&s, 600).await;
    let mut i = claim(&s, 600).await;
    let (title, _, text) = render_email(&i, SITE);
    assert_eq!(
        title,
        "Token 市场买家申请复核订单 / Token Market order disputed by its buyer"
    );
    assert!(
        text.contains("编号 T1。已持续 10 分钟。") && text.contains("ID T1. Open for 10 minutes.")
    );
    let c = s.store.conn.lock().await;
    let Prepared::Send(first) = prepare(&c, &i, 600, "original") else {
        panic!()
    };
    i.payload["items"][0]["zh"] = json!("changed");
    let Prepared::Send(retry) = prepare(&c, &i, 721, "original") else {
        panic!()
    };
    assert!(retry.key == first.key && retry.envelope == first.envelope);
    finish_attempt_tx(
        &c,
        &retry,
        &Err(delivery::failure("timeout", true, None)),
        &time(721),
    )
    .unwrap();
    for account in ["changed", "original"] {
        assert!(
            matches!(prepare(&c,&i,1200,account),Prepared::Done(status) if status=="uncertain")
        );
    }
    let same: bool = c
        .query_row(
            "SELECT COUNT(*)=1 AND MIN(idempotency_key)=?1 FROM market_notification_deliveries
        WHERE event_id=?2",
            params![first.key, i.id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(same);
}

#[tokio::test]
async fn delayed_digests_keep_an_hour_between_emails_and_show_only_masked_recent_bounces() {
    let (_dir, s) = fixture().await;
    fire(&s, CLAIM, "first", 0).await;
    mirror(&s, 0).await;
    queue(&s, 600).await;
    fire(&s, CLAIM, "second", 700).await;
    mirror(&s, 700).await;
    queue(&s, 4200).await;
    let first = claim(&s, 4200).await;
    let next = claim(&s, 4200).await;
    let c = s.store.conn.lock().await;
    let Prepared::Send(sent) = prepare(&c, &first, 4200, "original") else {
        panic!()
    };
    assert!(matches!(
        prepare(&c, &next, 4200, "original"),
        Prepared::Deferred(_)
    ));
    finish_attempt_tx(&c, &sent, &Ok("receipt".into()), &time(4201)).unwrap();
    assert!(matches!(
        prepare(&c, &next, 7800, "original"),
        Prepared::Deferred(_)
    ));
    assert!(matches!(
        prepare(&c, &next, 7801, "original"),
        Prepared::Send(_)
    ));
    c.execute(
        "UPDATE market_notification_deliveries SET provider_status='bounced',provider_status_at=?1
        WHERE id=?2",
        params![time(7802), sent.id],
    )
    .unwrap();
    let status = |at| {
        status_tx(
            &c,
            &OwnerMail::new(&s.config),
            true,
            false,
            &s.config.admin_emails,
            &time(at),
        )
        .unwrap()
    };
    let now = status(7802);
    assert!(now["issues"] == json!(["o***@example.test"]) && !now.to_string().contains(OWNER));
    assert!(status(7802 + 31 * 86400)["issues"] == json!([]));
}
