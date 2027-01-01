use super::*;

mod free_users;
mod own;

const NOW: i64 = 1_798_761_600_000;
const GUEST: &str = "guest@example.test";

fn at(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap()
}

fn grant(created: i64) -> Value {
    json!({"email":GUEST,"role":"shareto","active":true,"manager":"manual","createdAtMs":created})
}

fn put(c: &Connection, id: &str, g: &Value, synced: i64) {
    c.execute("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,subdomain,
        owner_email,shared_with_emails_json,app_type,provider_id,enabled_claude,bindings_json,
        token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at,user_grants_json)
        VALUES(?1,?1,'desk','name@example.test',?1,'owner@example.test','[]','claude','p',1,
        '{}',0,0,0,'active','a','2030-01-01T00:00:00Z',?2,?3)
        ON CONFLICT(share_id) DO UPDATE SET user_grants_json=excluded.user_grants_json,updated_at=excluded.updated_at",
        params![id,at(synced).to_rfc3339(),json!({(GUEST):g}).to_string()]).unwrap();
}

fn seed(c: &Connection) {
    c.execute_batch("INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES('owner','owner@example.test','a','a','a'),('guest','guest@example.test','a','a','a');
        INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,owner_email)
        VALUES('desk','desk','linux','1','a','a','fixture','owner@example.test');").unwrap();
}

fn fixture() -> Connection {
    let c = crate::test_support::database().unwrap();
    seed(&c);
    put(&c, "alpha", &grant(NOW), NOW);
    c
}

#[test]
fn only_verified_manual_non_owner_grants_and_no_idle_history_query() {
    let mut c = fixture();
    for statement in [
        "UPDATE users SET email_verified_at=NULL WHERE id='guest'",
        "UPDATE users SET status='disabled' WHERE id='guest'",
        "UPDATE shares SET owner_email='Guest@Example.test'",
        "UPDATE shares SET user_grants_json=json_set(user_grants_json,'$.\"guest@example.test\".email','other@example.test')",
        "UPDATE shares SET share_status='deleted'",
        "DELETE FROM users WHERE id='guest'",
    ] {
        c.execute_batch("SAVEPOINT change").unwrap();
        c.execute_batch(statement).unwrap();
        assert!(scan_tx(&c, NOW, None).unwrap().is_empty());
        c.execute_batch("ROLLBACK TO change; RELEASE change")
            .unwrap();
    }
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    for (role, manager) in [
        ("token_market", "manual"),
        ("token_market_paused", "manual"),
        ("owner", "owner"),
        ("shareto", "routerShareMarket"),
    ] {
        let mut g = grant(NOW);
        g["role"] = json!(role);
        g["manager"] = json!(manager);
        put(&c, "alpha", &g, NOW);
        c.query_log = Some(log.clone());
        Monitor::default().tick(&c, at(NOW)).unwrap();
        let queries = std::mem::take(&mut *log.lock().unwrap());
        assert_eq!(queries.len(), 1);
        assert!(queries[0].contains("FROM shares"));
        c.query_log = None;
    }
}

#[test]
fn only_the_last_continuous_five_minutes_count_including_pending_and_expiry() {
    let c = fixture();
    let mut m = Monitor::default();
    let mut check = |offset, usable, stable| {
        let now = NOW + offset;
        let access = scan_tx(&c, now, None).unwrap();
        assert_eq!(access[0].usable, usable);
        m.observe(&access, now);
        assert_eq!(m.stable_since(&access[0], now).is_some(), stable);
    };
    check(0, true, false);
    check(299_999, true, false);
    let mut g = grant(NOW);
    g["pendingValueQuota"] = json!({"policy":{},"effectiveFromMs":NOW+DAY,"retainAccess":false});
    put(&c, "alpha", &g, NOW);
    check(300_000, false, false);
    g["pendingValueQuota"]["retainAccess"] = json!(true);
    put(&c, "alpha", &g, NOW);
    check(420_000, true, false);
    check(719_999, true, false);
    check(720_000, true, true);
    g["policy"] = json!({"expiresAt":NOW+720_001});
    put(&c, "alpha", &g, NOW);
    check(720_001, false, false);
    check(1_020_001, false, true);
    c.execute("UPDATE shares SET free_access=1", []).unwrap();
    check(1_080_001, false, false);
}

fn revoked(created: i64, ended: i64) -> Value {
    let mut g = grant(created);
    g["active"] = json!(false);
    g["revokedAtMs"] = json!(ended);
    g
}

#[test]
fn the_first_notice_needs_a_recent_change_not_a_recent_usage_update() {
    let c = fixture();
    let mut old = grant(NOW - DAY - 1);
    old["updatedAtMs"] = json!(NOW);
    let mut expired = grant(NOW - DAY);
    expired["policy"] = json!({"expiresAt":NOW});
    let mut pending = old.clone();
    pending["pendingValueQuota"] =
        json!({"policy":{},"effectiveFromMs":NOW+DAY,"retainAccess":false});
    for (g, expected) in [
        (old, false),
        (pending, false),
        (grant(NOW + 60_000), true),
        (grant(NOW - DAY), true),
        (expired, true),
        (revoked(NOW - DAY, NOW), true),
        (revoked(NOW - DAY, NOW + 60_000), true),
        (revoked(NOW - 100, NOW), false),
        (revoked(NOW - 3 * DAY, NOW - DAY - 1), false),
        (revoked(0, NOW), false),
    ] {
        put(&c, "alpha", &g, NOW);
        assert_eq!(scan_tx(&c, NOW, None).unwrap()[0].due(None, NOW), expected);
    }
}

