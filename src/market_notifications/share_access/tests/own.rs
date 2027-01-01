use super::*;

const OWNER: &str = "owner@example.com";
const HOST: &str = "https://dashboard.example.com";
const HOUR: i64 = 3_600_000;

fn setup(c: &Connection) {
    c.execute_batch("INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES('owner','owner@example.com','a','a','a'),('peer','peer@example.com','a','a','a');
        INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,owner_email)
        VALUES('desk','desk','linux','1','a','a','fixture','owner@example.com');
        INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,subdomain,owner_email,
            app_type,provider_id,enabled_codex,bindings_json,token_limit,tokens_used,requests_count,
            share_status,created_at,expires_at,updated_at)
        VALUES('demo','demo','desk','Example Share','demo-share','owner@example.com',
            'codex','p',1,'{\"codex\":\"p\"}',0,0,0,'active','a','2030-01-01T00:00:00Z','a')").unwrap();
}

fn db() -> Connection {
    let c = crate::test_support::database().unwrap();
    setup(&c);
    c
}

fn own(c: &Connection, mut g: Value) {
    g["email"] = json!(OWNER);
    g["role"] = json!("owner");
    g["manager"] = json!("owner");
    c.execute(
        "UPDATE shares SET user_grants_json=?1,updated_at=?2",
        params![json!({(OWNER):g}).to_string(), at(NOW).to_rfc3339()],
    )
    .unwrap();
}

fn limit(c: &Connection, cap: u64, used: u64) {
    let mut g = tokens(used);
    g["policy"]["tokenLimit"] = json!(cap);
    own(c, g);
}

fn dollars(c: &Connection, cap: i64, used: i64, cycle: &str, drift: i64) {
    let mut g = dollars_grant(cap, "accountReset");
    g["accountQuotaCycle"]["sourceRef"] = json!("private@example.com");
    g["accountQuotaCycle"]["cycleId"] = json!(cycle);
    g["accountQuotaCycle"]["endsAtMs"] = json!(NOW + 6 * DAY + drift);
    own(c, g);
    let mut p = projection("accountReset", cap, used);
    p["email"] = json!(OWNER);
    p["windowId"] = json!(format!("account:private@example.com:1:bucket:{cycle}"));
    p["resetsAtMs"] = json!(NOW + 6 * DAY + drift);
    c.execute("INSERT OR REPLACE INTO share_value_quota_projections VALUES('desk','demo',?1,'epoch',?2,1,?3,?4)",
        params![OWNER,p["windowId"].as_str(),p.to_string(),NOW]).unwrap();
}

fn check(c: &Connection) {
    tick(&mut Monitor::default(), c, NOW);
}

fn total(c: &Connection) -> i64 {
    c.query_row(
        "SELECT count(*) FROM market_notification_outbox WHERE recipient_user_id='owner'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn live(c: &Connection, item: &Claimed) -> Option<Value> {
    current_tx(c, item, &at(NOW).to_rfc3339()).unwrap()
}

#[test]
fn both_units_use_confirmed_79_80_100_and_public_shares_still_enforce_limits() {
    for usd in [false, true] {
        let c = db();
        c.execute("UPDATE shares SET free_access=1", []).unwrap();
        for (used, low, full) in [(79, 0, 0), (80, 1, 0), (100, 1, 1)] {
            if usd {
                dollars(&c, 100, used, "first", 0);
            } else {
                limit(&c, 100, used as u64);
            }
            check(&c);
            assert_eq!((count(&c, LOW), count(&c, FULL)), (low, full));
            assert_eq!(total(&c), low + full);
        }
        let items = feed_tx(&c, "owner", None).unwrap().items;
        assert_eq!(items.len(), 2);
        for item in items {
            assert_eq!(item.audience, "provider");
            let s = &item.payload["shares"][0];
            assert_eq!(s["own"], true);
            assert_eq!(s["unit"], if usd { "picos" } else { "tokens" });
            assert!(!item.payload.to_string().contains('@'));
        }
    }
}

#[test]
fn owner_never_joins_access_changes_or_former_free_callers() {
    let c = db();
    let mut m = Monitor::default();
    let mut g = tokens(10);
    g["createdAtMs"] = json!(NOW);
    own(&c, g);
    for offset in [0, FIVE_MINUTES] {
        tick(&mut m, &c, NOW + offset);
    }
    own(&c, revoked(NOW - 2 * DAY, NOW));
    for offset in [0, FIVE_MINUTES] {
        tick(&mut m, &c, NOW + offset);
    }
    c.execute_batch("UPDATE shares SET user_grants_json='{}'")
        .unwrap();
    for i in 0..3 {
        c.execute("INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
            app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,
            cache_creation_tokens,is_streaming,is_health_check,user_email,created_at)
            VALUES(?1,'desk','demo','Example Share','p','demo','codex','m','m',200,1,1,1,0,0,0,0,?2,?3)",
            params![format!("example-{i}"),OWNER,NOW/1000]).unwrap();
    }
    assert_eq!(count_tx(&c, "demo", NOW).unwrap(), 0);
    let mut free = Monitor::<Option<String>>::default();
    for offset in [0, HOUR] {
        free.tick_free(&c, at(NOW + offset)).unwrap();
    }
    assert_eq!(total(&c), 0);
}

