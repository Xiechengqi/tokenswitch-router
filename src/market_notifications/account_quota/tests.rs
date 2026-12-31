use super::*;

const H: i64 = 3_600_000;
const T: i64 = 1_798_761_600_000;
const RESET: i64 = T + 5 * 24 * H;
const MIN: i64 = 60_000;

fn at(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap()
}

fn fixture() -> Connection {
    let c = crate::test_support::database().unwrap();
    c.execute_batch("INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES('owner','owner@example.com','a','a','a'),('guest','guest@example.com','a','a','a');
        INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,owner_email)
        VALUES('desk','desk','linux','1','a','2027-01-01T00:00:00Z','fixture','owner@example.com');").unwrap();
    add(&c, "demo-a", "p");
    c.execute("INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
        app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,
        cache_creation_tokens,is_streaming,is_health_check,created_at)
        VALUES('req','desk','demo-a','Demo','p','private@example.com','codex','model','model',200,1,0,0,0,0,0,0,?1)",
        params![T/1000]).unwrap();
    c
}

fn add(c: &Connection, id: &str, provider: &str) {
    c.execute("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,subdomain,owner_email,
        app_type,provider_id,enabled_codex,bindings_json,token_limit,tokens_used,requests_count,
        share_status,created_at,expires_at,updated_at)
        VALUES(?1,?1,'desk',?1,?1,'owner@example.com','codex',?2,1,json_object('codex',?2),
        -1,0,0,'active','a','2099-01-01T00:00:00Z','a')",params![id,provider]).unwrap();
    c.execute(
        "INSERT INTO share_bindings(share_id,app_type,provider_id) VALUES(?1,'codex',?2)",
        params![id, provider],
    )
    .unwrap();
}

fn reading(c: &Connection, ms: i64, used: f64, reset: i64) {
    let runtime = json!({"codex":{"kind":"official_oauth","app":"codex","providerType":"codex_oauth",
        "accountEmail":"account@example.com","providerName":"192.0.2.1","apiUrl":"sk-private",
        "quota":{"plan":"ChatGPT Pro 20x","status":"ok","queriedAt":ms,
            "tiers":[{"label":"1w","scope":"account","utilization":used,"resetsAt":at(reset).to_rfc3339()}]}}});
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1",
        params![runtime.to_string()],
    )
    .unwrap();
}

fn tick(c: &Connection, m: &mut Monitor, ms: i64) {
    m.tick(c, at(ms), &["demo-a".into(), "demo-b".into()])
        .unwrap();
}

fn count(c: &Connection, kind: &str) -> i64 {
    c.query_row(
        "SELECT count(*) FROM market_notification_outbox WHERE event_kind=?1",
        params![kind],
        |r| r.get(0),
    )
    .unwrap()
}

fn claim(c: &Connection, ms: i64) -> Claimed {
    claim_tx(c, "worker", &at(ms).to_rfc3339())
        .unwrap()
        .remove(0)
}

#[test]
fn only_two_distinct_consecutive_readings_with_enough_lead_time() {
    let c = fixture();
    let mut m = Monitor::default();
    // At 50%, 78.5 h elapsed gives an end just 11 h before reset.
    for (i, (used, reset)) in [
        (49.0, RESET),
        (50.0, T + 89 * H + H / 2),
        (65.0, RESET),
        (49.0, RESET),
        (65.0, RESET),
    ]
    .into_iter()
    .enumerate()
    {
        let t = T + i as i64 * MIN;
        reading(&c, t, used, reset);
        tick(&c, &mut m, t);
        assert_eq!(count(&c, LOW), 0);
    }
    tick(&c, &mut m, T + 5 * MIN);
    assert_eq!(count(&c, LOW), 0);
    let mut restarted = Monitor::default();
    reading(&c, T + 6 * MIN, 65.0, RESET);
    tick(&c, &mut restarted, T + 6 * MIN);
    assert_eq!(count(&c, LOW), 0);
    reading(&c, T + 7 * MIN, 66.0, RESET);
    tick(&c, &mut restarted, T + 7 * MIN);
    assert_eq!(count(&c, LOW), 1);
    let f = Forecast {
        window: "seven_day",
        observed_ms: T,
        runs_out_ms: Some(RESET - HALF_DAY),
        used_percent: 50.0,
        resets_at_ms: RESET,
    };
    assert_eq!(event(f), Some(LOW));
    assert_eq!(
        event(Forecast {
            runs_out_ms: Some(RESET - 11 * H),
            ..f
        }),
        None
    );
    assert_eq!(
        event(Forecast {
            used_percent: 49.99,
            ..f
        }),
        None
    );
}