fn history_row(c: &Connection, when: i64, kind: &str) {
    enqueue_user_notification_tx(
        c,
        "buyer",
        "guest",
        kind,
        "share_access",
        "alpha",
        &format!("change:{when}"),
        json!({"shares":[{"id":"alpha"},{"id":"beta"}]}),
        &at(when).to_rfc3339(),
    )
    .unwrap();
    c.execute(
        "UPDATE market_notification_outbox SET status='sent' WHERE status='queued'",
        [],
    )
    .unwrap();
}

#[test]
fn history_is_per_share_in_a_group_and_the_limit_is_rolling() {
    let c = fixture();
    put(&c, "beta", &grant(NOW - 4 * DAY), NOW);
    let access = scan_tx(&c, NOW, None).unwrap();
    for (index, kind) in [GRANTED, ENDED, GRANTED, ENDED].iter().enumerate() {
        history_row(&c, NOW - 4_000_000 + index as i64 * 600_000, kind);
        let history = history_tx(&c, NOW).unwrap();
        for a in &access {
            assert_eq!(a.due(history.get(&a.key()), NOW), index == 1);
        }
    }
    let history = history_tx(&c, NOW - 4_000_000 + DAY).unwrap();
    for a in &access {
        assert!(a.due(history.get(&a.key()), NOW));
    }
    c.execute_batch(
        "UPDATE market_notification_outbox SET delivered_channels='superseded'
        WHERE event_kind='share_access_ended'",
    )
    .unwrap();
    let history = history_tx(&c, NOW).unwrap();
    assert!(!access[0].due(history.get(&access[0].key()), NOW));
    c.execute_batch("UPDATE market_notification_outbox SET read_at='a' WHERE rowid=(SELECT max(rowid) FROM market_notification_outbox)").unwrap();
    assert!(access[0].due(history_tx(&c, NOW).unwrap().get(&access[0].key()), NOW));
}

fn tick(m: &mut Monitor, c: &Connection, ms: i64) {
    m.tick(c, at(ms)).unwrap();
}

fn count(c: &Connection, kind: &str) -> i64 {
    c.query_row("SELECT count(*) FROM market_notification_outbox WHERE event_kind=?1
        AND object_kind='share_access' AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)",
        params![kind], |r|r.get(0)).unwrap()
}

#[test]
fn merged_notices_survive_restart_and_only_follow_real_changes() {
    let c = fixture();
    put(&c, "beta", &grant(NOW), NOW);
    put(&c, "old", &grant(NOW - 5 * DAY), NOW);
    put(&c, "free", &grant(NOW), NOW);
    put(&c, "broken", &grant(NOW), NOW);
    c.execute_batch(
        "UPDATE shares SET free_access=1 WHERE share_id='free';
        UPDATE shares SET user_grants_json='{' WHERE share_id='broken'",
    )
    .unwrap();
    let mut m = Monitor::default();
    tick(&mut m, &c, NOW);
    tick(&mut m, &c, NOW + 299_999);
    assert_eq!(count(&c, GRANTED), 0);
    tick(&mut m, &c, NOW + 300_000);
    let page = feed_tx(&c, "guest", None).unwrap();
    assert_eq!(page.unread, 1);
    let p = &page.items[0].payload;
    assert_eq!(p["shares"][0]["name"], "alpha");
    assert_eq!(p["shares"][1]["name"], "beta");
    assert_eq!(p["shares"].as_array().unwrap().len(), 2);
    assert!(!p.to_string().contains('@'));
    assert_eq!(feed_tx(&c, "owner", None).unwrap().unread, 0);
    c.execute("UPDATE market_notification_outbox SET status='sent'", [])
        .unwrap();

    let mut m = Monitor::default();
    tick(&mut m, &c, NOW + 400_000);
    tick(&mut m, &c, NOW + 700_000);
    assert_eq!(count(&c, GRANTED), 1);
    put(&c, "alpha", &revoked(NOW, NOW + 710_000), NOW);
    tick(&mut m, &c, NOW + 710_000);
    put(&c, "alpha", &grant(NOW), NOW);
    tick(&mut m, &c, NOW + 830_000);
    tick(&mut m, &c, NOW + 1_130_000);
    assert_eq!(count(&c, ENDED), 0);

    let mut expired = grant(NOW);
    expired["policy"] = json!({"expiresAt":NOW+1_200_000});
    put(&c, "alpha", &expired, NOW);
    put(&c, "beta", &revoked(NOW, NOW + 1_200_000), NOW);
    tick(&mut m, &c, NOW + 1_200_000);
    tick(&mut m, &c, NOW + 1_500_000);
    assert_eq!(count(&c, ENDED), 1);
    let ended = &feed_tx(&c, "guest", None).unwrap().items[0].payload["shares"];
    assert_eq!(ended[0]["expired"], true);
    assert_eq!(ended[1]["expired"], false);
    c.execute("UPDATE market_notification_outbox SET read_at='a'", [])
        .unwrap();
    expired["policy"]["expiresAt"] = json!(NOW + DAY);
    put(&c, "alpha", &expired, NOW);
    tick(&mut m, &c, NOW + 1_600_000);
    tick(&mut m, &c, NOW + 1_900_000);
    assert_eq!(count(&c, GRANTED), 2);
}

