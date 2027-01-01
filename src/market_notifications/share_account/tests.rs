use super::*;

const START: i64 = 1_798_761_600; // 2027-01-01 00:00 UTC
const AUTH: &str = "provider_auth";

fn fixture() -> Connection {
    let c = crate::test_support::database().unwrap();
    seed(&c);
    c
}

fn seed(c: &Connection) {
    c.execute_batch("INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES('owner','owner@example.test','a','a','a'),('guest','guest@example.test','a','a','a');
        INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,owner_email)
        VALUES('desk','desk','linux','1','a','2027-01-01T00:00:00Z','fixture','owner@example.test');
        INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,created_at,updated_at)
        VALUES('desk','owner@example.test','hempro','a','a');").unwrap();
    add_share(c, "alpha", "a");
}

fn add_share(c: &Connection, id: &str, provider: &str) {
    c.execute(
        "INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,
            shared_with_emails_json,app_type,provider_id,enabled_claude,bindings_json,
            token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
        VALUES(?1,?1,'desk',?1,'owner@example.test','[\"guest@example.test\"]','claude',?2,1,
               json_object('claude',?2),0,0,0,'active','a','2030-01-01T00:00:00Z','a')",
        params![id, provider],
    )
    .unwrap();
    c.execute(
        "INSERT INTO share_bindings(share_id,app_type,provider_id) VALUES(?1,'claude',?2)",
        params![id, provider],
    )
    .unwrap();
}

fn request(c: &Connection, id: &str, at: i64, health: bool) {
    c.execute("INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
        app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,
        cache_creation_tokens,is_streaming,is_health_check,created_at)
        SELECT ?1||?2,installation_id,share_id,share_name,provider_id,'private@example.test',
            'claude','model','model',401,1,0,0,0,0,0,?3,?2 FROM shares WHERE share_id=?1",params![id,at,health]).unwrap();
}

fn slot(c: &Connection, id: &str, at: i64, why: &str) {
    let (status, outcome) = match why {
        "probe_succeeded" | "request_verified" => ("success", "success"),
        "pending" => ("pending", "pending"),
        _ => ("failed", "failure"),
    };
    c.execute("INSERT OR REPLACE INTO share_model_health_slots(share_id,slot_start,claim_token,claimed_at,app_type,
        api_type,requested_model,status,provider_id,provider_name,error_message,checked_at,source,updated_at,
        outcome,reason_code,superseded_observation_id)
        SELECT ?1,?2-?2%1800,'test',?2,'claude','anthropic','model',?3,provider_id,'Claude 主号',
               'PRIVATE_UPSTREAM_TEXT',iif(?3='pending',NULL,?2),'test',?2,?4,?5,
               iif(?5='request_verified','old-failure',NULL) FROM shares WHERE share_id=?1",
        params![id,at,status,outcome,why]).unwrap();
}

fn broken(c: &Connection, id: &str, start: i64) {
    slot(c, id, start, AUTH);
    slot(c, id, start + 1800, "provider_missing_credential");
}

#[test]
fn only_raw_login_failures_in_two_distinct_finished_slots_count() {
    let c = fixture();
    add_share(&c, "beta", "a");
    request(&c, "beta", START, false);
    let check = |now| failure_tx(&c, "owner", "desk", "a", now).unwrap();
    slot(&c, "alpha", START + 30, AUTH);
    slot(&c, "beta", START + 31, AUTH);
    assert!(check(START + 2400).is_none());
    for why in [
        "pending",
        "provider_model_not_found",
        "provider_protocol_rejected",
        "quota_blocked",
        "zen_free_usage_limit",
        "upstream_rate_limited",
        "upstream_network",
        "upstream_timeout",
        "upstream_failure",
    ] {
        slot(&c, "alpha", START + 1800, why);
        assert!(check(START + 2400).is_none(), "{why}");
    }
    slot(&c, "beta", START + 3600, "provider_invalid_config");
    tick(&c, START + 4199);
    assert!(notices(&c, FAILED).is_empty());
    let failure = check(START + 4200).unwrap();
    assert_eq!(failure.account.since_ms, (START + 30) * 1000);
    assert_eq!(failure.confirmed, START + 3600);
    assert_eq!(failure.account.shares.len(), 2);
    assert!(check(START + 9001).is_none());
    for success in ["probe_succeeded", "request_verified"] {
        slot(&c, "alpha", START + 1860, success);
        assert!(check(START + 4200).is_none());
    }
    slot(&c, "alpha", START + 1860, "upstream_rate_limited");
    slot(&c, "beta", START + 3660, "request_verified");
    assert!(check(START + 4300).is_none());
    assert!(recent_tx(&c, START + 5 * 3600).unwrap().is_empty());
}