#[test]
fn one_notice_per_window_across_restarts_and_drift_then_reset() {
    let c = fixture();
    let mut m = Monitor::default();
    for i in 0..4 {
        if i == 2 {
            m = Monitor::default();
        }
        reading(&c, T + i * MIN, 65.0, RESET + i * MIN);
        tick(&c, &mut m, T + i * MIN);
        if i == 1 {
            let item = claim(&c, T + MIN);
            finish_tx(
                &c,
                &item,
                &Ok("email:sent".into()),
                &at(T + MIN).to_rfc3339(),
            )
            .unwrap();
        }
    }
    assert_eq!(count(&c, LOW), 1);
    for i in 4..6 {
        reading(&c, T + i * MIN, 100.0, RESET + i * MIN);
        tick(&c, &mut Monitor::default(), T + i * MIN);
    }
    assert_eq!(count(&c, FULL), 1);
    reading(&c, T + 6 * MIN, 100.0, RESET + HALF_DAY + 4 * MIN);
    tick(&c, &mut Monitor::default(), T + 6 * MIN);
    assert_eq!(count(&c, FULL), 2);
    // A repeat poll of an already queued window needs no write transaction.
    c.execute_batch("PRAGMA query_only=ON").unwrap();
    tick(&c, &mut Monitor::default(), T + 7 * MIN);
}

#[test]
fn exhaustion_prevents_late_low_notice_and_recovery_is_silent() {
    let c = fixture();
    let mut m = Monitor::default();
    for (i, used) in [100.0, 65.0, 65.0, 0.0].into_iter().enumerate() {
        let t = T + i as i64 * MIN;
        reading(&c, t, used, RESET);
        tick(&c, &mut m, t);
    }
    assert_eq!(count(&c, FULL), 1);
    assert_eq!(feed_tx(&c, "owner", None).unwrap().unread, 1);
    assert_eq!(count(&c, LOW), 0);
}

#[test]
fn only_verified_active_owners_online_with_real_success_on_this_binding() {
    let c = fixture();
    reading(&c, T, 100.0, RESET);
    Monitor::default().tick(&c, at(T), &[]).unwrap();
    tick(&c, &mut Monitor::default(), T + 2 * H + 1);
    for sql in [
        "UPDATE users SET email_verified_at=NULL",
        "UPDATE users SET status='disabled'",
        "UPDATE shares SET share_status='paused'",
        "UPDATE share_request_logs SET created_at=created_at-86401",
        "UPDATE share_request_logs SET is_health_check=1",
        "UPDATE share_request_logs SET status_code=429",
        "UPDATE share_request_logs SET provider_id='another'",
        "UPDATE shares SET market_source_json=json_object('profile','fixture.custom_http')",
        "UPDATE shares SET app_runtimes_json=json_set(app_runtimes_json,'$.codex.providerType','codebuddy_oauth')",
        "UPDATE shares SET app_runtimes_json=json_set(app_runtimes_json,'$.codex.quota.tiers[0].label','5h')",
        "UPDATE shares SET app_runtimes_json=json_set(app_runtimes_json,'$.codex.quota.tiers[0].modelFamily','demo')",
    ] {
        c.execute_batch("SAVEPOINT example").unwrap();
        c.execute(sql, []).unwrap();
        assert!(
            scan_tx(&c, T, Some(&["demo-a".into()]), None)
                .unwrap()
                .is_empty(),
            "{sql}"
        );
        c.execute_batch("ROLLBACK TO example; RELEASE example")
            .unwrap();
    }
    assert_eq!(count(&c, FULL), 0);
    tick(&c, &mut Monitor::default(), T);
    assert_eq!(count(&c, FULL), 1);
}