#[test]
fn no_unregistered_bell_but_registration_can_catch_up_and_market_conversion_stays_silent() {
    let c = fixture();
    c.execute("DELETE FROM users WHERE id='guest'", []).unwrap();
    let mut m = Monitor::default();
    for t in [NOW, NOW + DAY - 120_000] {
        tick(&mut m, &c, t);
    }
    assert_eq!(count(&c, GRANTED), 0);
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES('registered',?1,'a','a','a')",
        params![GUEST],
    )
    .unwrap();
    tick(&mut m, &c, NOW + DAY - 60_000);
    tick(&mut m, &c, NOW + DAY + 240_000);
    assert_eq!(feed_tx(&c, "registered", None).unwrap().unread, 1);
    for sql in [
        "UPDATE shares SET share_status='paused'",
        "UPDATE shares SET share_status='offline'",
        "UPDATE shares SET user_grants_json=replace(user_grants_json,'manual','routerShareMarket')",
        "DELETE FROM shares",
    ] {
        c.execute(sql, []).unwrap();
        tick(&mut m, &c, NOW + 2 * DAY);
        tick(&mut m, &c, NOW + 2 * DAY + 300_000);
        assert_eq!(count(&c, ENDED), 0);
    }
}

#[test]
fn failed_pass_retries_without_rolling_back_other_notices() {
    let c = fixture();
    let mut m = Monitor::default();
    tick(&mut m, &c, NOW);
    c.execute_batch(
        "CREATE TRIGGER fail_access BEFORE INSERT ON market_notification_outbox
       WHEN NEW.object_kind='share_access' BEGIN SELECT RAISE(ABORT,'defer'); END",
    )
    .unwrap();
    assert!(m.tick(&c, at(NOW + 300_000)).is_err());
    enqueue_user_notification_tx(
        &c,
        "buyer",
        "guest",
        "share_account_ok",
        "share_account",
        "desk",
        "other",
        json!({}),
        &at(NOW).to_rfc3339(),
    )
    .unwrap();
    c.execute_batch("DROP TRIGGER fail_access").unwrap();
    tick(&mut m, &c, NOW + 360_000);
    assert_eq!(feed_tx(&c, "guest", None).unwrap().unread, 2);
}

fn dollars_grant(limit: i64, period: &str) -> Value {
    let mut g = grant(NOW - 3 * DAY);
    g["policy"] = json!({"tokenPeriod":period,"valueQuota":{
        "limitUsdMicros":(limit*1_000_000).to_string(),"tariffPolicyId":"api-equivalent-v1"}});
    g["valueMetering"] = json!({"quotaPolicyEpoch":"epoch","valueMeteredFromMs":0,
        "effectiveFromMs":0,"pricingRevision":"revision"});
    if period == "accountReset" {
        g["accountQuotaCycle"] = cycle();
    }
    g
}

fn cycle() -> Value {
    json!({"streamIncarnation":"first","sourceRef":"private@example.test","sourceEpoch":1,
        "bucketId":"bucket","cycleId":"cycle","cycleSequence":1,"cycleRevision":1,
        "startsAtMs":NOW-DAY,"endsAtMs":NOW+6*DAY,"observedAtMs":NOW,
        "basis":"upstreamWindow","eventId":"event"})
}

fn projection(period: &str, limit: i64, used: i64) -> Value {
    let (id, start, end) = match period {
        "accountReset" => (
            "account:private@example.test:1:bucket:cycle".to_string(),
            NOW - DAY,
            Some(NOW + 6 * DAY),
        ),
        "day" => (format!("Day:{NOW}:{}", NOW + DAY), NOW, Some(NOW + DAY)),
        _ => ("Lifetime:0:0".into(), 0, None),
    };
    let used = (i128::from(used) * crate::share_value_pricing::PICOS_PER_USD).to_string();
    json!({"email":GUEST,"policyEpoch":"epoch","windowId":id,"windowStartsAtMs":start,
        "resetsAtMs":end,"meteredFromMs":0,"activePricingRevision":"revision",
        "usagePricingRevisionsDigest":"digest","usageWatermark":1,
        "limitUsdMicros":(limit*1_000_000).to_string(),"usedPicos":used,"observedPicos":used,
        "manualOffsetPicos":"0","pendingRiskPicos":"50000000000000","meteringStatus":"pending",
        "syncedAtMs":NOW})
}

fn project(c: &Connection, status: &Value) {
    c.execute("INSERT OR REPLACE INTO share_value_quota_projections VALUES('desk','alpha',?1,?2,?3,1,?4,?5)",
        params![GUEST,status["policyEpoch"].as_str(),status["windowId"].as_str(),
                status.to_string(),status["syncedAtMs"].as_i64()]).unwrap();
}

#[test]
fn usd_account_window_uses_only_confirmed_spend_and_never_leaks_the_source() {
    let c = fixture();
    put(&c, "alpha", &dollars_grant(100, "accountReset"), NOW - DAY);
    for (used, low, full) in [
        (79, 0, 0),
        (80, 1, 0),
        (80, 1, 0),
        (100, 1, 1),
        (105, 1, 1),
        (81, 1, 1),
    ] {
        project(&c, &projection("accountReset", 100, used));
        tick(&mut Monitor::default(), &c, NOW);
        assert_eq!((count(&c, LOW), count(&c, FULL)), (low, full));
    }
    let rows = feed_tx(&c, "guest", None).unwrap().items;
    for item in rows {
        assert_eq!(item.payload["shares"][0]["resetsAtMs"], NOW + 6 * DAY);
        assert!(!item.payload.to_string().contains('@'));
    }
    let leaked: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM market_notification_outbox WHERE instr(dedupe_key,'@')>0)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!leaked);
    put(&c, "alpha", &dollars_grant(200, "accountReset"), NOW);
    for (used, low, full) in [(100, 1, 1), (160, 2, 1), (200, 2, 2)] {
        project(&c, &projection("accountReset", 200, used));
        tick(&mut Monitor::default(), &c, NOW);
        assert_eq!((count(&c, LOW), count(&c, FULL)), (low, full));
    }
}

