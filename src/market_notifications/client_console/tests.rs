use super::*;

const START: i64 = 1_798_761_600; // 2027-01-01 00:00 UTC
const BAD: &str = "probe_failure_confirmed";
const GOOD: &str = "probe_succeeded";

fn time(sec: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(sec, 0).unwrap()
}

fn seed(c: &Connection, count: usize) {
    c.execute_batch("INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES('owner','owner@example.test','a','a','a'),('other','other@example.test','a','a','a')").unwrap();
    for n in 0..count {
        let id = format!("desk-{n:03}");
        crate::test_support::online_listing(c, &id, "owner", "owner@example.test");
        c.execute("INSERT INTO installation_notification_state(installation_id,monitoring_enabled,presence_state,created_at,updated_at)
                   VALUES(?1,1,'online','a','a')",params![id]).unwrap();
    }
    c.execute_batch("DELETE FROM online_client_listings;
        INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,created_at,updated_at)
        VALUES('desk-000','owner@example.test','hempro','a','a')").unwrap();
}

fn fixture(count: usize) -> Connection {
    let c = crate::test_support::database().unwrap();
    seed(&c, count);
    c
}

fn checks(c: &Connection, id: &str, from: i64, count: i64, reason: &str) {
    c.execute("WITH RECURSIVE series(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM series WHERE n+1<?3)
        INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,reason,router_epoch)
        SELECT ?1,?2+30*n,?4='probe_succeeded',?4,'PRIVATE_PROBE_TEXT' FROM series",
        params![id,from,count,reason]).unwrap();
}

const ID: &str = "desk-000";

#[test]
fn ten_minute_verdict_rejects_lapgap_and_inconclusive_probes() {
    let c = fixture(1);
    for n in [12, 16] {
        checks(&c, ID, START - 30, 1, GOOD);
        checks(&c, ID, START, n, BAD);
        checks(&c, ID, START + 30 * n, 1, GOOD);
        for offset in [30 * n - 1, 600, 720] {
            assert!(recent_tx(&c, START + offset).unwrap().is_empty());
        }
        c.execute("DELETE FROM installation_health_checks", [])
            .unwrap();
    }
    checks(&c, ID, START, 24, "probe_busy");
    assert!(recent_tx(&c, START + 600).unwrap().is_empty());
    checks(&c, ID, START - 1, 1, GOOD);
    checks(&c, ID, START, 25, BAD);
    assert!(recent_tx(&c, START + 599).unwrap().is_empty());
    assert!(recent_tx(&c, START + 600).unwrap().contains_key(ID));
}

#[test]
fn only_online_activated_monitored_clients_with_verified_owners() {
    for sql in [
        "UPDATE installation_notification_state SET monitoring_enabled=0",
        "UPDATE installation_notification_state SET presence_state='offline'",
        "UPDATE installation_notification_state SET presence_state='recovering'",
        "UPDATE installations SET client_activated_at=NULL",
        "UPDATE installations SET owner_verified_at=NULL",
        "UPDATE installations SET lifecycle='fenced'",
        "UPDATE users SET status='disabled'",
        "UPDATE users SET email_verified_at=NULL",
        "DELETE FROM installations",
    ] {
        let c = fixture(1);
        checks(&c, ID, START, 25, BAD);
        c.execute_batch(sql).unwrap();
        assert!(
            recent_tx(&c, START + 720).unwrap().is_empty()
                || client_tx(&c, ID, time(START + 720), None)
                    .unwrap()
                    .is_none(),
            "{sql}"
        );
    }
}

#[test]
fn recovered_heartbeat_excludes_the_offline_window_and_retention_never_invents_a_start() {
    let c = fixture(1);
    checks(&c, ID, START - 86400 + 30, 2880, BAD);
    assert_eq!(since_tx(&c, ID, START, 0).unwrap(), Some(None));
    c.execute(
        "UPDATE installation_notification_state SET last_recovered_at=?1",
        params![time(START - 600).to_rfc3339()],
    )
    .unwrap();
    assert!(recent_tx(&c, START - 1).unwrap().is_empty());
    let floor = recent_tx(&c, START).unwrap()[ID];
    assert_eq!(floor, START - 600);
    assert_eq!(
        since_tx(&c, ID, START, floor).unwrap(),
        Some(Some((START - 600) * 1000))
    );
    checks(&c, ID, START - 350, 1, GOOD);
    assert_eq!(
        since_tx(&c, ID, START, floor).unwrap(),
        Some(Some((START - 330) * 1000))
    );
}