#[test]
fn notices_use_the_subdomain_for_an_email_and_keep_hyphenated_names_and_ids() {
    let c = fixture();
    add(&c, "task-1", "other-provider");
    c.execute_batch(
        "UPDATE shares SET share_name=owner_email,subdomain='studio' WHERE share_id='demo-a';
         UPDATE shares SET share_name='desk-top' WHERE share_id='task-1';",
    )
    .unwrap();
    reading(&c, T, 100.0, RESET);
    Monitor::default()
        .tick(&c, at(T), &["studio".into(), "task-1".into()])
        .unwrap();
    let item = claim(&c, T);
    assert_eq!(
        item.payload["shares"],
        json!([{"id":"demo-a","name":"studio"},{"id":"task-1","name":"desk-top"}])
    );
    let site = "https://router.example.com";
    let (_, html, text) = render_email(&item, site);
    for message in [html, text, render(&item, site).1, item.payload.to_string()] {
        assert!(message.contains("studio"));
        assert!(message.contains("desk-top"));
        assert!(!message.contains("owner@example.com"));
    }
}

#[test]
fn addresses_and_urls_cannot_be_share_labels() {
    for name in [
        "192.0.2.1",
        "2001:db8::1",
        "https://example.com",
        "example.com",
    ] {
        assert_eq!(share_name(name, "studio"), "studio");
        assert_eq!(share_name(name, "bad.example.com"), "Share");
    }
}

#[test]
fn share_names_are_grouped_per_client_and_private_material_never_leaves_the_scan() {
    let c = fixture();
    add(&c, "demo-b", "other-provider");
    reading(&c, T, 65.0, RESET);
    let mut m = Monitor::default();
    tick(&c, &mut m, T);
    reading(&c, T + MIN, 66.0, RESET);
    tick(&c, &mut m, T + MIN);
    assert_eq!(count(&c, LOW), 1);
    let item = claim(&c, T + MIN);
    assert_eq!(item.recipient_user_id, "owner");
    assert_eq!(feed_tx(&c, "guest", None).unwrap().unread, 0);
    assert_eq!(item.payload["shares"].as_array().unwrap().len(), 2);
    assert_eq!(delivery::purpose(&item), Some("account_quota"));
    let site = "https://router.example.com";
    let (_, html, text) = render_email(&item, site);
    for message in [html, text, render(&item, site).1, item.payload.to_string()] {
        for word in ["ChatGPT Pro 20x", "demo-a", "demo-b"] {
            assert!(message.contains(word));
        }
        for secret in ["@", "192.0.2.1", "sk-private", "other-provider"] {
            assert!(!message.contains(secret));
        }
    }
    let msg = render(&item, site).1;
    for word in [
        "UTC",
        "66%",
        "包括在别处",
        "更早或更晚",
        "earlier or later",
        "/?focusKind=share&focusId=demo-a",
    ] {
        assert!(msg.contains(word), "{word}");
    }
}

#[test]
fn email_and_telegram_describe_future_day_parts_in_utc() {
    use chrono::{Datelike, TimeZone};

    let c = fixture();
    let mut m = Monitor::default();
    for time in [T, T + MIN] {
        reading(&c, time, 65.0, RESET);
        tick(&c, &mut m, time);
    }
    let mut item = claim(&c, T + MIN);
    let site = "https://router.example.com";
    // Past estimates render as "at any time", so use next January.
    let year = Utc::now().year() + 1;
    for (day, hour, zh, en) in [
        (
            1,
            18,
            "约 1月1日晚上（UTC）",
            "Around the evening of Jan 1 (UTC)",
        ),
        (
            2,
            0,
            "约 1月2日凌晨（UTC）",
            "Around the early morning of Jan 2 (UTC)",
        ),
    ] {
        let end = Utc.with_ymd_and_hms(year, 1, day, hour, 0, 0).unwrap();
        item.payload["runsOutMs"] = json!(end.timestamp_millis());
        item.payload["resetsAtMs"] = json!(end.timestamp_millis() + 4 * 24 * H);
        let (_, html, text) = render_email(&item, site);
        for message in [html, text, render(&item, site).1] {
            assert!(message.contains(zh));
            assert!(message.contains(en));
        }
    }
}