#[test]
fn direct_exhaustion_never_backfills_low_and_daily_only_reports_exhaustion() {
    for period in ["day", "lifetime"] {
        let c = fixture();
        put(&c, "alpha", &dollars_grant(100, period), NOW);
        if period == "day" {
            project(&c, &projection(period, 100, 99));
            tick(&mut Monitor::default(), &c, NOW);
            assert_eq!(count(&c, LOW), 0);
        }
        for used in [100, 99, 100] {
            project(&c, &projection(period, 100, used));
            tick(&mut Monitor::default(), &c, NOW);
            assert_eq!((count(&c, LOW), count(&c, FULL)), (0, 1));
        }
    }
}

#[test]
fn missing_stale_blocked_mismatched_and_expired_projections_are_not_evidence() {
    let c = fixture();
    let mut g = dollars_grant(100, "accountReset");
    put(&c, "alpha", &g, NOW);
    tick(&mut Monitor::default(), &c, NOW);
    for (field, bad) in [
        ("windowId", json!("old")),
        ("windowStartsAtMs", json!(NOW - 2 * DAY)),
        ("policyEpoch", json!("old")),
        ("syncedAtMs", json!(NOW - 300_001)),
        ("meteringStatus", json!("blocked")),
        ("limitUsdMicros", json!("123")),
        ("observedPicos", json!("12")),
    ] {
        let mut p = projection("accountReset", 100, 80);
        p[field] = bad;
        project(&c, &p);
        tick(&mut Monitor::default(), &c, NOW);
        assert_eq!(count(&c, LOW), 0, "{field}");
    }
    let mut p = projection("accountReset", 100, 80);
    p["syncedAtMs"] = json!(NOW + 6 * DAY);
    project(&c, &p);
    tick(&mut Monitor::default(), &c, NOW + 6 * DAY);
    g["accountQuotaCycle"] = Value::Null;
    put(&c, "alpha", &g, NOW);
    project(&c, &projection("accountReset", 100, 80));
    tick(&mut Monitor::default(), &c, NOW);
    assert_eq!(count(&c, LOW), 0);
}

fn tokens(used: u64) -> Value {
    let mut g = grant(NOW - 2 * DAY);
    g["policy"] = json!({"tokenLimit":1_000_000});
    g["usage"] = json!({"lifetime":{"tokensUsed":used,"startedAtMs":0}});
    g
}

#[test]
fn token_notices_require_current_synced_buckets_and_positive_active_limits() {
    let c = fixture();
    let mut g = tokens(800_000);
    put(&c, "alpha", &g, NOW - 300_001);
    tick(&mut Monitor::default(), &c, NOW);
    for (k, bad) in [
        ("active", json!(false)),
        ("policy", json!({"tokenLimit":0})),
        (
            "usage",
            json!({"lifetime":{"startedAtMs":123,"tokensUsed":1_000_000}}),
        ),
    ] {
        let mut stale = g.clone();
        stale[k] = bad;
        put(&c, "alpha", &stale, NOW);
        tick(&mut Monitor::default(), &c, NOW);
    }
    assert_eq!((count(&c, LOW), count(&c, FULL)), (0, 0));
    put(&c, "alpha", &g, NOW - 300_000);
    tick(&mut Monitor::default(), &c, NOW);
    assert_eq!(count(&c, LOW), 1);
    g["policy"]["tokenPeriod"] = json!("accountReset");
    g["accountQuotaCycle"] = cycle();
    g["usageQuota"] = json!({"effectiveTokensUsed":1_000_000,"period":"accountReset",
        "windowStartsAtMs":NOW-DAY,"windowEndsAtMs":NOW+6*DAY});
    put(&c, "alpha", &g, NOW);
    tick(&mut Monitor::default(), &c, NOW);
    assert_eq!(count(&c, FULL), 1);
    let mut g = tokens(800_000);
    g["policy"]["tokenPeriod"] = json!("day");
    g["usage"]["day"] = json!({"startedAtMs":NOW-DAY,"tokensUsed":1_000_000});
    put(&c, "alpha", &g, NOW);
    tick(&mut Monitor::default(), &c, NOW);
    assert_eq!(count(&c, FULL), 1);
    g["usage"]["day"]["startedAtMs"] = json!(NOW);
    put(&c, "alpha", &g, NOW);
    tick(&mut Monitor::default(), &c, NOW);
    assert_eq!(count(&c, FULL), 2);
}

fn rebased_tokens(observed_at_rebase: u64, target: u64, additional: u64) -> Value {
    let effective = target + additional;
    let mut g = tokens(effective);
    g["usageRebase"] = json!({"period":"lifetime","observedTokensAtRebase":observed_at_rebase,
        "targetTokens":target,"appliedAtMs":NOW});
    g["usageQuota"] = json!({"period":"lifetime","rebaseApplies":true,
        "observedTokensUsed":observed_at_rebase + additional,"effectiveTokensUsed":effective});
    g
}

