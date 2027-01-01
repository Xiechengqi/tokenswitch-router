use super::*;
use crate::alerting::{
    models::{AlertChannelPolicy, AlertDeliveryPolicy, AlertIncident},
    store::AlertStore,
};
use crate::test_support::TestDirectory;
use serde_json::{Value, json};

impl Outage {
    async fn third(&self) {
        self.scan(180).await;
        self.back(300).await;
        self.scan(600).await;
        self.back(720).await;
        self.scan(1020).await; // Last heartbeat at 840, two five-minute outages so far.
    }

    async fn notices(&self, bells: i64, chats: i64) {
        assert_eq!(self.count("SELECT COUNT(*) FROM user_notification_events WHERE scope='user' AND category='client'").await, bells);
        assert_eq!(
            self.count(
                "SELECT COUNT(*) FROM client_chat_system_outbox WHERE source_kind='client_presence'"
            )
            .await,
            chats
        );
    }

    async fn latest(&self) -> Value {
        let raw: String = self.store.conn.lock().await.query_row(
            "SELECT payload_json FROM user_notification_events WHERE scope='user' AND category='client' ORDER BY rowid DESC LIMIT 1",
            [], |row| row.get(0)).unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    async fn export(&self, alerts: &AlertStore, time: i64, expected: &[&str]) -> AlertIncident {
        let now = self.at(time);
        let policy = AlertDeliveryPolicy {
            enabled: true,
            dashboard_url: "https://router.test".into(),
            region: String::new(),
            channels: ["telegram", "bark"]
                .map(|channel| AlertChannelPolicy {
                    channel: channel.into(),
                    min_severity: if channel == "bark" {
                        "action"
                    } else {
                        "warning"
                    }
                    .into(),
                })
                .into(),
        };
        for signal in self
            .store
            .claim_operator_alert_signals("worker", now, 60, 50)
            .await
            .unwrap()
        {
            let id = signal.source_event_id.clone();
            alerts.ingest_signal(signal, policy.clone()).await.unwrap();
            self.store
                .complete_operator_alert_signal(&id, "worker", now)
                .await
                .unwrap();
        }
        let events = alerts.pending_in_app_events().await.unwrap();
        assert_eq!(
            events
                .iter()
                .map(|e| e.transition.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        crate::user_notifications::store_owner_alerts(&self.store, &events)
            .await
            .unwrap();
        alerts
            .complete_in_app_events(events.into_iter().map(|e| e.id).collect(), now.timestamp())
            .await
            .unwrap();
        let mut rows = alerts.list_incidents(5, false).await.unwrap();
        assert_eq!(rows.len(), 1);
        rows.pop().unwrap()
    }
}

#[tokio::test]
async fn third_outage_at_thirty_minutes_pages_both_channels_once_and_survives_restart() {
    let dir = TestDirectory::new().unwrap();
    let mut config = test_config("restart");
    config.database = crate::config::DatabaseConfig::local(dir.path().join("main.db"));
    let mut f = Outage {
        store: AppStore::new(&config).unwrap(),
        policy: ClientNotificationPolicy::from(&config.client_notifications),
        template: NotificationTemplateContext::from_config(&config),
        start: Utc.with_ymd_and_hms(2026, 12, 29, 9, 0, 0).unwrap(),
    };
    f.sync().await;
    f.add("one", 0).await;
    let alerts = AlertStore::new(dir.path().join("alerts.db"));
    f.scan(180).await;
    f.back(300).await;
    let first = f.export(&alerts, 420, &["firing", "resolved"]).await;
    f.scan(600).await;
    let again = f.export(&alerts, 600, &["reopened"]).await;
    assert_eq!(again.id, first.id);
    assert!(
        f.latest().await["summaryZh"]
            .as_str()
            .unwrap()
            .contains("第 2 次")
    );
    f.store
        .conn
        .lock()
        .await
        .execute(
            "INSERT INTO user_notification_reads(user_id,notification_id,read_at)
         SELECT 'operator',id,?1 FROM user_notification_events WHERE scope='owner'",
            params![f.at(601).to_rfc3339()],
        )
        .unwrap();
    f.back(720).await;
    let watching = f.export(&alerts, 840, &[]).await;
    assert!(watching.copy.summary_zh.contains("已连回，还在观察"));
    assert_eq!(watching.occurrence_count, 2);
    f.scan(1020).await;
    f.scan(2639).await;
    let down = f.export(&alerts, 2639, &[]).await;
    assert_eq!(down.occurrence_count, 3);
    assert!(down.copy.summary_zh.contains("离线") && down.copy.summary_zh.contains("3 次"));
    f.notices(3, 2).await;
    assert_eq!(
        f.count("SELECT COUNT(*) FROM user_notification_reads")
            .await,
        1
    );
    alerts
        .acknowledge(down.id, "owner".into(), None, f.at(2639).timestamp())
        .await
        .unwrap();
    f.scan(2640).await;
    f.notices(4, 3).await;
    let long = f.export(&alerts, 2640, &["firing"]).await;
    assert_eq!(long.id, first.id);
    assert_eq!(long.status, "firing");
    assert_eq!(long.occurrence_count, 3);
    assert!(long.copy.summary_zh.contains("已连续离线 30 分钟"));
    assert_eq!(
        f.count("SELECT COUNT(*) FROM user_notification_reads")
            .await,
        0
    );
    assert_eq!(
        f.count("SELECT COUNT(*) FROM user_notification_events WHERE scope='owner'")
            .await,
        1
    );
    let mut channels = Vec::new();
    while let Some(delivery) = alerts
        .claim_delivery("w".into(), f.at(2640).timestamp(), 60)
        .await
        .unwrap()
    {
        assert!(delivery.payload_text.contains("已连续离线 30 分钟"));
        channels.push(delivery.channel);
    }
    channels.sort();
    assert_eq!(channels, ["bark", "telegram"]);
    drop(f.store);
    f.store = AppStore::new(&config).unwrap();
    f.sync().await;
    f.scan(2700).await;
    f.back(2700).await;
    f.notices(4, 3).await;
    drop(f.store);
    f.store = AppStore::new(&config).unwrap();
    f.sync().await;
    f.beat("one", 6419).await;
    f.scan(6419).await;
    f.notices(4, 3).await;
    f.scan(6420).await;
    f.scan(6421).await;
    f.notices(5, 4).await;
    let closed = f.export(&alerts, 6421, &["resolved"]).await;
    assert!(closed.resolved_at.is_some());
    assert!(closed.copy.summary_zh.contains("掉线 3 次，共 41 分钟"));
    assert_eq!(f.latest().await["summaryEn"], closed.copy.summary_en);
}

#[tokio::test]
async fn late_confirmation_leaves_the_long_notice_to_the_next_offline_scan() {
    let f = Outage::new().await;
    f.scan(180).await;
    f.back(300).await;
    f.scan(2220).await; // Already 30 minutes since the last heartbeat at 420.
    f.notices(3, 2).await;
    f.scan(2221).await;
    f.notices(4, 3).await;
}

#[tokio::test]
async fn startup_grace_defers_the_long_notice_unless_the_client_reconnects() {
    for reconnect in [false, true] {
        let f = Outage::new().await;
        f.third().await;
        f.store
            .begin_notification_observation(f.at(2640), Duration::from_secs(180));
        f.scan(2640).await;
        f.notices(3, 2).await;
        if reconnect {
            f.back(2650).await;
        }
        f.scan(2819).await;
        f.notices(3, 2).await;
        f.scan(2820).await;
        f.scan(2821).await;
        let extra = i64::from(!reconnect);
        f.notices(3 + extra, 2 + extra).await;
        assert_eq!(f.count("SELECT COUNT(*) FROM operator_alert_signal_outbox WHERE json_extract(details_json,'$.presenceEvent')='long'").await, extra);
    }
}

#[tokio::test]
async fn a_long_outage_updates_a_silenced_incident_without_paging() {
    let f = Outage::new().await;
    f.third().await;
    let dir = TestDirectory::new().unwrap();
    let alerts = AlertStore::new(dir.path().join("alerts.db"));
    let down = f
        .export(&alerts, 1020, &["firing", "resolved", "reopened"])
        .await;
    let muted = alerts
        .silence(down.id, "owner".into(), None, f.at(1020).timestamp(), 3600)
        .await
        .unwrap();
    let sent = alerts.list_deliveries(10).await.unwrap().len();
    f.scan(2640).await;
    f.notices(4, 3).await;
    let long = f.export(&alerts, 2640, &[]).await;
    assert_eq!(long.status, "silenced");
    assert_eq!(long.silenced_until, muted.silenced_until);
    assert!(long.copy.summary_zh.contains("已连续离线 30 分钟"));
    assert_eq!(alerts.list_deliveries(10).await.unwrap().len(), sent);
}

#[tokio::test]
async fn third_ten_minute_outage_is_quiet_but_each_later_long_outage_gets_its_own_notice() {
    let f = Outage::new().await;
    f.third().await;
    f.back(1440).await;
    f.notices(3, 2).await;
    for (index, last) in [1560, 3540].into_iter().enumerate() {
        f.scan(last + 180).await;
        f.scan(last + 1800).await;
        f.scan(last + 1810).await;
        f.back(last + 1860).await;
        f.notices(4 + index as i64, 3 + index as i64).await;
    }
}

#[tokio::test]
async fn a_brief_heartbeat_breaks_the_thirty_minute_streak_without_confirming_recovery() {
    let f = Outage::new().await;
    f.third().await;
    f.beat("one", 2400).await;
    f.scan(2580).await;
    f.back(3000).await;
    f.notices(3, 2).await;
    assert_eq!(f.count("SELECT offline_episode FROM installation_notification_state WHERE installation_id='one'").await,3);
}

#[tokio::test]
async fn a_single_outage_has_no_long_reminder_and_only_a_gap_under_an_hour_reopens() {
    for gap in [59, 60, 61] {
        let f = Outage::new().await;
        f.scan(180).await;
        f.scan(1800).await;
        f.notices(1, 1).await;
        f.back(1900).await;
        let next = 2020 + gap * 60;
        f.beat("one", next - 180).await;
        f.scan(next).await;
        f.notices(3, 2).await;
        assert_eq!(
            f.latest().await["summaryZh"]
                .as_str()
                .unwrap()
                .contains("又掉线"),
            gap == 59
        );
        f.back(next + 120).await;
        f.notices(if gap == 59 { 3 } else { 4 }, 2).await;
    }
}

#[tokio::test]
async fn share_impact_is_counted_once_and_shared_even_when_the_client_is_offline() {
    let f = Outage::new().await;
    let log = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    {
        let mut c = f.store.conn.lock().await;
        c.execute_batch("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,
            owner_email,app_type,enabled_codex,token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
            SELECT value,value,'one',value,'owner@example.com','codex',value!='off',-1,0,0,
              CASE value WHEN 'gone' THEN 'deleted' WHEN 'paused' THEN 'paused' ELSE 'active' END,
              '2026-01-01','2030-01-01','2026-01-01'
              FROM json_each('[\"seat\",\"daily\",\"direct\",\"off\",\"paused\",\"gone\"]');
            INSERT INTO share_market_listings(id,share_id,installation_id,owner_user_id,owner_email,status,created_at,updated_at)
              VALUES('listing','seat','one','owner','owner@example.com','active','2026','2026');
            INSERT INTO share_market_seats(id,listing_id,position,status,token_period_json,created_at,updated_at)
              VALUES('seat','listing',1,'occupied','{}','2026','2026');
            INSERT INTO share_market_subscriptions(id,seat_id,listing_id,share_id,installation_id,
              entitlement_id,owner_user_id,owner_email,renter_user_id,renter_email,status,
              token_period_json,offer_revision,created_at,updated_at)
              VALUES('sub','seat','listing','seat','one','grant','owner','owner@example.com',
                'buyer','buyer@example.com','active_postpaid','{}',1,'2026','2026');
            INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
              app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
              VALUES('offer','daily','one','owner','owner@example.com','codex','openai',100,5,1,'active',1,1);").unwrap();
        c.query_log = Some(log.clone());
    }
    f.third().await;
    let dir = TestDirectory::new().unwrap();
    let alerts = AlertStore::new(dir.path().join("alerts.db"));
    f.export(&alerts, 1020, &["firing", "resolved", "reopened"])
        .await;
    let queries = log
        .lock()
        .unwrap()
        .iter()
        .filter(|q| q.contains("idx_shares_installation_id"))
        .count();
    assert_eq!(queries, 2, "first and second outage only");
    let latest = f.latest().await;
    let zh = latest["summaryZh"].as_str().unwrap();
    assert!(!zh.contains("buyer@example.com"));
    let c = f.store.conn.lock().await;
    let summary:String=c.query_row("SELECT json_extract(payload_json,'$.summaryZh') FROM user_notification_events WHERE scope='owner'",[],|row|row.get(0)).unwrap();
    assert_eq!(summary, zh);
    crate::user_notifications::assert_owner_bell(&c, "owner@example.com", 3, 3);
    drop(c);
    assert_eq!(
        f.store.process_client_chat_system_outbox(10).await.unwrap(),
        2
    );
    let (chat_zh, chat_en): (String, String) = f
        .store
        .conn
        .lock()
        .await
        .query_row(
            "SELECT json_extract(event_payload_json,'$.summaryZh'),
                    json_extract(event_payload_json,'$.summary') FROM chat_messages
         WHERE source_event_id='client_presence:offline:one:2:one'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        chat_zh,
        "Client one 又掉线了：恢复后不到 1 小时，这是第 2 次。之后不再逐次通知，稳定在线 1 小时后再告诉你。"
    );
    assert_eq!(
        chat_en,
        "Client one went offline for the second time, less than an hour after reconnecting. You won't be notified of each drop. We'll tell you once it has been online for 1 hour."
    );
    assert_eq!(
        zh,
        format!("{chat_zh}上面有 5 份 Share：3 份正在接单，2 份正在挂售，1 份正在出租。")
    );
    assert_eq!(
        latest["summaryEn"],
        format!(
            "{chat_en} This Client has 5 Shares. 3 are accepting requests. 2 are listed. 1 is rented."
        )
    );
    for text in [chat_zh, chat_en] {
        assert!(!text.contains("上面有") && !text.contains("Share"));
    }
}

#[test]
fn stable_summary_formats_total_offline_time_in_both_languages() {
    for (minutes, zh, en) in [
        (0, "0 分钟", "0 minutes"),
        (1, "1 分钟", "1 minute"),
        (44, "44 分钟", "44 minutes"),
        (60, "1 小时", "1 h"),
        (61, "1 小时 1 分钟", "1 h 1 min"),
        (434, "7 小时 14 分钟", "7 h 14 min"),
        (1440, "24 小时", "24 h"),
        (1441, "24 小时 1 分钟", "24 h 1 min"),
    ] {
        let facts = json!({
            "clientLabel": "X", "presenceEvent": "stable",
            "outageCount": 4, "offlineSecs": minutes * 60,
        });
        let copy =
            crate::notification_compose::alert_copy("client_offline", "", "resolved", &facts);
        assert_eq!(
            copy.summary_zh,
            format!("Client X 已稳定在线 1 小时。这段时间掉线 4 次，共 {zh}。")
        );
        assert_eq!(
            copy.summary_en,
            format!("Client X has been online for 1 hour. The 4 outages lasted {en} in total.")
        );
    }
}

#[tokio::test]
async fn no_shares_and_failed_counts_have_different_bilingual_copy() {
    for fail in [false, true] {
        let f = Outage::new().await;
        if fail {
            f.store
                .conn
                .lock()
                .await
                .execute_batch("CREATE TEMP VIEW share_daily_offers AS SELECT 1 AS unavailable")
                .unwrap();
        }
        f.scan(180).await;
        f.notices(1, 1).await;
        let p = f.latest().await;
        for (field, phrase) in [
            ("summaryZh", "上面没有 Share，不影响买家。"),
            ("summaryEn", "No buyers are affected."),
        ] {
            let text = p[field].as_str().unwrap();
            assert_eq!(text.contains(phrase), !fail);
            assert!(!text.contains(['{', '}']));
        }
        assert_eq!(
            f.count("SELECT COUNT(*) FROM operator_alert_signal_outbox")
                .await,
            1
        );
    }
}

#[tokio::test]
async fn failed_notice_writes_cannot_roll_back_presence_or_prevent_other_destinations() {
    let f = Outage::new().await;
    f.store
        .conn
        .lock()
        .await
        .execute_batch(
            "CREATE TEMP TRIGGER reject_notice BEFORE INSERT ON user_notification_events
           BEGIN SELECT RAISE(ABORT,'no bell'); END;
         CREATE TEMP TRIGGER reject_provider BEFORE INSERT ON client_notification_events
           BEGIN SELECT RAISE(ABORT,'no delivery'); END;",
        )
        .unwrap();
    f.scan(180).await;
    assert_eq!(
        f.count(
            "SELECT COUNT(*) FROM installation_notification_state WHERE presence_state='offline'"
        )
        .await,
        1
    );
    f.back(600).await;
    assert_eq!(
        f.count(
            "SELECT COUNT(*) FROM installation_notification_state WHERE presence_state='online'"
        )
        .await,
        1
    );
    assert_eq!(
        f.count("SELECT COUNT(*) FROM operator_alert_signal_outbox")
            .await,
        2
    );
    assert_eq!(
        f.count("SELECT COUNT(*) FROM client_chat_system_outbox")
            .await,
        1
    );
}

#[tokio::test]
async fn a_legacy_open_alert_closes_without_catching_up_missed_reminders() {
    let f = Outage::new().await;
    f.scan(180).await;
    let dir = TestDirectory::new().unwrap();
    let alerts = AlertStore::new(dir.path().join("alerts.db"));
    f.store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE operator_alert_signal_outbox SET details_json='{}'",
            [],
        )
        .unwrap();
    f.export(&alerts, 180, &["firing"]).await;
    f.scan(3600).await;
    f.notices(1, 1).await;
    f.back(4000).await;
    assert!(
        f.export(&alerts, 4120, &["resolved"])
            .await
            .resolved_at
            .is_some()
    );
    f.notices(2, 1).await;
}

#[test]
fn impact_uses_singular_and_omits_zero_categories_and_missing_fields() {
    for (accepting, en, zh) in [
        (1, "1 Share. 1 is accepting requests.", "1 份正在接单。"),
        (
            0,
            "1 Share. It is not accepting requests, listed or rented.",
            "都没有在接单、挂售或出租。",
        ),
    ] {
        let facts = json!({"clientLabel":"X","impact":{"total":1,"accepting":accepting,"listed":0,"rented":0}});
        let copy = crate::notification_compose::alert_copy("client_offline", "", "firing", &facts);
        assert!(copy.summary_en.contains(en));
        assert!(copy.summary_zh.contains(zh));
    }
    let missing = crate::notification_compose::alert_copy(
        "client_offline",
        "",
        "firing",
        &json!({"impact":{}}),
    );
    assert!(!missing.summary_en.contains(['{', '}']));
    assert!(!missing.summary_zh.contains(['{', '}']));
}