#[test]
fn low_hysteresis_is_only_for_delivery_and_requires_the_same_limit_and_owner() {
    let c = db();
    let mut m = Monitor::default();
    for used in [79, 81, 79, 81] {
        limit(&c, 100, used);
        tick(&mut m, &c, NOW);
    }
    assert_eq!(total(&c), 1);
    let item = claim(&c, NOW);
    for (cap, used, valid) in [
        (100, 79, true),
        (100, 75, true),
        (100, 74, false),
        (100, 100, false),
        (110, 92, false),
    ] {
        limit(&c, cap, used);
        assert_eq!(live(&c, &item).is_some(), valid);
    }
    limit(&c, 100, 81);
    c.execute("UPDATE shares SET owner_email='peer@example.com'", [])
        .unwrap();
    assert!(live(&c, &item).is_none());
}

#[test]
fn only_a_strictly_higher_limit_reopens_each_tier_and_full_closes_low() {
    let c = db();
    for (cap, used, low, full) in [
        (100, 81, 1, 0),
        (200, 81, 1, 0),
        (200, 160, 2, 0),
        (150, 121, 2, 0),
        (100, 81, 2, 0),
        (200, 161, 2, 0),
        (200, 200, 2, 1),
        (150, 150, 2, 1),
        (200, 200, 2, 1),
        (300, 240, 3, 1),
        (300, 300, 3, 2),
    ] {
        limit(&c, cap, used);
        check(&c);
        assert_eq!((count(&c, LOW), count(&c, FULL)), (low, full));
    }
    let c = db();
    dollars(&c, 100, 100, "first", 0);
    check(&c);
    let item = claim(&c, NOW);
    finish_tx(&c, &item, &Ok("email:sent".into()), &at(NOW).to_rfc3339()).unwrap();
    for (cap, used) in [(100, 99), (90, 80)] {
        dollars(&c, cap, used, "first", 0);
        assert!(live(&c, &item).is_none());
        check(&c);
        assert_eq!(count(&c, LOW), 0);
    }
    dollars(&c, 300, 240, "first", 0);
    check(&c);
    assert_eq!(count(&c, LOW), 1);
    let low = claim(&c, NOW);
    assert_eq!(low.event_kind, LOW);
    assert!(live(&c, &low).is_some());
}

#[test]
fn reset_reopens_the_window_but_one_second_of_drift_does_not() {
    let c = db();
    dollars(&c, 100, 80, "first", 0);
    check(&c);
    let item = claim(&c, NOW);
    dollars(&c, 100, 80, "first", 1000);
    check(&c);
    assert_eq!(total(&c), 1);
    assert_eq!(
        live(&c, &item).unwrap()["shares"][0]["resetsAtMs"],
        NOW + 6 * DAY + 1000
    );
    dollars(&c, 100, 80, "second", 0);
    assert!(live(&c, &item).is_none());
    check(&c);
    assert_eq!(total(&c), 2);
}