#[test]
fn manual_token_notices_follow_the_owners_corrections() {
    let c = fixture();
    let mut m = Monitor::default();
    put(&c, "alpha", &rebased_tokens(1_000_000, 0, 0), NOW);
    tick(&mut m, &c, NOW);
    assert_eq!((count(&c, LOW), count(&c, FULL)), (0, 0));

    put(&c, "alpha", &rebased_tokens(0, 850_000, 0), NOW);
    tick(&mut m, &c, NOW);
    assert_eq!((count(&c, LOW), count(&c, FULL)), (1, 0));
    let low = claim(&c, NOW);
    assert_eq!(low.event_kind, LOW);
    assert_eq!(low.payload["shares"][0]["used"], "850000");
    let notice = market_copy::notice(&low, HOST).unwrap();
    assert!(notice.intro.contains("已用 850K tokens / 1M tokens"));

    put(&c, "alpha", &rebased_tokens(0, 1_000_000, 0), NOW);
    tick(&mut m, &c, NOW);
    assert_eq!((count(&c, LOW), count(&c, FULL)), (1, 1));
    let full = claim(&c, NOW);
    assert_eq!(full.event_kind, FULL);
    assert_eq!(full.payload["shares"][0]["used"], "1000000");
}

#[test]
fn new_usage_after_a_correction_crosses_the_threshold_only_at_eighty_percent() {
    let c = fixture();
    let mut m = Monitor::default();
    put(&c, "alpha", &rebased_tokens(0, 700_000, 50_000), NOW);
    tick(&mut m, &c, NOW);
    assert_eq!((count(&c, LOW), count(&c, FULL)), (0, 0));

    put(&c, "alpha", &rebased_tokens(0, 700_000, 100_000), NOW + 1);
    tick(&mut m, &c, NOW + 1);
    assert_eq!((count(&c, LOW), count(&c, FULL)), (1, 0));
    let low = claim(&c, NOW + 1);
    assert_eq!(low.event_kind, LOW);
    assert_eq!(low.payload["shares"][0]["used"], "800000");
}

#[test]
fn clearing_usage_supersedes_queued_exhaustion() {
    let c = fixture();
    put(&c, "alpha", &tokens(1_000_000), NOW);
    tick(&mut Monitor::default(), &c, NOW);
    let full = claim(&c, NOW);
    assert_eq!(full.event_kind, FULL);
    assert!(notice_current_tx(&c, &full, &at(NOW).to_rfc3339()).unwrap());

    put(&c, "alpha", &rebased_tokens(1_000_000, 0, 0), NOW + 1);
    supersede(&c, &full, NOW + 1);
    assert_eq!(count(&c, FULL), 0);
}

#[test]
fn future_fixed_anchor_skips_only_that_grant_in_the_same_tick() {
    let c = fixture();
    let anchor = NOW + DAY;
    let mut future = tokens(1_000_000);
    future["policy"]["tokenPeriod"] = json!("sevenDays");
    future["policy"]["tokenPeriodAnchorAtMs"] = json!(anchor);
    // Counting backwards from the first anchor would invent a full window.
    future["usage"]["anchored"] = json!({"period":"sevenDays","anchorAtMs":anchor,
        "startedAtMs":anchor - 7 * DAY,"tokensUsed":1_000_000});
    let mut peer = tokens(800_000);
    peer["email"] = json!("peer@example.test");
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
         VALUES('peer','peer@example.test','a','a','a')",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE shares SET user_grants_json=?1 WHERE share_id='alpha'",
        params![json!({(GUEST):future,"peer@example.test":peer}).to_string()],
    )
    .unwrap();
    tick(&mut Monitor::default(), &c, NOW);
    assert_eq!((count(&c, LOW), count(&c, FULL)), (1, 0));
    assert_eq!(claim(&c, NOW).recipient_user_id, "peer");
}

#[test]
fn rentals_and_manual_grants_keep_the_same_integer_thresholds() {
    use crate::share_market::rentals::quota_notice_kind;
    assert_eq!(quota_notice_kind(80, 101), None);
    assert_eq!(quota_notice_kind(81, 101), Some(LOW));
    assert_eq!(quota_notice_kind(101, 101), Some(FULL));
}

#[test]
fn mismatched_account_token_projection_and_bad_share_clock_do_not_block_peers() {
    let c = fixture();
    let mut g = tokens(1_000_000);
    g["policy"]["tokenPeriod"] = json!("accountReset");
    g["accountQuotaCycle"] = cycle();
    g["usageQuota"] = json!({"effectiveTokensUsed":1_000_000,"period":"accountReset",
        "windowStartsAtMs":NOW-8*DAY,"windowEndsAtMs":NOW-DAY});
    put(&c, "alpha", &g, NOW);
    put(&c, "beta", &tokens(1_000_000), NOW);
    c.execute(
        "UPDATE shares SET updated_at='bad' WHERE share_id='beta'",
        [],
    )
    .unwrap();
    put(&c, "gamma", &tokens(800_000), NOW);
    tick(&mut Monitor::default(), &c, NOW);
    assert_eq!((count(&c, LOW), count(&c, FULL)), (1, 0));
}

fn claim(c: &Connection, ms: i64) -> Claimed {
    claim_tx(c, "worker", &at(ms).to_rfc3339())
        .unwrap()
        .remove(0)
}

fn supersede(c: &Connection, item: &Claimed, ms: i64) {
    let stamp = at(ms).to_rfc3339();
    let reason = delivery::skip_obsolete_tx(c, item, &stamp, true)
        .unwrap()
        .unwrap();
    assert_eq!(reason, "superseded");
    finish_tx(c, item, &Ok(reason.into()), &stamp).unwrap();
}