#[test]
fn each_channel_refreshes_and_drops_stale_or_reassigned_instructions() {
    let c = fixture();
    reading(&c, T, 100.0, RESET);
    tick(&c, &mut Monitor::default(), T);
    let item = claim(&c, T);
    let live =
        |online: &[String]| current_tx(&c, &item, &at(T + MIN).to_rfc3339(), Some(online)).unwrap();
    let online = ["demo-a".into()];
    assert!(live(&online).is_some());
    assert!(live(&[]).is_none());
    reading(&c, T + MIN, 100.0, RESET + MIN);
    assert_eq!(live(&online).unwrap()["resetsAtMs"], RESET + MIN);
    reading(&c, T + MIN, 65.0, RESET);
    assert!(live(&online).is_none());
    reading(&c, T + MIN, 100.0, RESET + HALF_DAY);
    assert!(live(&online).is_none());
    reading(&c, T + MIN, 100.0, RESET);
    c.execute("UPDATE shares SET owner_email='guest@example.com'", [])
        .unwrap();
    assert!(live(&online).is_none());
    c.execute("UPDATE shares SET owner_email='owner@example.com',app_runtimes_json=json_set(app_runtimes_json,'$.codex.accountEmail','new@example.com')",[]).unwrap();
    assert!(live(&online).is_none());
    // The old Provider can still be present while the runtime has switched.
    let provider = crate::models::ShareAppProvider {
        id: "p".into(),
        app: "codex".into(),
        account_email: Some("account@example.com".into()),
        ..Default::default()
    };
    c.execute(
        "UPDATE shares SET app_providers_json=?1",
        params![json!({"codex":[provider]}).to_string()],
    )
    .unwrap();
    assert!(live(&online).is_none());
}

#[test]
fn unread_cancellation_rearms_only_when_no_channel_sent() {
    for (read, expected) in [(false, 2), (true, 1)] {
        let c = fixture();
        reading(&c, T, 100.0, RESET);
        tick(&c, &mut Monitor::default(), T);
        let item = claim(&c, T);
        if read {
            c.execute(
                "UPDATE market_notification_outbox SET read_at=created_at",
                [],
            )
            .unwrap();
        }
        finish_tx(&c, &item, &Ok("superseded".into()), &at(T).to_rfc3339()).unwrap();
        assert_eq!(
            feed_tx(&c, "owner", None).unwrap().items.len(),
            usize::from(read)
        );
        tick(&c, &mut Monitor::default(), T + MIN);
        assert_eq!(count(&c, FULL), expected);
    }
}

#[test]
fn matching_daily_outage_covers_single_and_grouped_exhaustion() {
    for grouped in [false, true] {
        let c = fixture();
        reading(&c, T, 100.0, RESET);
        let p = json!({"shareId":"demo-a","reason":"quota_blocked","outageResetMs":RESET});
        enqueue_user_notification_tx(
            &c,
            "provider",
            "owner",
            "share_daily_down",
            "share",
            "demo-a",
            "demo",
            if grouped { json!({"items":[p]}) } else { p },
            &at(T).to_rfc3339(),
        )
        .unwrap();
        c.execute_batch("PRAGMA query_only=ON").unwrap();
        tick(&c, &mut Monitor::default(), T);
        assert_eq!(count(&c, FULL), 0);
    }
}

#[test]
fn one_share_two_interfaces_count_only_the_account_that_was_used() {
    let c = fixture();
    reading(&c, T, 100.0, RESET);
    c.execute_batch("UPDATE shares SET enabled_claude=1, bindings_json=json_object('codex','p','claude','p'),
         app_runtimes_json=json_set(app_runtimes_json,'$.claude',
            json_set(app_runtimes_json->'codex','$.app','claude','$.accountEmail','other@example.com'));
         INSERT INTO share_bindings(share_id,app_type,provider_id) VALUES('demo-a','claude','p');").unwrap();
    let groups = scan_tx(&c, T, Some(&["demo-a".into()]), None).unwrap();
    assert_eq!(groups.len(), 1);
    c.execute("UPDATE shares SET app_runtimes_json=json_set(app_runtimes_json,'$.codex.quota.tiers[0].utilization',0)",[]).unwrap();
    assert!(
        scan_tx(&c, T, Some(&["demo-a".into()]), None)
            .unwrap()
            .is_empty()
    );
}