#[test]
fn daily_only_reports_exhaustion_and_stale_usage_cannot_trigger_it() {
    let c = db();
    for (used, age, expected) in [
        (80, 0, 0),
        (100, FIVE_MINUTES + 1, 0),
        (100, FIVE_MINUTES, 1),
    ] {
        let mut g = tokens(0);
        g["policy"] = json!({"tokenLimit":100,"tokenPeriod":"day"});
        g["usage"]["day"] = json!({"tokensUsed":used,"startedAtMs":NOW});
        own(&c, g);
        tick(&mut Monitor::default(), &c, NOW + age);
        assert_eq!((count(&c, LOW), count(&c, FULL)), (0, expected));
    }
}

#[test]
fn reopening_the_router_database_keeps_the_highest_limit() {
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let path = dir.path().join("restart.sqlite");
    {
        let c = crate::test_support::database_at(&path).unwrap();
        setup(&c);
        limit(&c, 200, 180);
        check(&c);
    }
    let c = Connection::open(&path).unwrap();
    check(&c);
    limit(&c, 100, 90);
    check(&c);
    assert_eq!(total(&c), 1);
}

#[test]
fn concurrent_router_processes_share_one_slot() {
    const CHILD: &str = "TOKENSWITCH_TEST_OWN_QUOTA_DIR";
    if let Some(dir) = std::env::var_os(CHILD) {
        let dir = std::path::PathBuf::from(dir);
        let c = Connection::open(dir.join("race.sqlite")).unwrap();
        c.pragma_update(None, "busy_timeout", 5000_i64).unwrap();
        let i: u8 = std::env::var("QUOTA_WORKER").unwrap().parse().unwrap();
        std::fs::write(dir.join(i.to_string()), "ready").unwrap();
        let start = std::time::Instant::now();
        while !dir.join((1 - i).to_string()).exists() {
            assert!(start.elapsed().as_secs() < 15);
            std::thread::sleep(Duration::from_millis(5));
        }
        check(&c);
        return;
    }
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let c = crate::test_support::database_at(dir.path().join("race.sqlite")).unwrap();
    c.pragma_update(None, "journal_mode", "WAL").unwrap();
    setup(&c);
    limit(&c, 100, 80);
    let children = ["0", "1"].map(|i| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CHILD, dir.path())
            .env("QUOTA_WORKER", i)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    });
    for output in children.map(|child| child.wait_with_output().unwrap()) {
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert!(dir.path().join("0").exists() && dir.path().join("1").exists());
    assert_eq!(total(&c), 1);
}