#[test]
fn each_recheck_keeps_only_current_grants_and_unseen_changes_do_not_become_history() {
    let c = fixture();
    put(&c, "beta", &grant(NOW), NOW);
    let mut m = Monitor::default();
    let now = NOW + 300_000;
    tick(&mut m, &c, NOW);
    tick(&mut m, &c, now);
    let item = claim(&c, now);
    assert_eq!(delivery::purpose(&item), Some(OBJECT));
    put(&c, "alpha", &revoked(NOW, now), now);
    let p = current_tx(&c, &item, &at(now).to_rfc3339())
        .unwrap()
        .unwrap();
    assert_eq!(p["shares"].as_array().unwrap().len(), 1);
    assert_eq!(p["shares"][0]["id"], "beta");
    let bell = feed_tx(&c, "guest", None).unwrap();
    assert_eq!(bell.items[0].object_id, "beta");
    assert_eq!(bell.items[0].payload["shares"], p["shares"]);
    assert!(
        !history_tx(&c, now)
            .unwrap()
            .contains_key(&("guest".into(), "alpha".into()))
    );
    put(&c, "alpha", &grant(NOW), now);
    assert_eq!(
        current_tx(&c, &item, &at(now).to_rfc3339())
            .unwrap()
            .unwrap()["shares"],
        p["shares"]
    );
    put(&c, "alpha", &revoked(NOW, now), now);
    c.execute("UPDATE shares SET free_access=1 WHERE share_id='beta'", [])
        .unwrap();
    supersede(&c, &item, now);
    assert_eq!(feed_tx(&c, "guest", None).unwrap().unread, 0);
    assert!(history_tx(&c, now).unwrap().is_empty());
    tick(&mut m, &c, now + 60_000);
    tick(&mut m, &c, now + 360_000);
    assert_eq!(count(&c, ENDED), 0);
    put(&c, "alpha", &grant(NOW), now);
    tick(&mut m, &c, now + 420_000);
    tick(&mut m, &c, now + 720_000);
    assert_eq!(count(&c, GRANTED), 1);
}

#[test]
fn restored_or_transferred_access_and_unverified_recipients_cancel_queued_endings() {
    let c = fixture();
    put(&c, "alpha", &revoked(NOW - 2 * DAY, NOW), NOW);
    let mut m = Monitor::default();
    tick(&mut m, &c, NOW);
    tick(&mut m, &c, NOW + 300_000);
    let item = claim(&c, NOW + 300_000);
    let time = &at(NOW + 300_000).to_rfc3339();
    assert_eq!(item.event_kind, ENDED);
    assert!(notice_current_tx(&c, &item, time).unwrap());
    put(&c, "alpha", &grant(NOW - 2 * DAY), NOW);
    assert!(!notice_current_tx(&c, &item, time).unwrap());
    let mut market = revoked(NOW - 2 * DAY, NOW);
    market["manager"] = json!("routerShareMarket");
    put(&c, "alpha", &market, NOW);
    assert!(!notice_current_tx(&c, &item, time).unwrap());
    put(&c, "alpha", &revoked(NOW - 2 * DAY, NOW), NOW);
    c.execute("UPDATE users SET email_verified_at=NULL", [])
        .unwrap();
    supersede(&c, &item, NOW + 300_000);
    assert_eq!(count(&c, ENDED), 0);
}

#[test]
fn stale_quota_tier_limit_and_window_are_dropped_and_an_unseen_alert_can_return() {
    let c = fixture();
    let mut m = Monitor::default();
    let stamp = &at(NOW).to_rfc3339();
    put(&c, "alpha", &tokens(800_000), NOW);
    tick(&mut m, &c, NOW);
    let low = claim(&c, NOW);
    assert!(notice_current_tx(&c, &low, stamp).unwrap());
    put(&c, "alpha", &tokens(1_000_000), NOW);
    supersede(&c, &low, NOW);
    tick(&mut m, &c, NOW);
    let full = claim(&c, NOW);
    assert_eq!(full.event_kind, FULL);
    assert!(notice_current_tx(&c, &full, stamp).unwrap());
    let mut changed = tokens(2_000_000);
    changed["policy"]["tokenLimit"] = json!(2_000_000);
    put(&c, "alpha", &changed, NOW);
    assert!(!notice_current_tx(&c, &full, stamp).unwrap());
    changed["policy"] = json!({"tokenLimit":1_000_000,"tokenPeriod":"day"});
    changed["usage"]["day"] = json!({"startedAtMs":NOW,"tokensUsed":1_000_000});
    put(&c, "alpha", &changed, NOW);
    assert!(!notice_current_tx(&c, &full, stamp).unwrap());
    put(&c, "alpha", &tokens(800_000), NOW);
    supersede(&c, &full, NOW);
    tick(&mut m, &c, NOW);
    let next = claim(&c, NOW);
    assert_eq!(next.event_kind, LOW);
    assert_ne!(next.id, low.id);
    assert_eq!(feed_tx(&c, "guest", None).unwrap().unread, 1);
    c.execute("DELETE FROM shares", []).unwrap();
    assert!(!notice_current_tx(&c, &next, stamp).unwrap());
}

#[test]
fn a_rental_with_the_same_event_kind_never_uses_manual_access() {
    let c = fixture();
    put(&c, "alpha", &tokens(800_000), NOW);
    tick(&mut Monitor::default(), &c, NOW);
    let manual = claim(&c, NOW);
    enqueue_user_notification_tx(
        &c,
        "buyer",
        "guest",
        LOW,
        "share_subscription",
        "alpha",
        "rental",
        json!({"notificationObjectKind":"share_access","subscriptionId":"alpha","share":"alpha"}),
        &at(NOW).to_rfc3339(),
    )
    .unwrap();
    let rental = claim(&c, NOW);
    assert_eq!(delivery::purpose(&manual), Some(OBJECT));
    assert_eq!(delivery::purpose(&rental), Some("share_quota_notice"));
    assert!(!notice_current_tx(&c, &rental, &at(NOW).to_rfc3339()).unwrap());
    assert_ne!(
        delivery::semantic_key(&manual, OBJECT),
        delivery::semantic_key(&rental, "share_quota_notice")
    );
}