fn maintenance(c: &Connection, now: i64) {
    c.execute("INSERT INTO market_maintenance(id,installation_id,seller,request_key,start_ms,end_ms,reason,status,created_ms,updated_ms)
        VALUES('plan','desk-000','owner','one',?1,?1+900000,'upgrade','open',?1,?1)",params![now*1000]).unwrap();
}

#[test]
fn maintenance_intentional_operations_and_operator_metrics_are_quiet() {
    let c = fixture(1);
    let at = time(START);
    maintenance(&c, START);
    assert!(client_tx(&c, ID, at, None).unwrap().is_none());
    assert!(
        client_tx(&c, ID, time(START + 900), None)
            .unwrap()
            .is_some()
    );
    c.execute_batch("DELETE FROM market_maintenance").unwrap();
    for kind in ["shutdown", "restart"] {
        c.execute("INSERT INTO installation_process_operations(id,installation_id,kind,actor_email,actor_role,status,created_at,updated_at)
          VALUES('op',?1,?2,'owner@example.test','client_owner','accepted',?3,?3)",params![ID,kind,at.to_rfc3339()]).unwrap();
        assert!(client_tx(&c, ID, at, None).unwrap().is_none());
        c.execute_batch("DELETE FROM installation_process_operations")
            .unwrap();
    }
    let mut cfg = crate::store::tests::test_config("console-owner");
    cfg.router_owner_email = Some("OWNER@Example.test".into());
    for enabled in [true, false] {
        cfg.metrics.enabled = enabled;
        assert_eq!(
            client_tx(&c, ID, at, excluded_owner(&cfg))
                .unwrap()
                .is_none(),
            enabled
        );
    }
}

#[test]
fn scan_seeks_the_installation_and_check_time() {
    let c = fixture(3);
    let plan = c
        .prepare(&format!("EXPLAIN QUERY PLAN {}", recent_sql()))
        .unwrap()
        .query_map(params![START], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<crate::db::Result<Vec<_>>>()
        .unwrap()
        .join(" ");
    assert!(
        plan.contains("idx_installation_health_checks (installation_id=? AND checked_at")
            && !plan.contains("SCAN installation_health_checks"),
        "{plan}"
    );
}

fn tick(c: &Connection, now: i64) {
    Monitor::default().tick(c, time(now), None).unwrap();
}

fn notices(c: &Connection, kind: &str) -> Vec<Value> {
    c.prepare(
        "SELECT payload_json FROM market_notification_outbox WHERE event_kind=?1 ORDER BY rowid",
    )
    .unwrap()
    .query_map(params![kind], |r| r.get::<_, String>(0))
    .unwrap()
    .map(|s| serde_json::from_str(&s.unwrap()).unwrap())
    .collect()
}

#[test]
fn unlisted_owner_waits_twelve_minutes_and_gets_one_notice_after_a_hundred_passes() {
    let c = fixture(1);
    checks(&c, ID, START, 225, BAD);
    for secs in [600, 719] {
        tick(&c, START + secs);
        assert!(notices(&c, DOWN).is_empty());
    }
    tick(&c, START + 720);
    assert_eq!(
        notices(&c, DOWN),
        [
            json!({"clients":[{"installationId":ID,"clientLabel":"hempro","sinceMs":START*1000,"market":null}]})
        ]
    );
    for minute in 1..=100 {
        tick(&c, START + 720 + 60 * minute);
    }
    assert_eq!(notices(&c, DOWN).len(), 1);
    c.execute_batch("DELETE FROM installation_health_checks")
        .unwrap();
    checks(&c, ID, START + 2 * 86400, 25, BAD);
    tick(&c, START + 2 * 86400 + 720);
    assert_eq!(notices(&c, DOWN).len(), 1);
}

#[test]
fn no_duplicate_at_retention_edge_and_no_early_notice_after_reconnecting() {
    let c = fixture(1);
    checks(&c, ID, START - 86400 + 30, 2880, BAD);
    tick(&c, START);
    assert_eq!(
        notices(&c, DOWN)[0]["clients"][0].get("sinceMs"),
        Some(&Value::Null)
    );
    c.execute(
        "DELETE FROM installation_health_checks WHERE checked_at<?1",
        params![START - 3600],
    )
    .unwrap();
    checks(&c, ID, START + 86400, 25, BAD);
    tick(&c, START + 86400 + 720);
    assert_eq!(notices(&c, DOWN).len(), 1);
    let c = fixture(1);
    checks(&c, ID, START - 900, 55, BAD);
    c.execute(
        "UPDATE installation_notification_state SET last_recovered_at=?1",
        params![time(START).to_rfc3339()],
    )
    .unwrap();
    for offset in [599, 600, 719] {
        tick(&c, START + offset);
    }
    assert!(notices(&c, DOWN).is_empty());
    tick(&c, START + 720);
    assert_eq!(notices(&c, DOWN)[0]["clients"][0]["sinceMs"], START * 1000);
}

#[test]
fn platform_outage_defers_until_only_one_of_three_is_still_down() {
    let c = fixture(3);
    for id in [ID, "desk-001"] {
        checks(&c, id, START, 26, BAD);
    }
    tick(&c, START + 720);
    assert!(notices(&c, DOWN).is_empty());
    checks(&c, "desk-001", START + 750, 1, GOOD);
    tick(&c, START + 750);
    let rows = notices(&c, DOWN);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["clients"].as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["clients"][0]["installationId"], ID);
}

#[test]
fn merge_confirmed_peers_but_never_mix_owners_or_silence_the_bell() {
    let c = fixture(13);
    c.execute_batch(
        "UPDATE installations SET owner_email='other@example.test' WHERE id='desk-012';
        INSERT INTO market_notification_preferences VALUES('owner','client_console_down',0,'a')",
    )
    .unwrap();
    for id in [ID, "desk-001", "desk-012"] {
        checks(&c, id, START, 25, BAD);
    }
    checks(&c, "desk-002", START + 120, 21, BAD);
    tick(&c, START + 720);
    let owner = feed_tx(&c, "owner", None).unwrap();
    let other = feed_tx(&c, "other", None).unwrap();
    assert_eq!((owner.unread, other.unread), (1, 1));
    assert_eq!(owner.items[0].object_kind, "client_console");
    assert_eq!(owner.items[0].object_id, ID);
    assert_eq!(
        owner.items[0].payload["clients"].as_array().unwrap().len(),
        3
    );
    assert_eq!(
        other.items[0].payload["clients"][0]["installationId"],
        "desk-012"
    );
    assert!(opted_out_tx(&c, "owner", DOWN).unwrap());
    assert!(!owner.items[0].payload.to_string().contains('@'));
}

#[test]
fn idle_monitor_only_reads_the_time_range_and_rolls_back_its_own_errors() {
    let mut c = fixture(1);
    let mut monitor = Monitor::default();
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    c.query_log = Some(log.clone());
    for m in 0..3 {
        monitor.tick(&c, time(START + m * 60), None).unwrap();
        let queries = std::mem::take(&mut *log.lock().unwrap());
        assert_eq!(queries.len(), 1);
        assert!(queries[0].contains("installation_health_checks"));
    }
    checks(&c, ID, START, 25, BAD);
    c.execute_batch(
        "CREATE TRIGGER defer_console BEFORE INSERT ON market_notification_outbox
        WHEN NEW.event_kind='client_console_down' BEGIN SELECT RAISE(ABORT,'defer'); END",
    )
    .unwrap();
    assert!(monitor.tick(&c, time(START + 720), None).is_err());
    enqueue_user_notification_tx(
        &c,
        "provider",
        "owner",
        "share_account_ok",
        "share_account",
        ID,
        "receipt",
        json!({}),
        &time(START + 720).to_rfc3339(),
    )
    .unwrap();
    assert_eq!(feed_tx(&c, "owner", None).unwrap().unread, 1);
    c.execute_batch("DROP TRIGGER defer_console").unwrap();
    monitor.tick(&c, time(START + 720), None).unwrap();
    assert_eq!(feed_tx(&c, "owner", None).unwrap().unread, 2);
}

fn queued(c: &Connection) -> Claimed {
    checks(c, ID, START, 25, BAD);
    tick(c, START + 720);
    claim_tx(c, "worker", &time(START + 720).to_rfc3339())
        .unwrap()
        .remove(0)
}

fn supersede(c: &Connection, item: &Claimed, now: i64) {
    let stamp = time(now).to_rfc3339();
    assert_eq!(
        delivery::skip_obsolete_tx(c, item, &stamp, true).unwrap(),
        Some("superseded")
    );
    finish_tx(c, item, &Ok("superseded".into()), &stamp).unwrap();
}

#[test]
fn obsolete_unread_instructions_disappear_from_both_feeds() {
    for change in [
        "success",
        "offline",
        "removed",
        "maintenance",
        "platform",
        "owner",
    ] {
        let c = fixture(3);
        let item = queued(&c);
        assert_eq!(delivery::purpose(&item), Some(DOWN));
        let now = START + 750;
        match change {
            "success" => checks(&c, ID, now, 1, GOOD),
            "offline" => c
                .execute_batch(
                    "UPDATE installation_notification_state SET presence_state='offline'",
                )
                .unwrap(),
            "removed" => c
                .execute_batch("DELETE FROM installations WHERE id='desk-000'")
                .unwrap(),
            "maintenance" => maintenance(&c, now),
            "platform" => checks(&c, "desk-001", START, 26, BAD),
            _ => c
                .execute_batch(
                    "UPDATE installations SET owner_email='other@example.test' WHERE id='desk-000'",
                )
                .unwrap(),
        }
        supersede(&c, &item, now);
        let feed = feed_tx(&c, "owner", None).unwrap();
        assert!(feed.items.is_empty() && feed.unread == 0, "{change}");
        crate::user_notifications::assert_owner_bell(&c, "owner@example.test", 0, 0);
        if change == "owner" {
            tick(&c, now);
            assert_eq!(feed_tx(&c, "other", None).unwrap().unread, 1);
        }
        if change == "offline" {
            c.execute("UPDATE installation_notification_state SET presence_state='online',last_recovered_at=?1",
                params![time(now).to_rfc3339()]).unwrap();
            checks(&c, ID, now, 25, BAD);
            tick(&c, now + 720);
            assert_eq!(notices(&c, DOWN).len(), 2);
            crate::user_notifications::assert_owner_bell(&c, "owner@example.test", 1, 1);
        }
    }
}

#[test]
fn read_before_superseded_still_counts_and_same_second_new_owner_is_independent() {
    let c = fixture(1);
    let item = queued(&c);
    c.execute_batch(
        "UPDATE market_notification_outbox SET read_at=created_at;
        UPDATE installation_notification_state SET presence_state='offline'",
    )
    .unwrap();
    supersede(&c, &item, START + 720);
    c.execute_batch("UPDATE installation_notification_state SET presence_state='online'")
        .unwrap();
    tick(&c, START + 750);
    crate::user_notifications::assert_owner_bell(&c, "owner@example.test", 1, 0);
    c.execute_batch("UPDATE installations SET owner_email='other@example.test'")
        .unwrap();
    tick(&c, START + 720);
    assert_eq!(feed_tx(&c, "other", None).unwrap().unread, 1);
}

fn list(c: &Connection, id: &str) {
    c.execute("INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,updated_at)
        VALUES(?1,'owner','owner@example.test','listed',1,1,0,?2)",params![id,START]).unwrap();
}

#[test]
fn channel_refreshes_market_removes_repaired_peers_and_rejects_a_new_incident() {
    let c = fixture(5);
    checks(&c, "desk-001", START, 25, BAD);
    let item = queued(&c);
    let live = |now| current_tx(&c, &item, &time(now).to_rfc3339(), None).unwrap();
    assert_eq!(
        live(START + 720).unwrap()["clients"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(
        current_tx(
            &c,
            &item,
            &time(START + 720).to_rfc3339(),
            Some("OWNER@example.test")
        )
        .unwrap()
        .is_none()
    );
    checks(&c, "desk-001", START + 750, 1, GOOD);
    list(&c, ID);
    let updated = live(START + 750).unwrap();
    assert_eq!(updated["clients"].as_array().unwrap().len(), 1);
    assert_eq!(updated["clients"][0]["market"], "listed");
    crate::test_support::online_lease(&c, "lease", ID, "owner", "other", &time(START).to_rfc3339());
    assert_eq!(live(START + 750).unwrap()["clients"][0]["market"], "rented");
    for sql in [
        "UPDATE online_client_leases SET buyer_id='owner'",
        "UPDATE online_client_leases SET buyer_id='other',cutoff_at=1",
        "UPDATE online_client_leases SET cutoff_at=NULL,grant_until=1",
    ] {
        c.execute_batch(sql).unwrap();
        assert_ne!(live(START + 750).unwrap()["clients"][0]["market"], "rented");
    }
    checks(&c, ID, START + 751, 1, GOOD);
    checks(&c, ID, START + 800, 25, BAD);
    assert!(live(START + 1520).is_none());
}

#[test]
fn superseded_telegram_retry_preserves_the_sent_email() {
    let c = fixture(1);
    let item = queued(&c);
    let stamp = time(START + 720).to_rfc3339();
    let attempt = |channel| {
        let envelope = json!({"consoleClients":item.payload["clients"]});
        let delivery::Prepared::Send(a) =
            delivery::prepare_tx(&c, &item, channel, DOWN, envelope, true, &stamp).unwrap()
        else {
            panic!("expected a delivery attempt")
        };
        a
    };
    delivery::finish_attempt_tx(&c, &attempt("email"), &Ok("receipt".into()), &stamp).unwrap();
    let retry_at = time(START + 840);
    let error = Err(delivery::failure("temporary", true, Some(retry_at)));
    delivery::finish_attempt_tx(&c, &attempt("telegram"), &error, &stamp).unwrap();
    finish_tx(&c, &item, &error, &stamp).unwrap();
    let retry = claim_tx(&c, "worker", &retry_at.to_rfc3339())
        .unwrap()
        .remove(0);
    checks(&c, ID, START + 810, 1, GOOD);
    supersede(&c, &retry, START + 840);
    let channels: String = c
        .query_row(
            "SELECT delivered_channels FROM market_notification_outbox WHERE id=?1",
            params![item.id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(channels.contains("email:sent") && channels.contains("superseded"));
    crate::user_notifications::assert_owner_bell(&c, "owner@example.test", 1, 1);
    checks(&c, ID, START + 840, 25, BAD);
    tick(&c, START + 1560);
    assert_eq!(notices(&c, DOWN).len(), 1);
}

#[tokio::test]
async fn mock_channels_send_only_the_remaining_machine_once() {
    use crate::notifications::tests::start_mock_resend;
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use axum::http::StatusCode;
    let (resend, emails, mail_server) =
        start_mock_resend(StatusCode::OK, r#"{"id":"accepted"}"#, None).await;
    let (telegram, chats, chat_server) = start_mock_resend(
        StatusCode::OK,
        r#"{"ok":true,"result":{"message_id":1}}"#,
        None,
    )
    .await;
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = proxy_test_config("client-console");
    config.database.path = dir.path().join("router.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.tunnel_domain = "dashboard.example.test".into();
    config.resend_from = Some("sender@example.test".into());
    config.resend_api_key = Some("test".into());
    config.telegram_bot.enabled = true;
    config.telegram_bot.bot_token = Some(telegram);
    let mut state = proxy_test_state(&config, Default::default());
    state.store.platform_email = crate::email_health::PlatformEmail::mock(&resend).into();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let item = {
        let c = state.store.conn.lock().await;
        seed(&c, 5);
        c.execute_batch("INSERT INTO user_notification_channels(user_id,channel,enabled,state,target,created_at,updated_at)
            VALUES('owner','telegram',1,'ready','42','a','a');
            UPDATE installations SET last_seen_ip='192.0.2.8'").unwrap();
        let now = Utc::now().timestamp();
        for id in [ID, "desk-001"] {
            checks(&c, id, now - 780, 27, BAD);
        }
        tick(&c, now - 60);
        checks(&c, "desk-001", now - 30, 1, GOOD);
        claim_tx(&c, "worker", &time(now).to_rfc3339())
            .unwrap()
            .remove(0)
    };
    assert_eq!(item.payload["clients"].as_array().unwrap().len(), 2);
    for _ in 0..2 {
        let result = delivery::deliver(&state, &http, &item).await.unwrap();
        assert!(result.contains("email:sent") && result.contains("telegram:sent"));
    }
    let email: Value = {
        let mail = emails.lock().await;
        assert_eq!(mail.len(), 1);
        serde_json::from_slice(&mail[0].body).unwrap()
    };
    let message: Value = {
        let chat = chats.lock().await;
        assert_eq!(chat.len(), 1);
        serde_json::from_slice(&chat[0].body).unwrap()
    };
    mail_server.abort();
    chat_server.abort();
    let path = "/?focusKind=client&focusId=desk-000&drawerKind=client&drawerId=desk-000";
    assert!(
        message["reply_markup"]["inline_keyboard"][0][0]["url"]
            .as_str()
            .unwrap()
            .ends_with(path)
    );
    assert!(email["text"].as_str().unwrap().contains(path));
    for value in [
        &email["subject"],
        &email["text"],
        &email["html"],
        &message["text"],
    ] {
        let text = value.as_str().unwrap();
        assert!(text.contains("hempro"));
        assert!(
            !text.contains("desk-001")
                && !text.contains('@')
                && !text.contains("192.0.2.8")
                && !text.contains("PRIVATE_PROBE_TEXT")
        );
    }
}

fn delivered(c: &Connection) -> Claimed {
    let item = queued(c);
    finish_tx(
        c,
        &item,
        &Ok("email:sent".into()),
        &time(START + 720).to_rfc3339(),
    )
    .unwrap();
    item
}

#[test]
fn partial_recovery_groups_only_stable_machines_then_remembers_them_across_restart() {
    let c = fixture(12);
    for id in ["desk-001", "desk-002"] {
        checks(&c, id, START, 25, BAD);
    }
    let item = delivered(&c);
    checks(&c, ID, START + 750, 1, GOOD);
    checks(&c, "desk-003", START + 750, 10, GOOD);
    tick(&c, START + 1030);
    assert!(notices(&c, BACK).is_empty());
    checks(&c, ID, START + 780, 9, GOOD);
    checks(&c, "desk-001", START + 750, 10, GOOD);
    checks(&c, "desk-002", START + 750, 10, GOOD);
    checks(&c, "desk-002", START + 1000, 1, "route_reconnecting");
    tick(&c, START + 1040);
    let rows = notices(&c, BACK);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["noticeId"], item.id);
    assert_eq!(rows[0]["clients"].as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["clients"][0]["recoveredMs"], (START + 750) * 1000);
    assert_eq!(rows[0]["clients"][1]["installationId"], "desk-001");
    checks(&c, "desk-002", START + 1050, 10, GOOD);
    tick(&c, START + 1320);
    tick(&c, START + 1380);
    let rows = notices(&c, BACK);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["clients"].as_array().unwrap().len(), 1);
    assert_eq!(rows[1]["clients"][0]["installationId"], "desk-002");
    let recovery = claim_tx(&c, "worker", &time(START + 1380).to_rfc3339())
        .unwrap()
        .remove(0);
    assert_eq!(recovery.event_kind, BACK);
    assert_eq!(delivery::purpose(&recovery), None);
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM market_notification_deliveries",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert!(
        preferences_tx(&c, "owner")
            .unwrap()
            .iter()
            .any(|p| p.event_kind == BACK && p.in_app_only && !p.mandatory)
    );
}

#[test]
fn simultaneous_recoveries_of_different_notices_share_one_bell_per_owner() {
    let c = fixture(5);
    let first = delivered(&c);
    checks(&c, "desk-001", START + 900, 25, BAD);
    tick(&c, START + 1620);
    c.execute_batch("UPDATE market_notification_outbox SET status='suppressed',delivered_channels='suppressed' WHERE status='queued'").unwrap();
    assert_eq!(notices(&c, DOWN).len(), 2);
    for id in [ID, "desk-001"] {
        checks(&c, id, START + 1650, 10, GOOD);
    }
    tick(&c, START + 1950);
    tick(&c, START + 1980);
    let rows = notices(&c, BACK);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["noticeId"], first.id);
    assert_eq!(rows[0]["clients"].as_array().unwrap().len(), 2);
    assert_ne!(rows[0]["clients"][1]["noticeId"], first.id);
}

#[test]
fn no_recovery_before_delivery_or_during_offline_or_after_transfer() {
    for change in ["queued", "offline", "transfer", "superseded"] {
        let c = fixture(1);
        if change == "queued" || change == "superseded" {
            let item = queued(&c);
            if change == "superseded" {
                finish_tx(
                    &c,
                    &item,
                    &Ok("superseded".into()),
                    &time(START + 721).to_rfc3339(),
                )
                .unwrap();
            }
        } else {
            delivered(&c);
            if change == "offline" {
                c.execute_batch(
                    "UPDATE installation_notification_state SET presence_state='offline'",
                )
                .unwrap();
            } else {
                c.execute_batch("UPDATE installations SET owner_email='other@example.test'")
                    .unwrap();
            }
        }
        checks(&c, ID, START + 750, 10, GOOD);
        let mut monitor = Monitor::default();
        monitor.tick(&c, time(START + 1040), None).unwrap();
        assert!(notices(&c, BACK).is_empty(), "{change}");
        if change == "offline" {
            c.execute("UPDATE installation_notification_state SET presence_state='online',last_recovered_at=?1",
                params![time(START+1040).to_rfc3339()]).unwrap();
            checks(&c, ID, START + 1050, 10, GOOD);
            monitor.tick(&c, time(START + 1320), None).unwrap();
            assert_eq!(notices(&c, BACK).len(), 1);
        }
    }
}

#[test]
fn six_hours_from_the_previous_notice_is_a_delay_not_a_dropped_incident() {
    for repaired in [false, true] {
        let c = fixture(1);
        delivered(&c);
        checks(&c, ID, START + 750, 10, GOOD);
        tick(&c, START + 1040);
        assert_eq!(notices(&c, BACK).len(), 1);
        let again = START + 4320;
        let due = START + 720 + 6 * 3600;
        checks(&c, ID, again, if repaired { 25 } else { 601 }, BAD);
        tick(&c, again + 720);
        if repaired {
            checks(&c, ID, again + 750, 10, GOOD);
        }
        tick(&c, due - 1);
        assert_eq!(notices(&c, DOWN).len(), 1);
        tick(&c, due);
        tick(&c, due + 30);
        let rows = notices(&c, DOWN);
        assert_eq!(rows.len(), if repaired { 1 } else { 2 });
        if !repaired {
            assert_eq!(rows[1]["clients"][0]["sinceMs"], again * 1000);
        }
        assert_eq!(notices(&c, BACK).len(), 1);
    }
}

const SITE: &str = "https://dashboard.example.test:8443";

#[test]
fn bilingual_single_console_copy_includes_the_market_state_and_only_the_drawer_link() {
    let c = fixture(1);
    let mut item = queued(&c);
    for (market, zh, en) in [
        (Value::Null, "", ""),
        (
            json!("listed"),
            "它已暂停出租，恢复后自动可租。",
            "It is not rentable for now and becomes rentable again once it recovers. ",
        ),
        (
            json!("rented"),
            "租客现在也打不开，不可用的小时不向租客收费。",
            "Your tenant cannot open it either. Unavailable hours are not charged to the tenant. ",
        ),
    ] {
        item.payload["clients"][0]["market"] = market;
        let notice = market_copy::notice(&item, SITE).unwrap();
        assert_eq!(
            notice.title,
            "Client 控制台打不开：hempro / Client console unreachable: hempro"
        );
        assert_eq!(
            notice.intro,
            format!(
                "从 2027-01-01 00:00 UTC 起，hempro 有心跳，但控制台打不开，上面的 Share 可能也用不了。{zh}请在那台机器上重启 tokenswitch-client。还不行，就检查系统时间和它的日志。\n\nThe console of hempro has not opened since 2027-01-01 00:00 UTC, although the Client still sends heartbeats. Its Shares may not work either. {en}Restart tokenswitch-client on that machine. If that does not help, check its system time and logs."
            )
        );
        assert_eq!(notice.cta, "查看这台 Client / View this Client");
        let url = format!(
            "{SITE}/?focusKind=client&focusId=desk-000&drawerKind=client&drawerId=desk-000"
        );
        assert_eq!(notice.url.as_ref(), Some(&url));
        let (subject, html, text) = render_email(&item, SITE);
        assert_eq!(subject, format!("TokenSwitch: {}", notice.title));
        assert!(html.contains("focusId=desk-000&amp;drawerKind=client"));
        for body in [text, render(&item, SITE).1] {
            assert!(body.contains(&notice.intro) && body.contains(&url));
            assert!(!body.contains('@') && !body.contains("PRIVATE_PROBE_TEXT"));
        }
    }
    item.payload["clients"][0]["sinceMs"] = Value::Null;
    assert_eq!(
        market_copy::notice(&item, SITE).unwrap().intro,
        "hempro 有心跳，但控制台已经超过 24 小时打不开，上面的 Share 可能也用不了。租客现在也打不开，不可用的小时不向租客收费。请在那台机器上重启 tokenswitch-client。还不行，就检查系统时间和它的日志。\n\nThe console of hempro has not opened for more than 24 hours, although the Client still sends heartbeats. Its Shares may not work either. Your tenant cannot open it either. Unavailable hours are not charged to the tenant. Restart tokenswitch-client on that machine. If that does not help, check its system time and logs."
    );
    item.payload["clients"][0]["installationId"] = json!("a/b&c");
    assert!(
        email::destination(&item, SITE)
            .unwrap()
            .ends_with("focusId=a%2Fb%26c&drawerKind=client&drawerId=a%2Fb%26c")
    );
}

#[test]
fn grouped_copy_counts_total_and_omitted_clients_and_keeps_the_fix() {
    let c = fixture(5);
    checks(&c, "desk-001", START, 25, BAD);
    let mut item = queued(&c);
    let clients = &mut item.payload["clients"];
    assert_eq!(clients[1]["clientLabel"], "desk-001");
    clients[0]["market"] = json!("listed");
    clients[1]["sinceMs"] = Value::Null;
    clients[1]["market"] = json!("rented");
    let notice = market_copy::notice(&item, SITE).unwrap();
    assert_eq!(
        notice.title,
        "2 台 Client 控制台打不开：hempro、desk-001 / 2 Client consoles unreachable: hempro, desk-001"
    );
    assert_eq!(
        notice.intro,
        "这些 Client 有心跳，但控制台打不开，上面的 Share 可能也用不了。\n\nhempro，从 2027-01-01 00:00 UTC 起，已暂停出租。\n\ndesk-001，超过 24 小时，有租客。\n\n请在每台机器上重启 tokenswitch-client。还不行，就检查系统时间和它的日志。\n\nThese Clients still send heartbeats, but their consoles do not open. Their Shares may not work either.\n\nhempro since 2027-01-01 00:00 UTC. Rentals paused.\n\ndesk-001 for more than 24 hours. Has a tenant.\n\nRestart tokenswitch-client on each machine. If that does not help, check its system time and logs."
    );
    assert_eq!(notice.cta, "查看我的 Client / View my Clients");
    assert_eq!(notice.url.unwrap(), format!("{SITE}/?tab=mine&view=client"));
    for n in 3..=12 {
        item.payload["clients"]
            .as_array_mut()
            .unwrap()
            .push(json!({"clientLabel":format!("node-{n}"),"sinceMs":START*1000,"market":null}));
        let notice = market_copy::notice(&item, SITE).unwrap();
        assert_eq!(
            notice.title,
            format!(
                "{n} 台 Client 控制台打不开：hempro、desk-001 等 / {n} Client consoles unreachable: hempro, desk-001 and more"
            )
        );
        if n == 11 {
            assert!(notice.intro.contains("1 more Client is not listed."));
        }
        if n == 12 {
            assert!(
                notice.intro.contains("另有 2 台 Client 没有列出。")
                    && notice.intro.contains("2 more Clients are not listed.")
            );
            assert!(notice.intro.contains("node-10") && !notice.intro.contains("node-11"));
        }
    }
    for value in item.payload["clients"].as_array_mut().unwrap() {
        value["clientLabel"] = json!("x".repeat(63));
    }
    let text = render(&item, SITE).1;
    assert!(
        text.encode_utf16().count() <= 4096
            && text.contains("在每台机器上")
            && text.contains("on each machine")
    );
    assert!(text.contains("/?tab=mine&view=client"));
}

#[test]
fn no_subdomain_uses_eight_characters_and_private_values_never_become_labels() {
    let c = fixture(1);
    for bad in ["private@example.test", "192.0.2.1", "line\nbreak"] {
        assert!(client_tx(&c, bad, time(START), None).unwrap().is_none());
    }
    crate::test_support::online_listing(&c, "abcdefgh-1234", "owner", "owner@example.test");
    c.execute_batch("INSERT INTO installation_notification_state(installation_id,monitoring_enabled,presence_state,created_at,updated_at)
          VALUES('abcdefgh-1234',1,'online','a','a')").unwrap();
    let (_, client) = client_tx(&c, "abcdefgh-1234", time(START), None)
        .unwrap()
        .unwrap();
    assert_eq!(client["clientLabel"], "abcdefgh");
    let mut item = queued(&c);
    for bad in ["private@example.test", "192.0.2.1", "line\nbreak"] {
        item.payload["clients"][0]["clientLabel"] = json!(bad);
        assert!(market_copy::notice(&item, SITE).is_none());
    }
}

#[test]
fn closed_outage_is_idle_after_restart_and_cannot_be_retried_once_successes_are_pruned() {
    let mut c = fixture(1);
    let old = delivered(&c);
    checks(&c, ID, START + 750, 10, GOOD);
    tick(&c, START + 1040);
    assert_eq!(notices(&c, BACK).len(), 1);
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    c.query_log = Some(log.clone());
    tick(&c, START + 1100);
    assert_eq!(log.lock().unwrap().len(), 1);
    c.query_log = None;
    c.execute_batch("DELETE FROM installation_health_checks")
        .unwrap();
    checks(&c, ID, START + 86400 + 1200, 25, BAD);
    let now = START + 86400 + 1920;
    tick(&c, now);
    assert_eq!(notices(&c, DOWN).len(), 2);
    assert!(!notice_current_tx(&c, &old, &time(now).to_rfc3339()).unwrap());
}

#[test]
fn a_console_that_reconnects_needs_success_after_coming_back_online() {
    let c = fixture(1);
    delivered(&c);
    checks(&c, ID, START + 750, 10, GOOD);
    c.execute(
        "UPDATE installation_notification_state SET last_recovered_at=?1",
        params![time(START + 1030).to_rfc3339()],
    )
    .unwrap();
    tick(&c, START + 1040);
    assert!(notices(&c, BACK).is_empty());
    checks(&c, ID, START + 1050, 5, GOOD);
    tick(&c, START + 1170);
    assert_eq!(
        notices(&c, BACK)[0]["clients"][0]["recoveredMs"],
        (START + 1050) * 1000
    );
}

#[test]
fn invalid_old_json_does_not_block_current_console_notices() {
    let c = fixture(1);
    enqueue_user_notification_tx(
        &c,
        "provider",
        "owner",
        DOWN,
        "client_console",
        "bad",
        "bad",
        json!({}),
        &time(START).to_rfc3339(),
    )
    .unwrap();
    c.execute_batch("UPDATE market_notification_outbox SET payload_json='broken'")
        .unwrap();
    checks(&c, ID, START, 25, BAD);
    tick(&c, START + 720);
    let count: i64 = c
        .query_row(
            "SELECT count(*) FROM market_notification_outbox WHERE object_id=?1",
            params![ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn looking_at_the_bell_after_recovery_does_not_count_as_reading_a_queued_failure() {
    let c = fixture(1);
    let _item = queued(&c);
    checks(&c, ID, START + 750, 10, GOOD);
    crate::user_notifications::assert_owner_bell(&c, "owner@example.test", 1, 1);
    tick(&c, START + 1040);
    assert!(notices(&c, BACK).is_empty());
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM market_notification_outbox WHERE read_at IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}