#[test]
fn superseded_notices_only_retry_if_unread_and_never_delivered() {
    for receipt in ["email", "read", "none", "failed"] {
        let c = db();
        limit(&c, 200, 170);
        check(&c);
        let item = claim(&c, NOW);
        let stamp = at(NOW).to_rfc3339();
        if matches!(receipt, "email" | "failed") {
            let delivery::Prepared::Send(attempt) = delivery::prepare_tx(
                &c,
                &item,
                "email",
                OBJECT,
                json!({"accessShares":["demo"]}),
                true,
                &stamp,
            )
            .unwrap() else {
                panic!("expected email claim")
            };
            let result = if receipt == "email" {
                Ok("accepted".into())
            } else {
                Err(delivery::failure("rejected", false, None))
            };
            assert!(delivery::finish_attempt_tx(&c, &attempt, &result, &stamp).unwrap());
        } else if receipt == "read" {
            c.execute(
                "UPDATE market_notification_outbox SET read_at=?1",
                params![stamp],
            )
            .unwrap();
        }
        // A disconnected Client leaves stale usage until it syncs again.
        supersede(&c, &item, NOW + FIVE_MINUTES + 1);
        let retry = matches!(receipt, "none" | "failed");
        if retry {
            crate::user_notifications::assert_owner_bell(&c, OWNER, 0, 0);
        }
        if receipt == "email" {
            let channels: String = c
                .query_row(
                    "SELECT delivered_channels FROM market_notification_outbox",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(channels.contains("email:sent"));
            // Even if only the channel receipt survives, it is authoritative.
            c.execute_batch(
                "UPDATE market_notification_outbox SET status='suppressed',sent_at=NULL,
                delivered_channels='superseded'",
            )
            .unwrap();
        }
        c.execute(
            "UPDATE shares SET updated_at=?1",
            params![at(NOW + FIVE_MINUTES + 2).to_rfc3339()],
        )
        .unwrap();
        tick(&mut Monitor::default(), &c, NOW + FIVE_MINUTES + 2);
        assert_eq!(total(&c), if retry { 2 } else { 1 }, "{receipt}");
        if retry {
            crate::user_notifications::assert_owner_bell(&c, OWNER, 1, 1);
            assert_ne!(claim(&c, NOW + FIVE_MINUTES + 2).id, item.id);
        } else {
            limit(&c, 100, 90);
            check(&c);
            assert_eq!(total(&c), 1);
        }
    }
}

fn runtime(app: &str, ms: i64, used: i64) -> Value {
    json!({"app":app,"kind":"official_oauth","providerType":"codex_oauth",
        "accountEmail":"private@example.com","accountLabel":"Private account",
        "providerName":"192.0.2.1","apiUrl":"sk-private",
        "quota":{"status":"ok","queriedAt":ms,
            "tiers":[{"label":"1w","scope":"account","utilization":used,"resetsAt":at(NOW+5*DAY).to_rfc3339()}]}})
}

fn readings(c: &Connection, codex: Value, claude: Option<Value>) {
    let mut apps = json!({"codex":codex});
    let mut bindings = json!({"codex":"p"});
    if let Some(extra) = claude {
        apps["claude"] = extra;
        bindings["claude"] = json!("other");
    }
    c.execute(
        "UPDATE shares SET bindings_json=?1, app_runtimes_json=?2",
        params![bindings.to_string(), apps.to_string()],
    )
    .unwrap();
}

fn private(text: &str) {
    for forbidden in [
        "@",
        "192.0.2.1",
        "sk-private",
        "Private account",
        "private@example.com",
        "请联系主人",
        "联系主人",
        "Ask the owner",
        "Contact the owner",
    ] {
        assert!(!text.contains(forbidden));
    }
}

#[test]
fn only_boolean_true_changes_the_grantees_copy_and_destination() {
    for kind in [LOW, FULL] {
        let mut item = example(
            kind,
            json!([{
                "id":"a/b&c", "name":"demo-share", "unit":"picos",
                "limit":"100000000000000", "used":"80000000000000", "resetsAtMs":NOW + DAY
            }]),
        );
        assert!(!is_own(&item));
        let email = email::render(&item, HOST);
        let telegram = render(&item, HOST);
        assert!(telegram.1.contains("查看用量 / View usage"));
        assert!(telegram.1.contains("/?focusKind=share&focusId=a%2Fb%26c"));
        for own in [json!("true"), json!(1), Value::Null, json!(false)] {
            item.payload["shares"][0]["own"] = own;
            assert!(!is_own(&item));
            assert_eq!(email::render(&item, HOST), email);
            assert_eq!(render(&item, HOST), telegram);
        }

        item.payload["shares"][0]["own"] = json!(true);
        assert!(is_own(&item));
        let url = format!("{HOST}/?limits=a%2Fb%26c");
        let (_, html, body) = email::render(&item, HOST);
        assert!(html.contains(&format!("href=\"{url}\"")));
        assert!(body.contains(&url));
        assert!(render(&item, HOST).1.ends_with(&url));
        for id in [
            Value::Null,
            json!(1),
            json!(""),
            json!("a b"),
            json!("a\nb"),
            json!(OWNER),
            json!("192.0.2.1"),
            json!("::1"),
            json!("a".repeat(321)),
        ] {
            item.payload["shares"][0]["id"] = id;
            assert_eq!(
                email::destination(&item, HOST).unwrap(),
                format!("{HOST}/?tab=mine")
            );
        }
    }
}

#[test]
fn bilingual_mail_and_telegram_use_a_fresh_long_window_and_only_public_fields() {
    for used in [80, 100] {
        let c = db();
        dollars(&c, 100, used, "first", 0);
        let mut q = runtime("codex", NOW - 2 * HOUR, 77);
        q["quota"]["tiers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"label":"5h","utilization":99,"resetsAt":at(NOW+HOUR).to_rfc3339()}));
        readings(&c, q.clone(), None);
        check(&c);
        let mut item = claim(&c, NOW);
        let s = &item.payload["shares"][0];
        assert_eq!(s["accountReady"], true);
        assert_eq!(s["remainingPercent"], 23);
        assert_eq!(s["observedMs"], NOW - 2 * HOUR);
        assert_eq!(s["accountResetsAtMs"], NOW + 5 * DAY);
        assert_eq!(s["accountWindow"], "seven_day");
        private(&item.payload.to_string());
        let (subject, html, body) = email::render(&item, HOST);
        let (title, telegram) = render(&item, HOST);
        for text in [&subject, &html, &body, &title, &telegram] {
            private(text);
        }
        for text in [&body, &telegram] {
            assert!(
                text.contains("你给自己设的额度") && text.contains("limit you set for yourself")
            );
            assert!(text.contains("账号本周还剩约 23%") && text.contains("weekly quota"));
            assert!(text.contains("别处和其他人的用量") && text.contains("other people"));
            assert!(text.contains("调整我的额度 / Adjust my limit"));
            assert!(text.contains("/?limits=demo"));
            assert!(text.contains(&at(NOW - 2 * HOUR).format("%Y-%m-%d %H:%M UTC").to_string()));
            assert!(text.contains(&at(NOW + 6 * DAY).format("%Y-%m-%d %H:%M UTC").to_string()));
            assert_eq!(text.contains("continue right away"), used == 100);
        }
        q["quota"]["queriedAt"] = json!(NOW);
        q["quota"]["tiers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"label":"30d","utilization":84,"resetsAt":at(NOW+20*DAY).to_rfc3339()}));
        readings(&c, q, None);
        item.payload["shares"] = live(&c, &item).unwrap()["shares"].clone();
        let text = render(&item, HOST).1;
        assert!(text.contains("账号本期还剩约 16%") && text.contains("current 30-day"));
        let mut nearly_full = runtime("codex", NOW, 99);
        nearly_full["quota"]["tiers"][0]["utilization"] = json!(99.7);
        readings(&c, nearly_full, None);
        item.payload["shares"] = live(&c, &item).unwrap()["shares"].clone();
        assert_eq!(item.payload["shares"][0]["remainingPercent"], 1);
        let text = render(&item, HOST).1;
        assert!(text.contains("账号本周还剩约 1%") && text.contains("About 1%"));
        readings(&c, runtime("codex", NOW, 100), None);
        assert!(live(&c, &item).is_none());
    }
}

fn assert_weekly_copy(item: &Claimed, ready: bool) {
    let time = at(NOW).format("%Y-%m-%d %H:%M UTC");
    for text in [email::render(item, HOST).2, render(item, HOST).1] {
        assert!(text.contains(&format!("账号本周还剩约 23%（读数时间 {time}）")));
        assert!(text.contains(&format!(
            "About 23% of the account's weekly quota was left at {time}."
        )));
        assert_eq!(text.contains("马上"), ready);
        assert_eq!(text.contains("right away"), ready);
        assert_eq!(text.contains("需要的话可以调高。"), !ready);
        assert_eq!(text.contains("Raise your limit if you need to."), !ready);
    }
}

#[test]
fn a_full_five_hour_window_changes_only_the_recovery_advice_until_reset() {
    let c = db();
    limit(&c, 100, 100);
    let mut q = runtime("codex", NOW, 77);
    q["quota"]["tiers"].as_array_mut().unwrap().push(json!({
        "label":"5h","scope":"account","utilization":100,"resetsAt":at(NOW+1000).to_rfc3339()
    }));
    readings(&c, q.clone(), Some(runtime("claude", NOW, 77)));
    check(&c);
    let mut item = claim(&c, NOW);
    assert_eq!(item.event_kind, FULL);
    assert_eq!(item.payload["shares"][0]["accountReady"], false);
    assert_weekly_copy(&item, false);

    let later = current_tx(&c, &item, &at(NOW + 1001).to_rfc3339())
        .unwrap()
        .unwrap();
    assert_eq!(later["shares"][0]["accountReady"], true);
    item.payload["shares"] = later["shares"].clone();
    assert_weekly_copy(&item, true);

    for (field, value) in [("scope", "model_family"), ("modelFamily", "opus")] {
        let mut scoped = q.clone();
        scoped["quota"]["tiers"][1][field] = json!(value);
        readings(&c, scoped, None);
        item.payload["shares"] = live(&c, &item).unwrap()["shares"].clone();
        assert_eq!(item.payload["shares"][0]["accountReady"], true);
        assert_weekly_copy(&item, true);
    }
    check(&c);
    assert_eq!(total(&c), 1);
}

#[test]
fn delivery_rechecks_active_account_blocks_on_every_app() {
    let c = db();
    limit(&c, 100, 100);
    readings(&c, runtime("codex", NOW, 77), None);
    check(&c);
    let mut item = claim(&c, NOW);
    assert_eq!(item.payload["shares"][0]["accountReady"], true);
    for (flag, availability) in [
        (true, "available"),
        (false, "short_window_exhausted"),
        (false, "long_window_exhausted"),
        (false, "rate_limited"),
        (false, "quota_exhausted"),
    ] {
        let mut other = runtime("claude", NOW - 1000, 80);
        other["quotaBlocked"] = json!(flag);
        other["quota"]["availability"] = json!(availability);
        for (until, scope, ready) in [
            (None, "account", false),
            (Some(NOW + 1), "five_hour", false),
            (Some(NOW - 1), "account", true),
            (Some(NOW + HOUR), "model_family", true),
        ] {
            other["quota"]["blockedUntil"] = json!(until.map(|ms| at(ms).to_rfc3339()));
            other["quota"]["blockedScope"] = json!(scope);
            readings(&c, runtime("codex", NOW, 77), Some(other.clone()));
            item.payload["shares"] = live(&c, &item).unwrap()["shares"].clone();
            assert_eq!(
                item.payload["shares"][0]["accountReady"], ready,
                "{availability} {scope} {until:?}"
            );
            assert_weekly_copy(&item, ready);
        }
    }
    let mut other = runtime("claude", NOW, 77);
    other["quota"] = Value::Null;
    other["quotaBlocked"] = json!(true);
    readings(&c, runtime("codex", NOW, 77), Some(other));
    assert_eq!(live(&c, &item).unwrap()["shares"][0]["accountReady"], false);

    item.payload["shares"][0]
        .as_object_mut()
        .unwrap()
        .remove("accountReady");
    assert_weekly_copy(&item, false);
    for invalid in [json!("true"), json!(1), Value::Null] {
        item.payload["shares"][0]["accountReady"] = invalid;
        assert_weekly_copy(&item, false);
    }
}

#[test]
fn expired_bad_or_ambiguous_readings_do_not_promise_recovery() {
    let c = db();
    limit(&c, 100, 100);
    check(&c);
    let mut item = claim(&c, NOW);
    let mut failed = runtime("codex", NOW, 77);
    failed["quota"]["status"] = json!("error");
    let mut other = runtime("claude", NOW, 100);
    other["accountEmail"] = json!("different@example.com");
    for (q, second) in [
        (runtime("codex", NOW - 2 * HOUR - 1, 77), None),
        (runtime("codex", NOW - 2 * HOUR - 60_000, 77), None),
        (failed, None),
        (runtime("codex", NOW, 77), Some(other)),
        (runtime("codex", NOW, 77), Some(runtime("claude", NOW, 30))),
    ] {
        readings(&c, q, second);
        let current = live(&c, &item).unwrap();
        let s = &current["shares"][0];
        assert_eq!(s["accountReady"], false);
        assert_eq!(s.get("accountWindow"), Some(&Value::Null));
        assert!(s.get("remainingPercent").is_none() && s.get("observedMs").is_none());
        item.payload["shares"] = current["shares"].clone();
        let text = render(&item, HOST).1;
        assert!(text.contains("账号余量暂时读不到") && text.contains("can't be read right now"));
        assert!(!text.contains('%') && !text.contains("马上") && !text.contains("right away"));
    }
    readings(
        &c,
        runtime("codex", NOW, 77),
        Some(runtime("claude", NOW - 1000, 95)),
    );
    assert_eq!(
        live(&c, &item).unwrap()["shares"][0]["remainingPercent"],
        23
    );
    // A provider rebind may arrive before its matching runtime reading.
    let providers = json!({"codex":[{"id":"p","name":"demo","app":"codex",
        "accountEmail":"replacement@example.com","providerType":"codex_oauth"}]});
    c.execute(
        "UPDATE shares SET app_providers_json=?1",
        params![providers.to_string()],
    )
    .unwrap();
    readings(&c, runtime("codex", NOW, 77), None);
    assert_eq!(
        live(&c, &item).unwrap()["shares"][0].get("accountWindow"),
        Some(&Value::Null)
    );
}

#[test]
fn account_at_capacity_blocks_both_tiers_but_custom_and_codebuddy_omit_the_sentence() {
    let c = db();
    readings(&c, runtime("codex", NOW, 100), None);
    for used in [80, 100] {
        limit(&c, 100, used);
        check(&c);
    }
    assert_eq!(total(&c), 0);
    c.execute(
        "UPDATE shares SET market_source_json=?1",
        params![json!({"profile":"demo.custom_http"}).to_string()],
    )
    .unwrap();
    check(&c);
    let mut item = claim(&c, NOW);
    let mut q = runtime("codex", NOW, 100);
    q["providerType"] = json!("codebuddy");
    readings(&c, q, None);
    c.execute("UPDATE shares SET market_source_json=NULL", [])
        .unwrap();
    for shares in [
        item.payload["shares"].clone(),
        live(&c, &item).unwrap()["shares"].clone(),
    ] {
        assert!(shares[0].get("accountWindow").is_none());
        item.payload["shares"] = shares;
        let text = render(&item, HOST).1;
        assert!(!text.contains("账号") && !text.contains("account"));
    }
}

#[test]
fn metadata_failure_leaves_the_invited_persons_notice_intact() {
    #[derive(Clone, Default)]
    struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let c = db();
    limit(&c, 100, 80);
    let mut peer = tokens(800_000);
    peer["email"] = json!("peer@example.com");
    c.execute(
        "UPDATE shares SET app_runtimes_json='{sk-private 192.0.2.1 owner@example.com', user_grants_json=json_set(user_grants_json,
        '$.\"peer@example.com\"',json(?1))",
        params![peer.to_string()],
    )
    .unwrap();
    let log = Capture::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || check(&c));
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert_eq!(
        text.matches("Share owner limit notice check deferred")
            .count(),
        1
    );
    private(&text);
    assert!(!text.contains("demo-share"));
    assert_eq!(total(&c), 0);
    assert_eq!(
        feed_tx(&c, "peer", None).unwrap().items[0].audience,
        "buyer"
    );
    let item = claim(&c, NOW);
    assert_eq!(item.recipient_user_id, "peer");
    assert!(render(&item, HOST).1.contains("请联系主人"));
}

#[test]
fn idle_or_duplicate_checks_do_not_read_descriptors_or_request_logs() {
    let mut c = db();
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    c.query_log = Some(log.clone());
    for used in [79, 80, 81] {
        limit(&c, 100, used);
        log.lock().unwrap().clear();
        check(&c);
        let queries = std::mem::take(&mut *log.lock().unwrap()).join("\n");
        assert!(!queries.contains("share_request_logs"));
        assert_eq!(
            queries.contains("idx_market_notification_outbox_service"),
            used >= 80
        );
        assert_eq!(queries.contains("app_runtimes_json"), used == 80);
    }
}