const HOST: &str = "https://dashboard.example.test";

fn example(kind: &str, shares: Value) -> Claimed {
    Claimed {
        id: "event".into(),
        recipient_user_id: "guest".into(),
        event_kind: kind.into(),
        attempts: 1,
        payload: json!({"notificationObjectKind":"share_access","shares":shares}),
    }
}

#[test]
fn bilingual_copy_uses_validated_subdomains_utc_and_the_correct_dashboard_destination() {
    let c = fixture();
    let mut g = dollars_grant(700, "accountReset");
    g["policy"]["expiresAt"] = json!(NOW + DAY);
    put(&c, "alpha", &g, NOW);
    let access = scan_tx(&c, NOW, None).unwrap();
    let mut share = access[0].change(NOW);
    let item = example(GRANTED, json!([share]));
    let (subject, html, text) = render_email(&item, HOST);
    assert!(subject.contains("你可以使用 alpha 了 / You can now use alpha"));
    for s in [&html, &text] {
        assert!(s.contains("Share 的主人给你开通了使用权限。用你自己的 API Key 就能调用。额度：每个账号周期 $700。有效期到 2027-01-02 00:00 UTC。"));
        assert!(s.contains("Valid until 2027-01-02 00:00 UTC."));
        assert!(s.contains("查看 Share / Open Share"));
    }
    assert_eq!(
        email::destination(&item, HOST).unwrap(),
        format!("{HOST}/?focusKind=share&focusId=alpha")
    );
    share["used"] = json!("699999999999999");
    share["resetsAtMs"] = json!(NOW + 6 * DAY);
    for kind in [LOW, FULL] {
        let item = example(kind, json!([share]));
        let n = market_copy::notice(&item, HOST).unwrap();
        assert_eq!(n.cta, "查看用量 / View usage");
        assert!(n.intro.contains("2027-01-07 00:00 UTC"));
        assert!(n.intro.contains(if kind == LOW {
            "已用 $699.99 / $700"
        } else {
            "已用完 $700"
        }));
        assert!(!n.intro.contains("rental"));
    }
    share["resetsAtMs"] = Value::Null;
    share["expiresAtMs"] = Value::Null;
    for kind in [LOW, FULL] {
        let text = render(&example(kind, json!([share])), HOST).1;
        assert!(!text.contains("重置") && !text.contains("Resets") && !text.contains("until"));
        assert!(text.contains("需要更多额度，请联系主人。"));
    }
    let mut other = json!({"id":"other","name":"beta"});
    for (kind, zh) in [
        (GRANTED, "你可以使用 2 个新的 Share"),
        (ENDED, "2 个 Share 已停止对你开放"),
    ] {
        let n = market_copy::notice(&example(kind, json!([share, other])), HOST).unwrap();
        assert!(n.title.contains(zh));
        assert!(n.intro.contains("alpha") && n.intro.contains("beta"));
        assert_eq!(n.url.unwrap(), format!("{HOST}/?tab=mine"));
    }
    let text = render(&example(GRANTED, json!([other])), HOST).1;
    assert!(!text.contains("额度") && !text.contains("Allowance"));
    for expired in [true, false] {
        other["expired"] = json!(expired);
        let item = example(ENDED, json!([other]));
        let n = market_copy::notice(&item, HOST).unwrap();
        assert!(n.title.contains(if expired {
            "beta 的使用权限已到期"
        } else {
            "beta 已停止对你开放"
        }));
        assert_eq!(n.intro.contains("主人关闭了"), !expired);
        assert_eq!(n.cta, "打开控制台 / Open dashboard");
        assert_eq!(n.url.unwrap(), format!("{HOST}/?tab=mine"));
    }
    c.execute("UPDATE shares SET subdomain='unsafe@example.test'", [])
        .unwrap();
    let bad = scan_tx(&c, NOW, None).unwrap()[0].change(NOW);
    assert_eq!(bad["name"], "Share");
    assert!(!bad.to_string().contains('@'));
}

#[test]
fn granted_token_allowances_put_the_period_first_in_chinese() {
    let item = example(
        GRANTED,
        json!([
            {"id":"alpha","name":"alpha","unit":"tokens","limit":"1000000","period":"lifetime"},
            {"id":"beta","name":"beta","unit":"tokens","limit":"500000","period":"day"}
        ]),
    );
    let (_, html, text) = render_email(&item, HOST);
    for body in [html, text, render(&item, HOST).1] {
        assert!(body.contains("额度：总共 1M tokens。"));
        assert!(body.contains("额度：每天 500K tokens。"));
        assert!(body.contains("Allowance: 1M tokens, total."));
        assert!(body.contains("Allowance: 500K tokens, daily."));
    }
}

#[test]
fn rental_quota_subject_buttons_link_and_telegram_share_the_same_notice() {
    for (kind, title) in [
        (LOW, "Share allowance running low"),
        (FULL, "Share allowance used up"),
    ] {
        let mut item = example(kind, json!([]));
        item.payload = json!({"notificationObjectKind":"share_subscription","share":"rental","subscriptionId":"seat"});
        let (subject, html, text) = render_email(&item, HOST);
        let zh = if kind == LOW {
            "Share 额度快用完了"
        } else {
            "Share 额度已用完"
        };
        assert_eq!(subject, format!("TokenSwitch: {zh} / {title}"));
        assert!(html.contains("查看租约 / View rental") && text.contains("Share rental"));
        let url = format!("{HOST}/share-market/?scope=mine&subscriptionId=seat");
        assert_eq!(email::destination(&item, HOST).unwrap(), url);
        let telegram = render(&item, HOST).1;
        assert!(telegram.starts_with(&format!("{zh} / {title}\n\n")));
        assert!(telegram.ends_with(&format!(
            "名称 / Share: rental\n\n查看租约 / View rental\n{url}"
        )));
        assert!(text.contains(&telegram));
    }
}