#[test]
fn only_active_current_bindings_with_use_or_an_active_listing_qualify() {
    let c = fixture();
    broken(&c, "alpha", START);
    let eligible = || {
        failure_tx(&c, "owner", "desk", "a", START + 2400)
            .unwrap()
            .is_some()
    };
    request(&c, "alpha", START - 14 * 86400, false);
    request(&c, "alpha", START, true);
    assert!(!eligible());
    c.execute_batch("INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
        app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
        VALUES('daily','alpha','desk','owner','owner@example.test','claude','api',10,5,10,'active',1,1)").unwrap();
    assert!(eligible());
    c.execute_batch("UPDATE share_daily_offers SET status='paused'")
        .unwrap();
    assert!(!eligible());
    c.execute_batch("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms)
        VALUES('op','alpha','desk','owner@example.test','owner','market','alpha','{}',1,1)").unwrap();
    assert!(eligible());
    c.execute_batch("UPDATE token_market_listings SET retired_ms=2")
        .unwrap();
    assert!(!eligible());
    request(&c, "alpha", START + 2400 - 14 * 86400, false);
    assert!(eligible());
    assert!(
        failure_tx(&c, "guest", "desk", "a", START + 2400)
            .unwrap()
            .is_none()
    );
    c.execute_batch("UPDATE share_bindings SET provider_id='b'; UPDATE shares SET provider_id='b',bindings_json='{\"claude\":\"b\"}'").unwrap();
    assert!(!eligible());
    assert!(
        failure_tx(&c, "owner", "desk", "b", START + 2400)
            .unwrap()
            .is_none()
    );
}

fn time(at: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(at, 0).unwrap()
}

fn heartbeat(c: &Connection, at: i64) {
    c.execute(
        "UPDATE installations SET last_seen_at=?1",
        params![time(at).to_rfc3339()],
    )
    .unwrap();
}

fn tick(c: &Connection, at: i64) {
    heartbeat(c, at);
    Monitor::default().tick(c, time(at)).unwrap();
}

fn notices(c: &Connection, kind: &str) -> Vec<Value> {
    c.prepare("SELECT payload_json FROM market_notification_outbox WHERE event_kind=?1 ORDER BY created_at").unwrap()
        .query_map(params![kind],|r| r.get::<_,String>(0)).unwrap()
        .map(|x|serde_json::from_str(&x.unwrap()).unwrap()).collect()
}

#[test]
fn one_notice_per_incident_across_restarts_and_health_retention() {
    let c = fixture();
    request(&c, "alpha", START, false);
    slot(&c, "alpha", START, AUTH);
    tick(&c, START + 2400);
    assert!(notices(&c, FAILED).is_empty());
    slot(&c, "alpha", START + 1800, AUTH);
    tick(&c, START + 2399);
    assert!(notices(&c, FAILED).is_empty());
    tick(&c, START + 2400);
    assert_eq!(notices(&c, FAILED).len(), 1);
    for minute in 1..=100 {
        tick(&c, START + 2400 + minute * 60);
    }
    c.execute_batch("DELETE FROM share_model_health_slots")
        .unwrap();
    broken(&c, "alpha", START + 86400);
    tick(&c, START + 86400 + 2400);
    assert_eq!(notices(&c, FAILED).len(), 1);
    let (key, user): (String, String) = c
        .query_row(
            "SELECT dedupe_key,recipient_user_id FROM market_notification_outbox",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(key, format!("share_account:desk:owner:a:{}", START + 2400));
    assert_eq!(user, "owner");
}

#[test]
fn group_by_client_keep_every_id_for_dedup_and_filter_other_seller_notices() {
    for (kind, reason, skip) in [
        ("token_listing_stopped", "account_refused", true),
        ("token_listing_stopped", "provider_unavailable", true),
        ("token_listing_stopped", "reconfirm", false),
        ("share_daily_down", "single", true),
        ("share_daily_down", "group", true),
    ] {
        let c = fixture();
        for id in ["beta", "gamma"] {
            add_share(&c, id, "a");
        }
        broken(&c, "alpha", START);
        request(&c, "beta", START, false);
        for n in 1..12 {
            let name = format!("p{n:02}");
            add_share(&c, &name, &name);
            broken(&c, &name, START);
            request(&c, &name, START, false);
        }
        let payload = match reason {
            "single" => json!({"role":"provider","shareId":"gamma"}),
            "group" => json!({"role":"provider","items":[{"shareId":"x"},{"shareId":"gamma"}]}),
            _ => json!({"reason":reason}),
        };
        enqueue_user_notification_tx(
            &c,
            "provider",
            "owner",
            kind,
            "test",
            if reason == "group" { "x" } else { "gamma" },
            "market",
            payload,
            &time(START + 1200).to_rfc3339(),
        )
        .unwrap();
        tick(&c, START + 2400);
        tick(&c, START + 2460);
        let failed = notices(&c, FAILED);
        assert_eq!(failed.len(), 1);
        let accounts = failed[0]["accounts"].as_array().unwrap();
        assert_eq!(accounts.len(), if skip { 11 } else { 12 });
        assert_eq!(accounts.iter().any(|a| a["providerId"] == "a"), !skip);
        if !skip {
            assert_eq!(accounts[0]["shares"].as_array().unwrap().len(), 3);
        }
    }
}

#[test]
fn old_or_other_recipient_market_notices_do_not_mute_the_owner() {
    let c = fixture();
    broken(&c, "alpha", START);
    request(&c, "alpha", START, false);
    for (user, at) in [("owner", START - 1), ("guest", START + 100)] {
        enqueue_user_notification_tx(
            &c,
            "provider",
            user,
            "token_listing_stopped",
            "token_listing",
            "alpha",
            user,
            json!({"reason":"account_refused"}),
            &time(at).to_rfc3339(),
        )
        .unwrap();
    }
    tick(&c, START + 2400);
    assert_eq!(notices(&c, FAILED).len(), 1);
}

#[test]
fn recurrence_waits_six_hours_unless_repaired_in_the_meantime() {
    for repaired in [false, true] {
        let c = fixture();
        request(&c, "alpha", START, false);
        broken(&c, "alpha", START);
        tick(&c, START + 2400);
        slot(&c, "alpha", START + 3600, "request_verified");
        broken(&c, "alpha", START + 7200);
        tick(&c, START + 9600);
        slot(
            &c,
            "alpha",
            START + 21600,
            if repaired { "probe_succeeded" } else { AUTH },
        );
        tick(&c, START + 23999);
        assert_eq!(notices(&c, FAILED).len(), 1);
        tick(&c, START + 24000);
        let failed = notices(&c, FAILED);
        assert_eq!(failed.len(), if repaired { 1 } else { 2 });
        if !repaired {
            assert_eq!(failed[1]["accounts"][0]["sinceMs"], (START + 7200) * 1000);
        }
    }
}

// account-login-incidents.txt, UTC in December 2026. Only Share names are fictional.
#[test]
fn replay_three_recorded_incidents_with_their_original_check_times_and_reasons() {
    let c = fixture();
    add_share(&c, "cedar", "b");
    let mut count = 0;
    for (day, id, first, last, why, before, after) in [
        (
            18,
            "alpha",
            "08:20",
            "15:50",
            "provider_invalid_config",
            vec![("07:20", "probe_succeeded"), ("07:50", "probe_succeeded")],
            vec![
                ("16:22", "request_verified"),
                ("16:30", "request_verified"),
                ("17:20", "upstream_rate_limited"),
            ],
        ),
        (
            23,
            "alpha",
            "13:50",
            "15:50",
            "provider_invalid_config",
            vec![("13:20", "probe_succeeded")],
            vec![("16:20", "probe_succeeded"), ("16:50", "probe_succeeded")],
        ),
        (
            31,
            "cedar",
            "03:50",
            "06:50",
            "provider_auth",
            vec![("03:00", "request_verified")],
            vec![("07:14", "request_verified"), ("07:50", "probe_succeeded")],
        ),
    ] {
        let at = |hm: &str| {
            DateTime::parse_from_rfc3339(&format!("2026-12-{day}T{hm}:00Z"))
                .unwrap()
                .timestamp()
        };
        request(&c, id, at(first) - 86400, false);
        for (hm, why) in before {
            slot(&c, id, at(hm), why);
        }
        for ts in (at(first)..=at(last)).step_by(1800) {
            slot(&c, id, ts, why);
            tick(&c, ts + 600);
            assert_eq!(
                notices(&c, FAILED).len(),
                count + usize::from(ts > at(first))
            );
        }
        for (hm, why) in after {
            slot(&c, id, at(hm), why);
            tick(&c, at(hm));
        }
        let failed = notices(&c, FAILED);
        assert_eq!(failed[count]["accounts"][0]["sinceMs"], at(first) * 1000);
        count += 1;
        assert_eq!(failed.len(), count);
    }
}

// deliver() rechecks against the wall clock. Pick two complete slot starts
// with at least ten minutes between the second failure and enqueue.
fn delivery_start(enqueued: i64) -> i64 {
    (enqueued - 1800 - 600).div_euclid(1800) * 1800
}

#[tokio::test]
async fn failed_scan_rolls_back_independently_of_other_notices() {
    let (resend, emails, server) = crate::notifications::tests::start_mock_resend(
        axum::http::StatusCode::OK,
        r#"{"id":"accepted"}"#,
        None,
    )
    .await;
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = crate::proxy::tests::proxy_test_config("account-scan-error");
    config.database.path = dir.path().join("router.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.resend_from = Some("sender@example.test".into());
    config.resend_api_key = Some("test".into());
    let mut state = crate::proxy::tests::proxy_test_state(&config, Default::default());
    state.store.platform_email = crate::email_health::PlatformEmail::mock(&resend).into();
    let at = Utc::now();
    let start = delivery_start(at.timestamp());
    let stamp = at.to_rfc3339();
    let item = {
        let c = state.store.conn.lock().await;
        seed(&c);
        heartbeat(&c, at.timestamp());
        request(&c, "alpha", start, false);
        broken(&c, "alpha", start);
        c.execute_batch(
            "CREATE TRIGGER block_notice BEFORE INSERT ON market_notification_outbox
        WHEN NEW.event_kind='share_account_failed' BEGIN SELECT raise(ABORT,'fixture'); END",
        )
        .unwrap();
        enqueue_user_notification_tx(
            &c,
            "buyer",
            "owner",
            "wallet_transfer_sent",
            "transfer",
            "other",
            "other",
            json!({"amountMinor":100}),
            &stamp,
        )
        .unwrap();
        assert!(Monitor::default().tick(&c, at).is_err());
        assert!(notices(&c, FAILED).is_empty());
        claim_tx(&c, "test", &stamp).unwrap().remove(0)
    };
    assert_eq!(item.event_kind, "wallet_transfer_sent");
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let result = delivery::deliver(&state, &http, &item).await;
    assert_eq!(emails.lock().await.len(), 1);
    server.abort();
    let c = state.store.conn.lock().await;
    finish_tx(&c, &item, &result, &stamp).unwrap();
    assert_eq!(
        c.query_row("SELECT status FROM market_notification_outbox", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "sent"
    );
}

fn queued(c: &Connection) -> Claimed {
    request(c, "alpha", START, false);
    broken(c, "alpha", START);
    tick(c, START + 2400);
    claim_tx(c, "worker", &time(START + 2400).to_rfc3339())
        .unwrap()
        .remove(0)
}

fn supersede(c: &Connection, item: &Claimed, at: i64) {
    let stamp = time(at).to_rfc3339();
    let status = delivery::skip_obsolete_tx(c, item, &stamp, true).unwrap();
    assert_eq!(status, Some("superseded"));
    finish_tx(c, item, &Ok(status.unwrap().into()), &stamp).unwrap();
}

fn supersede_while_offline(c: &Connection, item: &Claimed, at: i64) {
    c.execute_batch(
        "INSERT INTO installation_notification_state(installation_id,presence_state,created_at,updated_at)
         VALUES('desk','offline','a','a')",
    )
    .unwrap();
    supersede(c, item, at);
    c.execute_batch("UPDATE installation_notification_state SET presence_state='online'")
        .unwrap();
}

#[test]
fn unseen_failure_superseded_while_offline_is_requeued_once_on_return() {
    let c = fixture();
    let original = queued(&c);
    supersede_while_offline(&c, &original, START + 2460);
    crate::user_notifications::assert_owner_bell(&c, "owner@example.test", 0, 0);

    let back = START + 2700;
    tick(&c, back);
    let stamp = time(back).to_rfc3339();
    let replacement = claim_tx(&c, "worker", &stamp).unwrap().remove(0);
    assert_ne!(replacement.id, original.id);
    assert_eq!(
        replacement.payload["accounts"],
        original.payload["accounts"]
    );
    assert!(notice_current_tx(&c, &replacement, &stamp).unwrap());
    finish_tx(&c, &replacement, &Ok("email:sent".into()), &stamp).unwrap();
    for minute in 1..=100 {
        let now = back + minute * 60;
        if now % 1800 == 0 {
            slot(&c, "alpha", now, AUTH);
        }
        tick(&c, now);
    }
    assert_eq!(notices(&c, FAILED).len(), 2);
    let feed = feed_tx(&c, "owner", None).unwrap();
    assert_eq!((feed.items.len(), feed.unread), (1, 1));
    assert_eq!(feed.items[0].id, replacement.id);
    crate::user_notifications::assert_owner_bell(&c, "owner@example.test", 1, 1);
}

#[test]
fn read_failure_superseded_while_offline_is_not_requeued() {
    let c = fixture();
    let item = queued(&c);
    c.execute(
        "UPDATE market_notification_outbox SET read_at=?1 WHERE id=?2",
        params![time(START + 2430).to_rfc3339(), item.id],
    )
    .unwrap();
    supersede_while_offline(&c, &item, START + 2460);
    tick(&c, START + 2700);
    assert_eq!(notices(&c, FAILED).len(), 1);
    crate::user_notifications::assert_owner_bell(&c, "owner@example.test", 1, 0);
}

#[test]
fn superseded_telegram_retry_after_email_success_does_not_repeat_the_failure() {
    let c = fixture();
    let item = queued(&c);
    let stamp = time(START + 2400).to_rfc3339();
    let attempt = |channel| {
        let envelope = json!({"accountShares":item.payload});
        let delivery::Prepared::Send(a) =
            delivery::prepare_tx(&c, &item, channel, FAILED, envelope, true, &stamp).unwrap()
        else {
            panic!("expected a {channel} attempt");
        };
        a
    };
    let sent = Ok("message-1".into());
    assert!(delivery::finish_attempt_tx(&c, &attempt("email"), &sent, &stamp).unwrap());
    let retry_at = time(START + 2520);
    let pending = Err(delivery::failure("temporary", true, Some(retry_at)));
    assert!(delivery::finish_attempt_tx(&c, &attempt("telegram"), &pending, &stamp).unwrap());
    finish_tx(&c, &item, &pending, &stamp).unwrap();
    let retry = claim_tx(&c, "worker", &retry_at.to_rfc3339())
        .unwrap()
        .remove(0);
    assert_eq!(retry.id, item.id);
    supersede_while_offline(&c, &retry, retry_at.timestamp());
    let channels: String = c
        .query_row(
            "SELECT delivered_channels FROM market_notification_outbox WHERE id=?1",
            params![item.id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(channels.contains("superseded") && channels.contains("email:sent"));
    tick(&c, START + 2700);
    assert_eq!(notices(&c, FAILED).len(), 1);
    crate::user_notifications::assert_owner_bell(&c, "owner@example.test", 1, 1);
    slot(&c, "alpha", START + 3600, "request_verified");
    tick(&c, START + 3600);
    assert_eq!(notices(&c, OK).len(), 1);
}

#[test]
fn same_failure_can_notify_the_new_owner_even_in_the_same_second() {
    let c = fixture();
    let original = queued(&c);
    c.execute_batch("UPDATE shares SET owner_email='guest@example.test'")
        .unwrap();
    let now = START + 2400;
    supersede(&c, &original, now);
    tick(&c, now);
    tick(&c, now + 60);
    let stamp = time(now + 60).to_rfc3339();
    let item = claim_tx(&c, "worker", &stamp).unwrap().remove(0);
    assert_eq!(item.recipient_user_id, "guest");
    assert!(notice_current_tx(&c, &item, &stamp).unwrap());
    assert_eq!(notices(&c, FAILED).len(), 2);
    assert!(feed_tx(&c, "owner", None).unwrap().items.is_empty());
    let feed = feed_tx(&c, "guest", None).unwrap();
    assert_eq!((feed.items.len(), feed.unread), (1, 1));
    assert_eq!(feed.items[0].id, item.id);
}

#[test]
fn delivery_rechecks_partial_repair_and_does_not_reuse_a_new_incident() {
    let c = fixture();
    add_share(&c, "beta", "b");
    request(&c, "beta", START, false);
    broken(&c, "beta", START);
    let item = queued(&c);
    assert_eq!(delivery::purpose(&item), Some(FAILED));
    assert_eq!(item.payload["accounts"].as_array().unwrap().len(), 2);
    slot(&c, "alpha", START + 2500, "request_verified");
    let at = time(START + 2600).to_rfc3339();
    let live = current_tx(&c, &item, &at).unwrap().unwrap();
    assert_eq!(live["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(live["accounts"][0]["providerId"], "b");
    assert!(notice_current_tx(&c, &item, &at).unwrap());
    slot(&c, "beta", START + 2550, "request_verified");
    assert_eq!(
        delivery::skip_obsolete_tx(&c, &item, &at, true).unwrap(),
        Some("superseded")
    );
    broken(&c, "alpha", START + 3600);
    c.execute(
        "UPDATE installations SET last_seen_at=?1",
        params![time(START + 6000).to_rfc3339()],
    )
    .unwrap();
    assert!(!notice_current_tx(&c, &item, &time(START + 6000).to_rfc3339()).unwrap());
}

#[test]
fn obsolete_target_or_new_market_notice_cancels_queued_instructions() {
    for change in [
        "UPDATE shares SET owner_email='guest@example.test'",
        "UPDATE users SET status='disabled' WHERE id='owner'",
        "UPDATE users SET email_verified_at=NULL WHERE id='owner'",
        "UPDATE shares SET share_status='disabled'",
        "UPDATE shares SET enabled_claude=0",
        "DELETE FROM shares",
        "UPDATE share_bindings SET provider_id='other'",
        "UPDATE installations SET last_seen_at='2026-12-31T20:00:00Z'",
        "INSERT INTO installation_notification_state(installation_id,presence_state,created_at,updated_at)
           VALUES('desk','offline','a','a')",
    ] {
        let c = fixture();
        let item=queued(&c);
        c.execute_batch(change).unwrap();
        assert!(!notice_current_tx(&c,&item,&time(START+2450).to_rfc3339()).unwrap(),"{change}");
    }
    let c = fixture();
    let item = queued(&c);
    let at = time(START + 2450).to_rfc3339();
    enqueue_user_notification_tx(
        &c,
        "provider",
        "owner",
        "share_daily_down",
        "share_daily",
        "alpha",
        "other",
        json!({"shareId":"alpha","role":"provider"}),
        &at,
    )
    .unwrap();
    assert!(!notice_current_tx(&c, &item, &at).unwrap());
}

#[test]
fn disabling_external_delivery_keeps_the_bell() {
    let c = fixture();
    c.execute(
        "INSERT INTO market_notification_preferences(user_id,event_kind,enabled,updated_at)
        VALUES('owner',?1,0,'a')",
        params![FAILED],
    )
    .unwrap();
    let item = queued(&c);
    assert!(recipient_tx(&c, &item).unwrap().opted_out);
    assert_eq!(feed_tx(&c, "owner", None).unwrap().unread, 1);
    assert_eq!(feed_tx(&c, "guest", None).unwrap().unread, 0);
}

#[tokio::test]
async fn email_and_telegram_each_omit_repaired_accounts_and_send_only_once() {
    use crate::notifications::tests::start_mock_resend;
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use axum::http::StatusCode;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let (resend, emails, mail_server) =
        start_mock_resend(StatusCode::OK, r#"{"id":"accepted"}"#, None).await;
    let (telegram, chats, chat_server) = start_mock_resend(
        StatusCode::OK,
        r#"{"ok":true,"result":{"message_id":1}}"#,
        None,
    )
    .await;
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = proxy_test_config("share-account");
    config.database.path = dir.path().join("router.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.tunnel_domain = "dashboard.example.test".into();
    config.resend_from = Some("sender@example.test".into());
    config.resend_api_key = Some("test".into());
    config.telegram_bot.enabled = true;
    config.telegram_bot.bot_token = Some(telegram);
    let mut state = proxy_test_state(&config, Default::default());
    state.store.platform_email = crate::email_health::PlatformEmail::mock(&resend).into();
    let item = {
        let c = state.store.conn.lock().await;
        seed(&c);
        c.execute_batch(
            "INSERT INTO user_notification_channels(user_id,channel,enabled,state,target,created_at,updated_at)
             VALUES('owner','telegram',1,'ready','42','a','a')",
        )
        .unwrap();
        let now = Utc::now().timestamp();
        let start = delivery_start(now - 60);
        add_share(&c, "birch", "b");
        for id in ["alpha", "birch"] {
            request(&c, id, start, false);
            broken(&c, id, start);
        }
        tick(&c, now - 60);
        slot(&c, "alpha", now - 30, "request_verified");
        claim_tx(&c, "worker", &time(now).to_rfc3339())
            .unwrap()
            .remove(0)
    };
    assert_eq!(item.payload["accounts"].as_array().unwrap().len(), 2);
    for _ in 0..2 {
        let result = delivery::deliver(&state, &http, &item).await.unwrap();
        assert!(result.contains("email:sent") && result.contains("telegram:sent"));
    }
    let mail = emails.lock().await;
    let chat = chats.lock().await;
    assert_eq!((mail.len(), chat.len()), (1, 1));
    let email: Value = serde_json::from_slice(&mail[0].body).unwrap();
    let message: Value = serde_json::from_slice(&chat[0].body).unwrap();
    let destination = &message["reply_markup"]["inline_keyboard"][0][0]["url"];
    assert!(
        destination
            .as_str()
            .is_some_and(|url| url.contains("hempro.dashboard.example.test"))
    );
    for body in [&email["text"], &email["html"], &message["text"]] {
        let body = body.as_str().unwrap();
        assert!(body.contains("birch") && body.contains("重新登录") && body.contains("sign in"));
        assert!(
            !body.contains("alpha")
                && !body.contains('@')
                && !body.contains("PRIVATE_UPSTREAM_TEXT")
        );
    }
    mail_server.abort();
    chat_server.abort();
}

#[test]
fn a_group_recovers_once_after_all_remaining_accounts_succeed_even_after_restart() {
    let c = fixture();
    for id in ["beta", "gamma"] {
        add_share(&c, id, id);
        request(&c, id, START, false);
        broken(&c, id, START);
    }
    let item = queued(&c);
    finish_tx(
        &c,
        &item,
        &Ok("email:sent".into()),
        &time(START + 2410).to_rfc3339(),
    )
    .unwrap();
    slot(&c, "alpha", START + 3600, "request_verified");
    tick(&c, START + 3600);
    assert!(notices(&c, OK).is_empty());
    c.execute(
        "UPDATE share_bindings SET provider_id='b' WHERE share_id='gamma'",
        [],
    )
    .unwrap();
    tick(&c, START + 18000);
    assert!(notices(&c, OK).is_empty());
    slot(&c, "beta", START + 21600, "probe_succeeded");
    tick(&c, START + 21600);
    tick(&c, START + 21660);
    let restored = notices(&c, OK);
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0]["accounts"].as_array().unwrap().len(), 2);
    let recovery = claim_tx(&c, "worker", &time(START + 21660).to_rfc3339())
        .unwrap()
        .remove(0);
    assert_eq!(recovery.event_kind, OK);
    assert_eq!(
        recovery.payload["notificationEventKey"],
        format!("share_account_ok:{}", item.id)
    );
    assert_eq!(delivery::purpose(&recovery), None);
    assert!(
        preferences_tx(&c, "owner")
            .unwrap()
            .iter()
            .any(|k| k.event_kind == OK && k.in_app_only)
    );
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM market_notification_deliveries WHERE event_id=?1",
            params![recovery.id],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn no_recovery_without_a_visible_failure_or_a_current_owner() {
    let c = fixture();
    request(&c, "alpha", START, false);
    slot(&c, "alpha", START, AUTH);
    slot(&c, "alpha", START + 1800, "request_verified");
    tick(&c, START + 2400);
    assert!(notices(&c, OK).is_empty());
    for change in [
        "UPDATE shares SET owner_email='guest@example.test'",
        "DELETE FROM shares",
        "UPDATE share_bindings SET provider_id='other'",
        "UPDATE market_notification_outbox SET delivered_channels='superseded',status='suppressed'",
    ] {
        let c = fixture();
        let item = queued(&c);
        finish_tx(
            &c,
            &item,
            &Ok("suppressed".into()),
            &time(START + 2401).to_rfc3339(),
        )
        .unwrap();
        slot(&c, "alpha", START + 3600, "probe_succeeded");
        c.execute_batch(change).unwrap();
        tick(&c, START + 3600);
        assert!(notices(&c, OK).is_empty());
    }
}

#[test]
fn external_opt_out_does_not_silence_the_recovery_bell() {
    let c = fixture();
    let item = queued(&c);
    finish_tx(
        &c,
        &item,
        &Ok("suppressed".into()),
        &time(START + 2401).to_rfc3339(),
    )
    .unwrap();
    slot(&c, "alpha", START + 3600, "request_verified");
    tick(&c, START + 3600);
    tick(&c, START + 3660);
    assert_eq!(notices(&c, OK).len(), 1);
    assert_eq!(feed_tx(&c, "owner", None).unwrap().unread, 2);
}

const SITE: &str = "https://dashboard.example.test:8443";

#[test]
fn single_copy_uses_actual_check_time_direct_client_and_encoded_share_fallback() {
    let c = fixture();
    let mut item = queued(&c);
    item.payload["accounts"][0]["shares"][0]["id"] = json!("x/y&z");
    let (subject, html, text) = render_email(&item, SITE);
    assert_eq!(
        subject,
        "TokenSwitch: 账号需要重新登录：Claude 主号 / Sign in again: Claude 主号"
    );
    assert!(text.contains("从 2027-01-01 00:00 UTC 起，上游一直拒绝「Claude 主号」，通常是登录已失效。用它的 Share 现在都用不了：alpha。请打开 Client（hempro），在供应商里重新登录这个账号；用 API Key 的请检查 Key。通常要重新登录才会恢复。"));
    assert!(text.contains("The upstream has refused \"Claude 主号\" since 2027-01-01 00:00 UTC, usually because its sign-in expired. Shares that use it do not work now: alpha. Open the Client (hempro) and sign in to this account again under Providers. If it uses an API key, check the key. It usually stays this way until you do."));
    let share = format!("{SITE}/?focusKind=share&focusId=x%2Fy%26z");
    let client = "https://hempro.dashboard.example.test:8443/";
    assert_eq!(email::destination(&item, SITE).as_deref(), Some(client));
    for msg in [&text, &render(&item, SITE).1] {
        assert!(msg.contains(client) && msg.contains(&share));
    }
    assert!(
        html.contains("打开 Client / Open the Client")
            && html.contains("查看 Share / View the Share")
    );
    assert!(html.contains("focusKind=share&amp;focusId=x%2Fy%26z"));
    for unavailable in [Value::Null, json!("bad@other"), json!("evil/host")] {
        item.payload["clientSubdomain"] = unavailable;
        assert_eq!(
            email::destination(&item, SITE).as_deref(),
            Some(share.as_str())
        );
        let (_, html, text) = render_email(&item, SITE);
        assert!(!html.contains("打开 Client / Open the Client"));
        assert!(html.contains("查看 Share / View the Share"));
        assert_eq!(text.matches(&share).count(), 1);
    }
}

#[test]
fn limit_account_and_share_lists_without_losing_the_repair_instructions() {
    let c = fixture();
    let mut item = queued(&c);
    let accounts = (1..=12)
        .map(|i| {
            let shares = (1..=7)
                .map(|j| json!({"id":format!("id{i}-{j}"),"name":format!("Ocean{i}-{j}")}))
                .collect::<Vec<_>>();
            json!({"providerId":format!("p{i}"),"name":format!("Name{i}"),
                "sinceMs":START*1000,"shares":shares})
        })
        .collect::<Vec<_>>();
    item.payload["accounts"] = json!(accounts);
    let (title, html, text) = render_email(&item, SITE);
    assert!(title.contains("12 个账号需要重新登录：Name1、Name2 等 / 12 accounts need a new sign-in: Name1, Name2 and more"));
    assert!(text.contains("Client（hempro）上有 12 个账号被上游拒绝，通常是登录已失效。"));
    for body in [text, render(&item, SITE).1, html] {
        assert!(body.contains("Name10，从 2027-01-01 00:00 UTC 起，影响的 Share：Ocean10-1、Ocean10-2、Ocean10-3、Ocean10-4、Ocean10-5 等 7 份。"));
        assert!(body.contains("Name10 since 2027-01-01 00:00 UTC. Affected Shares: Ocean10-1, Ocean10-2, Ocean10-3, Ocean10-4, Ocean10-5 and 2 more."));
        assert!(!body.contains("Name11") && !body.contains("Ocean10-6"));
        assert!(body.contains("另有 2 个账号没有列出。"));
        assert!(body.contains("2 more accounts are not listed."));
        assert!(body.contains("Providers") && body.contains("API Key"));
    }
}

#[test]
fn a_single_omitted_account_uses_the_singular() {
    let c = fixture();
    let mut item = queued(&c);
    item.payload["accounts"] = json!(vec![item.payload["accounts"][0].clone(); 11]);
    let text = render(&item, SITE).1;
    assert!(text.contains("另有 1 个账号没有列出。"));
    assert!(text.contains("1 more account is not listed."));
}

#[test]
fn provider_and_share_labels_never_leak_addresses_or_raw_errors() {
    for bad in ["login@example.test", "", "danger\nInjected"] {
        let c = fixture();
        request(&c, "alpha", START, false);
        broken(&c, "alpha", START);
        c.execute(
            "UPDATE share_model_health_slots SET provider_name=?1",
            params![bad],
        )
        .unwrap();
        c.execute_batch("UPDATE shares SET share_name='owner@example.test',subdomain='Blue<Sea>'")
            .unwrap();
        tick(&c, START + 2400);
        let item = claim_tx(&c, "worker", &time(START + 2400).to_rfc3339())
            .unwrap()
            .remove(0);
        let (title, html, text) = render_email(&item, SITE);
        assert!(title.contains("Blue<Sea>"));
        assert!(!html.contains("Blue<Sea>") && html.contains("Blue&lt;Sea&gt;"));
        for msg in [
            item.payload.to_string(),
            title,
            html,
            text,
            render(&item, SITE).1,
        ] {
            assert!(
                !msg.contains('@')
                    && !msg.contains("PRIVATE_UPSTREAM_TEXT")
                    && !msg.contains("Injected")
            );
        }
    }
}

#[test]
fn long_push_keeps_both_languages_the_fix_and_the_destination() {
    let c = fixture();
    let mut item = queued(&c);
    let long = "海".repeat(80);
    let account = json!({"name":long,"sinceMs":START*1000,"shares":vec![json!({"id":"alpha","name":long});6]});
    item.payload["accounts"] = json!(vec![account; 12]);
    let notice = market_copy::account_push(&item, SITE).unwrap();
    let text = notice.text(false);
    assert!(
        text.contains("检查 Key")
            && text.contains("check the key")
            && text.contains("focusId=alpha")
    );
    assert!(text.contains("and ") && text.contains("more"));
    assert!(text.encode_utf16().count() <= 4096);
}

#[test]
fn idle_ticks_only_read_the_slot_time_index() {
    let mut c = fixture();
    for (i, reason) in [
        "quota_blocked",
        "provider_model_not_found",
        "provider_protocol_rejected",
        "upstream_rate_limited",
    ]
    .into_iter()
    .enumerate()
    {
        slot(&c, "alpha", START + i as i64 * 1800, reason);
    }
    let mut monitor = Monitor::default();
    monitor.tick(&c, time(START + 5400)).unwrap(); // one-time restart check
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    c.query_log = Some(log.clone());
    for minute in 1..=3 {
        monitor.tick(&c, time(START + 5400 + 60 * minute)).unwrap();
        let queries = std::mem::take(&mut *log.lock().unwrap());
        assert_eq!(queries.len(), 1);
        assert!(queries[0].contains("INDEXED BY idx_share_model_health_slots_retention"));
    }
    assert!(notices(&c, FAILED).is_empty());
}

#[test]
fn staggered_checks_in_the_same_wait_window_share_one_owner_notice() {
    let c = fixture();
    request(&c, "alpha", START, false);
    broken(&c, "alpha", START);
    add_share(&c, "river", "b");
    request(&c, "river", START, false);
    broken(&c, "river", START + 120);
    tick(&c, START + 2399);
    assert!(notices(&c, FAILED).is_empty());
    tick(&c, START + 2400);
    tick(&c, START + 2520);
    let failed = notices(&c, FAILED);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["accounts"].as_array().unwrap().len(), 2);
}

#[test]
fn corrupt_old_payloads_cannot_stop_a_fresh_notice() {
    let c = fixture();
    enqueue_user_notification_tx(
        &c,
        "provider",
        "owner",
        FAILED,
        "share_account",
        "desk",
        "legacy",
        json!([]),
        &time(START - 86400).to_rfc3339(),
    )
    .unwrap();
    c.execute("UPDATE market_notification_outbox SET status='sent'", [])
        .unwrap();
    broken(&c, "alpha", START);
    request(&c, "alpha", START, false);
    tick(&c, START + 2400);
    assert_eq!(notices(&c, FAILED).len(), 2);
}

#[test]
fn looking_at_the_bell_after_recovery_does_not_count_as_reading_a_queued_failure() {
    let c = fixture();
    let _item = queued(&c);
    slot(&c, "alpha", START + 3600, "probe_succeeded");
    crate::user_notifications::assert_owner_bell(&c, "owner@example.test", 1, 1);
    tick(&c, START + 3600);
    assert!(notices(&c, OK).is_empty());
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