#[tokio::test]
async fn mock_mail_and_telegram_only_send_the_verified_remaining_share_once() {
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
    let mut config = proxy_test_config("share-access");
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
        seed(&c);
        let now = Utc::now().timestamp_millis();
        for id in ["alpha", "beta", "unknown"] {
            put(&c, id, &grant(now - 420_000), now);
        }
        c.execute_batch("UPDATE shares SET user_grants_json=replace(user_grants_json,'guest@','unregistered@')
            WHERE share_id='unknown';
            INSERT INTO user_notification_channels(user_id,channel,enabled,state,target,created_at,updated_at)
            VALUES('guest','telegram',1,'ready','42','a','a');
            UPDATE installations SET last_seen_ip='192.0.2.8'").unwrap();
        let mut m = Monitor::default();
        tick(&mut m, &c, now - 420_000);
        tick(&mut m, &c, now - 120_000);
        assert_eq!(count(&c, GRANTED), 1);
        put(&c, "alpha", &revoked(now - 420_000, now), now);
        claim(&c, now)
    };
    assert_eq!(item.payload["shares"].as_array().unwrap().len(), 2);
    assert!(!item.payload.to_string().contains('@'));
    for _ in 0..2 {
        let result = delivery::deliver(&state, &http, &item).await.unwrap();
        assert!(result.contains("email:sent") && result.contains("telegram:sent"));
    }
    let mail: Value = {
        let rows = emails.lock().await;
        assert_eq!(rows.len(), 1);
        serde_json::from_slice(&rows[0].body).unwrap()
    };
    let chat: Value = {
        let rows = chats.lock().await;
        assert_eq!(rows.len(), 1);
        serde_json::from_slice(&rows[0].body).unwrap()
    };
    mail_server.abort();
    chat_server.abort();
    let link = "http://dashboard.example.test/?focusKind=share&focusId=beta";
    assert_eq!(chat["reply_markup"]["inline_keyboard"][0][0]["url"], link);
    assert!(mail["text"].as_str().unwrap().contains(link));
    for v in [
        &mail["subject"],
        &mail["html"],
        &mail["text"],
        &chat["text"],
    ] {
        let s = v.as_str().unwrap();
        assert!(
            s.contains("beta")
                && !s.contains("alpha")
                && !s.contains("unknown")
                && !s.contains('@')
                && !s.contains("192.0.2.8")
        );
    }
}

#[test]
fn an_unseen_grant_still_waiting_for_delivery_cannot_trigger_an_ending() {
    let c = fixture();
    let mut m = Monitor::default();
    tick(&mut m, &c, NOW);
    tick(&mut m, &c, NOW + 300_000);
    let grant = claim(&c, NOW + 300_000);
    put(&c, "alpha", &revoked(NOW, NOW + 360_000), NOW);
    tick(&mut m, &c, NOW + 360_000);
    tick(&mut m, &c, NOW + 660_000);
    assert_eq!(count(&c, ENDED), 0);
    supersede(&c, &grant, NOW + 660_000);
    tick(&mut m, &c, NOW + 720_000);
    assert_eq!(count(&c, ENDED), 0);
}

#[test]
fn retrying_low_usage_keeps_one_frozen_attempt_as_usage_moves_within_the_tier() {
    let c = fixture();
    put(&c, "alpha", &tokens(800_000), NOW);
    tick(&mut Monitor::default(), &c, NOW);
    let item = claim(&c, NOW);
    let prepare = |time| {
        let stamp = at(time).to_rfc3339();
        let live = current_tx(&c, &item, &stamp).unwrap().unwrap();
        let envelope =
            json!({"accessShares":share_ids(&live["shares"]),"text":live["shares"][0]["used"]});
        delivery::prepare_tx(&c, &item, "email", OBJECT, envelope, true, &stamp).unwrap()
    };
    let delivery::Prepared::Send(first) = prepare(NOW) else {
        panic!("first claim")
    };
    put(&c, "alpha", &tokens(810_000), NOW + 130_000);
    let delivery::Prepared::Send(retry) = prepare(NOW + 130_000) else {
        panic!("retry")
    };
    assert!(first.key == retry.key);
    assert_eq!(retry.envelope["text"], "800000");
}

#[test]
fn a_change_of_group_cannot_repeat_a_possibly_delivered_email() {
    let c = fixture();
    put(&c, "beta", &grant(NOW), NOW);
    let mut m = Monitor::default();
    tick(&mut m, &c, NOW);
    tick(&mut m, &c, NOW + 300_000);
    let item = claim(&c, NOW + 300_000);
    let prepare = |ids, now| {
        delivery::prepare_tx(
            &c,
            &item,
            "email",
            OBJECT,
            json!({"accessShares":ids}),
            true,
            &at(now).to_rfc3339(),
        )
        .unwrap()
    };
    let delivery::Prepared::Send(first) = prepare(json!(["alpha", "beta"]), NOW + 300_000) else {
        panic!("first claim")
    };
    let lost = delivery::failure("response lost", true, None);
    assert!(
        delivery::finish_attempt_tx(&c, &first, &Err(lost), &at(NOW + 301_000).to_rfc3339())
            .unwrap()
    );
    assert!(
        matches!(prepare(json!(["beta"]),NOW+600_000),delivery::Prepared::Done(status) if status=="uncertain")
    );
}
