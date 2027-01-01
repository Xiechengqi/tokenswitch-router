//! Counting on a real migrated database, checked against the price breakdown
//! that already serves Share owners.
use super::*;
use crate::models::{ShareAppProvider, ShareRequestLogEntry, ShareUpstreamProvider};
use crate::store::{
    AppStore,
    tests::{insert_installation, insert_share, setup_store, test_share_request_log_entry},
    upsert_share_request_log_tx,
};

const SHARE: &str = "share-a";
const MODEL: &str = "claude-4-sonnet-20250514";

async fn fixture(name: &str) -> (AppStore, crate::config::Config) {
    let (store, config) = setup_store(name).await;
    insert_installation(&store, "inst-1").await;
    insert_share(&store, "inst-1", SHARE, "sub-a", "active").await;
    bind(&store, SHARE, "pro", &[("codex", "p1", "a@example.com")]).await;
    (store, config)
}

/// Binds Apps to OpenAI accounts on `plan`, as a Client reports them.
async fn bind(store: &AppStore, share: &str, plan: &str, apps: &[(&str, &str, &str)]) {
    let mut providers = ShareAppProviders::default();
    let mut bindings = BTreeMap::new();
    for (app, id, email) in apps {
        bindings.insert(app.to_string(), id.to_string());
        let provider = ShareAppProvider {
            id: id.to_string(),
            app: app.to_string(),
            provider_type: Some("codex_oauth".into()),
            account_email: Some(email.to_string()),
            subscription_level: Some(plan.into()),
            enabled: true,
            ..Default::default()
        };
        match *app {
            "claude" => providers.claude.push(provider),
            "codex" => providers.codex.push(provider),
            _ => providers.gemini.push(provider),
        }
    }
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET bindings_json=?2,app_providers_json=?3,created_at='2020-01-01T00:00:00Z' WHERE share_id=?1",
            params![share, json!(bindings).to_string(), json!(providers).to_string()],
        )
        .unwrap();
}

fn log(id: &str, at: i64, model: &str, input: u32) -> ShareRequestLogEntry {
    let mut log = test_share_request_log_entry(id, SHARE, at);
    log.provider_id = "p1".into();
    log.model = model.into();
    log.actual_model = model.into();
    log.input_tokens = input;
    log.output_tokens = 1000;
    log.user_email = Some("user@example.com".into());
    log
}

async fn record(store: &AppStore, logs: impl IntoIterator<Item = ShareRequestLogEntry>) {
    let c = store.conn.lock().await;
    for log in logs {
        upsert_share_request_log_tx(&c, "inst-1", log).unwrap();
    }
}

/// Clean-up drops old request logs; the hourly sums stay.
async fn forget_logs(store: &AppStore, before: i64) {
    store
        .conn
        .lock()
        .await
        .execute(
            "DELETE FROM share_request_logs WHERE created_at<?1",
            params![before],
        )
        .unwrap();
}

async fn cards(store: &AppStore, share: &str) -> Vec<SubscriptionUsage> {
    let found = {
        let c = store.conn.lock().await;
        crate::store::matching_shares(&c, None, None).unwrap()
    };
    let (_, share) = found
        .into_iter()
        .find(|(_, s)| s.share_id == share)
        .unwrap();
    store.subscription_usage.of_share(
        &share.share_id,
        &share.created_at,
        &share.bindings,
        &share.app_runtimes,
        &share.app_providers,
    )
}

async fn card(store: &AppStore) -> SubscriptionUsage {
    let mut all = cards(store, SHARE).await;
    assert_eq!(all.len(), 1);
    all.remove(0)
}

fn used(card: &SubscriptionUsage) -> [i64; 2] {
    std::array::from_fn(|i| card.windows[i].used_micros)
}

async fn spent_by_breakdown(store: &AppStore, days: i64, now: i64) -> i64 {
    let at = |unix| chrono::DateTime::from_timestamp(unix, 0).unwrap();
    store
        .share_user_usage_breakdown_in_window(
            SHARE,
            Some("user@example.com"),
            Some((at(hours::hour_of(now - days * DAY)), at(now + 1))),
        )
        .await
        .unwrap()
        .rows
        .iter()
        .filter_map(|row| row.equivalent_usd_micros.as_deref()?.parse::<i64>().ok())
        .sum()
}

#[tokio::test]
async fn both_windows_agree_with_the_existing_price_breakdown() {
    let (store, config) = fixture("subscription-usage-windows").await;
    let now = Utc::now().timestamp();
    let mut priority = log("priority", now - 2 * DAY, MODEL, 50_000);
    priority.effective_service_tier = Some("priority".into());
    let mut cached = log("cached", now - 3 * DAY, MODEL, 10_000);
    cached.cache_read_tokens = 90_000;
    cached.cache_creation_tokens = 30_000;
    cached.cache_creation_1h_tokens = Some(20_000);
    record(
        &store,
        [
            log("now", now, MODEL, 100_000),
            log("long", now - DAY, MODEL, 200_001),
            log("gpt", now - 6 * DAY, "gpt-5", 100_000),
            log("last-month", now - 20 * DAY, MODEL, 1_000_000),
            log("too-old", now - 31 * DAY, MODEL, 1_000_000),
            priority,
            cached,
        ],
    )
    .await;
    assert!(
        cards(&store, SHARE).await.is_empty(),
        "nothing before the first run"
    );
    Worker::default().run_at(&store, 30, now).await.unwrap();

    let seen = used(&card(&store).await);
    // One truncation per price line and group is all they may differ by.
    for (days, amount) in WINDOWS.into_iter().zip(seen) {
        let expected = spent_by_breakdown(&store, days, now).await;
        assert!(expected > 0);
        assert!(
            (amount - expected).abs() < 40,
            "{days}d: {amount} {expected}"
        );
    }
    assert!(seen[1] > seen[0]);
    assert!(!card(&store).await.windows.iter().any(|w| w.partial));
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn a_revised_log_is_counted_once_and_moves_with_its_hour() {
    let (store, config) = fixture("subscription-usage-revision").await;
    let now = Utc::now().timestamp();
    let mut worker = Worker::default();
    record(&store, [log("r", now - 10, MODEL, 0)]).await;
    worker.run_at(&store, 30, now).await.unwrap();
    let small = used(&card(&store).await)[0];

    let mut settled = log("r", now - 5 * HOUR, MODEL, 1_000_000);
    settled.usage_revision = 1;
    record(&store, [settled.clone(), settled]).await;
    worker.run_at(&store, 30, now).await.unwrap();
    let once = used(&card(&store).await)[0];
    assert_eq!(once, spent_by_breakdown(&store, 7, now).await);
    assert!(once > small);

    let c = store.conn.lock().await;
    let hours: i64 = c
        .query_row("SELECT count(*) FROM share_usage_hours", [], |r| r.get(0))
        .unwrap();
    let marks: i64 = c
        .query_row("SELECT count(*) FROM share_usage_dirty_hours", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!((hours, marks), (1, 0));
    drop(c);
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn sums_outlive_their_logs_and_late_marks_do_not_shrink_them() {
    let (store, config) = fixture("subscription-usage-retention").await;
    let now = Utc::now().timestamp();
    let old = now - 10 * DAY;
    record(
        &store,
        [log("a", old, MODEL, 100_000), log("b", old, MODEL, 100_000)],
    )
    .await;
    let mut worker = Worker::default();
    worker.run_at(&store, 30, now).await.unwrap();
    let before = used(&card(&store).await);

    forget_logs(&store, now - 7 * DAY).await;
    record(&store, [log("late", old, MODEL, 1)]).await;
    // Retention is 7 days now, and a restarted worker knows nothing.
    Worker::default().run_at(&store, 7, now).await.unwrap();
    assert_eq!(used(&card(&store).await), before);

    // Out of the window after 30 days, out of the table after 32.
    worker.run_at(&store, 7, old + 31 * DAY).await.unwrap();
    assert_eq!(used(&card(&store).await), [0, 0]);
    worker.run_at(&store, 7, old + 33 * DAY).await.unwrap();
    let left: i64 = store
        .conn
        .lock()
        .await
        .query_row("SELECT count(*) FROM share_usage_hours", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn unpriced_use_is_a_lower_bound_until_the_model_gets_a_price() {
    let (store, config) = fixture("subscription-usage-unpriced").await;
    let now = Utc::now().timestamp();
    let mut image = log("image", now - 60, "gpt-image-unknown", 0);
    image.output_tokens = 0;
    image.request_kind = "image".into();
    record(
        &store,
        [
            log("known", now - 60, MODEL, 1000),
            log("new", now - 2 * DAY, "brand-new-model", 1_000_000),
            image,
        ],
    )
    .await;
    let mut worker = Worker::default();
    worker.run_at(&store, 30, now).await.unwrap();
    let first = card(&store).await;
    assert!(first.windows[0].partial);
    assert_eq!(first.unpriced_models, ["brand-new-model"]);

    // The model gets its price two days late. It still counts from the start.
    store
        .upsert_admin_model_price(crate::model_price_catalog::AdminModelPriceInput {
            price_key: "brand-new-model".into(),
            display_name: "Brand new".into(),
            input: 5_000_000,
            output: 0,
            cache_read: 0,
            cache_write_5m: 0,
            cache_write_1h: None,
            expected_effective_from: None,
            expect_unpriced: true,
        })
        .await
        .unwrap();
    worker
        .run_at(&store, 30, Utc::now().timestamp() + 1)
        .await
        .unwrap();
    let second = card(&store).await;
    assert!(second.unpriced_models.is_empty());
    assert_eq!(used(&second)[0] - used(&first)[0], 5_000_000);
    assert!(second.windows[0].partial, "the image still has no price");
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn each_account_answers_for_its_own_requests() {
    let (store, config) = fixture("subscription-usage-accounts").await;
    let now = Utc::now().timestamp();
    let by = |id: &str, provider: &str| {
        let mut log = log(id, now - 60, MODEL, 1_000_000);
        log.provider_id = provider.into();
        log
    };
    let mut probe = by("probe", "p1");
    probe.is_health_check = true;
    record(
        &store,
        [by("a", "p1"), by("b", "p2"), by("c", "gone"), probe],
    )
    .await;
    let one = {
        Worker::default().run_at(&store, 30, now).await.unwrap();
        used(&card(&store).await)[0]
    };
    // Two Apps, two Providers, one account: a single subscription.
    let same = "Same@Example.com";
    bind(
        &store,
        SHARE,
        "pro",
        &[("claude", "p1", same), ("codex", "p2", "same@example.com")],
    )
    .await;
    let joint = card(&store).await;
    assert_eq!(joint.apps, ["claude", "codex"]);
    assert_eq!(used(&joint)[0], one * 2);
    // Two accounts: two entries.
    bind(
        &store,
        SHARE,
        "pro",
        &[
            ("claude", "p1", "a@example.com"),
            ("codex", "p2", "b@example.com"),
        ],
    )
    .await;
    let two = cards(&store, SHARE).await;
    assert_eq!(two.len(), 2);
    assert!(two.iter().all(|c| used(c)[0] == one));
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn the_owner_sets_one_number_per_tier() {
    let (store, config) = fixture("subscription-usage-budget").await;
    let now = Utc::now().timestamp();
    record(&store, [log("a", now - 60, MODEL, 1_000_000)]).await;
    let mut worker = Worker::default();
    worker.run_at(&store, 30, now).await.unwrap();
    assert_eq!(card(&store).await.windows[0].budget_micros, None);

    let edit = budgets::Edit {
        provider_type: "codex_oauth".into(),
        plan_key: "pro_20x".into(),
        plan_label: "ChatGPT Pro 20x".into(),
        cycle_days: 7,
        usd_micros: Some(2_000_000_000),
        version: None,
    };
    {
        let c = store.conn.lock().await;
        budgets::save(&c, "owner@example.com", &edit, 1000).unwrap();
        // Someone still looking at the empty form.
        let stale = budgets::save(&c, "owner@example.com", &edit, 1000);
        assert!(matches!(
            stale,
            Err(AppError::Coded {
                code: "SUBSCRIPTION_BUDGET_CHANGED",
                ..
            })
        ));
        for (days, usd) in [(0, 1), (32, 1), (7, 0), (7, budgets::MAX_USD_MICROS + 1)] {
            let bad = budgets::Edit {
                cycle_days: days,
                usd_micros: Some(usd),
                version: Some(1000),
                ..edit.clone()
            };
            assert!(budgets::save(&c, "owner@example.com", &bad, 2000).is_err());
        }
        for (provider, plan) in [
            ("openrouter", "pro"),
            ("codex_oauth", ""),
            ("codex_oauth", "a@b"),
        ] {
            let bad = budgets::Edit {
                provider_type: provider.into(),
                plan_key: plan.into(),
                version: None,
                ..edit.clone()
            };
            assert!(budgets::save(&c, "owner@example.com", &bad, 2000).is_err());
        }
    }
    worker.run_at(&store, 30, now).await.unwrap();
    // `pro` from the Client and `ChatGPT Pro 20x` on the page are one tier.
    let card = card(&store).await;
    assert_eq!(card.plan_label.as_deref(), Some("ChatGPT Pro 20x"));
    assert_eq!(card.windows[0].budget_micros, Some(2_000_000_000));
    assert_eq!(card.windows[1].budget_micros, Some(8_571_428_571));

    let c = store.conn.lock().await;
    let gone = budgets::Edit {
        usd_micros: None,
        version: Some(1000),
        ..edit
    };
    budgets::save(&c, "owner@example.com", &gone, 3000).unwrap();
    assert!(budgets::all(&c).unwrap().is_empty());
    drop(c);
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn the_page_lists_tiers_in_use_even_unknown_ones() {
    let (store, config) = fixture("subscription-usage-tiers").await;
    for (id, plan) in [("share-b", "ChatGPT Pro 20x"), ("share-c", "pro_max_500")] {
        insert_share(&store, "inst-1", id, id, "active").await;
        bind(&store, id, plan, &[("codex", "p", "x@example.com")]).await;
    }
    let c = store.conn.lock().await;
    let now_ms = Utc::now().timestamp_millis();
    // Half a week's allowance was worth $700: $200 a day.
    c.execute(
        "INSERT INTO share_daily_capacity VALUES(?1,7,500,'700000000000000',?2)",
        params![SHARE, now_ms],
    )
    .unwrap();
    let tiers = tiers(&c, now_ms).unwrap();
    let of = |key: &str| {
        tiers
            .iter()
            .find(|t| t.provider_type == "codex_oauth" && t.plan_key == key)
            .unwrap()
    };
    assert_eq!((of("pro_20x").shares, of("pro_5x").shares), (2, 0));
    assert_eq!(of("pro_20x").measured, [200_000_000]);
    let unknown = of("pro_max_500");
    assert_eq!((unknown.shares, unknown.recognized), (1, false));
    assert_eq!(unknown.plan_label, "pro_max_500");
    drop(c);
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn a_window_older_than_the_records_says_when_they_start() {
    let (store, config) = fixture("subscription-usage-since").await;
    let now = Utc::now().timestamp();
    record(&store, [log("a", now - 60, MODEL, 1000)]).await;
    Worker::default().run_at(&store, 10, now).await.unwrap();
    let seen = card(&store).await;
    assert_eq!(seen.windows[0].since, None);
    assert!(
        seen.windows[1]
            .since
            .is_some_and(|at| (now - at - 10 * DAY).abs() <= HOUR)
    );

    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET created_at=?1",
            params![Utc::now().to_rfc3339()],
        )
        .unwrap();
    assert_eq!(card(&store).await.windows[1].since, None);
    let _ = std::fs::remove_file(&config.database.path);
}

#[test]
fn every_spelling_of_a_tier_is_the_same_tier() {
    let key = |provider, raw| plans::parse(provider, raw).map(|p| p.key);
    for (provider, spellings, expected) in [
        (
            "codex_oauth",
            &[
                "prolite",
                "pro_lite",
                "Pro-Lite",
                "ChatGPT Pro 5x",
                "pro_5x",
            ][..],
            "pro_5x",
        ),
        (
            "codex_oauth",
            &["pro", "ChatGPT Pro 20x", " PRO "],
            "pro_20x",
        ),
        ("codex_oauth", &["plus", "ChatGPT Plus"], "plus"),
        (
            "claude_oauth",
            &["claude_max_20x", "Claude Max 20x", "default_claude_max_20x"],
            "max_20x",
        ),
        ("grok_oauth", &["GrokPro", "SuperGrok"], "supergrok"),
        ("kimi_code", &["Allegretto"], "allegretto"),
    ] {
        for raw in spellings {
            assert_eq!(key(provider, raw).as_deref(), Some(expected), "{raw}");
        }
    }
    // Every key survives the round trip through a budget edit.
    for (provider, known) in plans::WELL_KNOWN {
        assert_eq!(key(provider, known).as_deref(), Some(*known));
    }
    let long = "x".repeat(80);
    for raw in ["", "  ", "user@example.com", "{\"error\":1}", long.as_str()] {
        assert_eq!(key("codex_oauth", raw), None);
    }
}

#[test]
fn an_error_next_to_a_failed_quota_read_is_not_a_tier() {
    let runtime = |status: &str| ShareUpstreamProvider {
        quota: serde_json::from_value(json!({"status": status, "plan": "Session expired"})).ok(),
        ..Default::default()
    };
    assert!(plans::of_account("codex_oauth", Some(&runtime("expired")), None).is_none());
    assert!(plans::of_account("codex_oauth", Some(&runtime("ok")), None).is_some());
}

#[tokio::test]
async fn only_the_share_owner_and_router_admins_get_the_figures() {
    let (store, config) = fixture("subscription-usage-visibility").await;
    let now = Utc::now().timestamp();
    let q = json!({"status":"ok","queriedAt":now*1000,"tiers":[{"label":"weekly",
        "utilization":65,"resetsAt":(Utc::now()+chrono::Duration::days(5)).to_rfc3339()}]});
    let grants = json!({"guest@example.com":{"email":"guest@example.com","role":"shareto","active":true,"policy":{}}});
    store.conn.lock().await.execute("UPDATE shares SET app_providers_json=json_set(app_providers_json,'$.codex[0].quota',json(?2)),user_grants_json=?3 WHERE share_id=?1",
        params![SHARE,q.to_string(),grants.to_string()]).unwrap();
    record(&store, [log("a", now - 60, MODEL, 1_000_000)]).await;
    Worker::default().run_at(&store, 30, now).await.unwrap();
    let geo = crate::ServerGeo {
        lat: None,
        lon: None,
    };
    let proxy = crate::proxy::ProxyRegistry::default();
    for (email, admin, expected) in [
        (Some("owner@example.com"), false, 1),
        (Some("admin@example.com"), true, 1),
        (Some("visitor@example.com"), false, 0),
        (Some("guest@example.com"), false, 0),
        (None, false, 0),
    ] {
        let page = store
            .dashboard_snapshot_for_viewer(
                &config,
                &geo,
                &proxy,
                email,
                None,
                admin,
                &crate::store::BoardHistoryCache::default(),
            )
            .await
            .unwrap();
        let share = page.shares.iter().find(|s| s.share_id == SHARE).unwrap();
        assert_eq!(share.subscription_usage.len(), expected, "{email:?}");
        let view = json!(share);
        assert_eq!(view.get("accountForecasts").is_some(), expected == 1);
        if expected == 1 {
            assert_eq!(view["accountForecasts"][0]["usedPercent"], 65.0);
        }
        if email == Some("guest@example.com") {
            assert!(share.user_grants.contains_key("guest@example.com"));
        }
    }
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn complete_days_are_kept_one_by_one_at_the_same_prices() {
    let (store, config) = fixture("subscription-usage-days").await;
    let now = Utc::now().timestamp();
    let today = now.div_euclid(DAY);
    let noon = |ago: i64| (today - ago) * DAY + 12 * HOUR;
    assert_eq!(store.subscription_usage.first_full_day(), None);
    record(
        &store,
        [
            log("a", noon(1), MODEL, 100_000),
            log("b", noon(1) + HOUR, MODEL, 50_000),
            log("c", noon(3), "nobody-priced-this", 1_000),
            log("d", noon(7), MODEL, 100_000),
            log("e", noon(8), MODEL, 100_000),
        ],
    )
    .await;
    Worker::default().run_at(&store, 30, now).await.unwrap();
    let book = &store.subscription_usage;
    assert_eq!(book.first_full_day(), Some(today - 29));
    let of = |ago: i64| book.on_day(SHARE, today - ago);
    assert!(of(1).0 > of(7).0 && of(7).0 > 0);
    assert_eq!((of(2), of(3)), ((0, false), (0, true)));
    assert_eq!(of(8), (0, false), "older days are not kept");
    assert_eq!(book.on_day("nobody", today - 1), (0, false));
    let month = used(&card(&store).await)[1];
    assert_eq!(of(1).0 + 2 * of(7).0, i128::from(month));
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn decided_tiers_override_requests_everywhere() {
    let (store, _config) = fixture("usage-tier-matrix").await;
    let now = Utc::now().timestamp();
    let cases = [
        ("priority", "", "server_disabled", "standard"),
        ("priority", " ", "client_standard", "standard"),
        ("priority", "", "model_unsupported", "standard"),
        ("priority", "", "capability_unknown", "standard"),
        (
            "standard",
            " PRIORITY ",
            "server_forced_priority",
            "priority",
        ),
        ("priority", "standard", "passthrough", "standard"),
        ("priority", "", "", "priority"),
        ("", "", " ", "standard"),
    ];
    let book = store.price_book("inst-1").await.unwrap();
    let price = book.at("gpt-5", now).unwrap();
    let execution = crate::model_price_catalog::execution_price(price).unwrap();
    let mut expected = 0;
    {
        let c = store.conn.lock().await;
        for (i, (client, effective, decision, want)) in cases.into_iter().enumerate() {
            let mut l = log(&format!("tier-{i}"), now, "gpt-5", 1000);
            l.client_service_tier = Some(client.into());
            l.effective_service_tier = (!effective.is_empty()).then(|| effective.to_string());
            l.service_tier_decision = (!decision.is_empty()).then(|| decision.to_string());
            upsert_share_request_log_tx(&c, "inst-1", l).unwrap();
            use crate::share_daily::breakdown::{USAGE_COLUMNS, amount, usage};
            let (tier, tokens, _) = c
                .query_row(
                    &format!(
                        "SELECT {USAGE_COLUMNS} FROM share_request_logs l WHERE request_id=?1"
                    ),
                    params![format!("tier-{i}")],
                    usage,
                )
                .unwrap();
            assert_eq!(tier.as_str(), want);
            expected += amount(Some(&execution), tier, &tokens).unwrap() / 1_000_000;
        }
        // Exercise both UNION arms, including the old observation with a user identity.
        c.execute_batch("CREATE TEMP VIEW capacity_request_observations AS
            SELECT request_id,share_id,user_email,request_agent,datetime(created_at,'unixepoch') AS created_at,
            input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens
            FROM share_request_logs WHERE request_id='tier-0'").unwrap();
    }
    let emails = store.share_usage_by_email(SHARE, "7d").await.unwrap();
    assert_eq!(emails.equivalent_usd_micros, Some(expected.to_string()));
    assert_eq!(
        i128::from(spent_by_breakdown(&store, 7, now).await),
        expected
    );
    Worker::default().run_at(&store, 30, now).await.unwrap();
    assert_eq!(i128::from(used(&card(&store).await)[0]), expected);
    store.rebuild_share_listing_usage_rollup(31).await.unwrap();
    let c = store.conn.lock().await;
    let listed: i128 = c.prepare("SELECT service_tier,input_tokens,output_tokens FROM share_listing_usage_rollup WHERE share_id=?1").unwrap()
        .query_map(params![SHARE], |r| {
            let split = crate::model_pricing::TokenSplit {input: r.get(1)?,output:r.get(2)?,..Default::default()};
            let tier = crate::model_pricing::ServiceTier::parse(&r.get::<_, String>(0)?).unwrap();
            Ok(crate::model_pricing::price_usage(price, tier, &split, 1000).unwrap().total_micros)
        }).unwrap().map(|r| r.unwrap()).sum();
    assert_eq!(listed, expected);
}

#[tokio::test]
async fn restart_repairs_retained_priority_hours_once() {
    let (store, _config) = fixture("usage-repair-hours").await;
    let now = hours::hour_of(Utc::now().timestamp());
    let mut disabled = log("disabled", now - HOUR, "gpt-5", 1000);
    disabled.client_service_tier = Some("priority".into());
    disabled.service_tier_decision = Some("server_disabled".into());
    let mut priority = log("fast", now - 2 * HOUR, "gpt-5", 1000);
    priority.effective_service_tier = Some("priority".into());
    let mut gone = priority.clone();
    gone.request_id = "gone".into();
    gone.created_at = now - 8 * DAY;
    record(&store, [disabled, priority, gone]).await;
    Worker::default().run_at(&store, 30, now).await.unwrap();
    let expected = used(&card(&store).await);
    forget_logs(&store, now - 7 * DAY).await;
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE share_usage_hours SET service_tier='priority' WHERE share_id=?1",
            params![SHARE],
        )
        .unwrap();
    for _ in 0..2 {
        let mut worker = Worker::default();
        worker.run_at(&store, 7, now).await.unwrap();
        worker.run_at(&store, 7, now + 1).await.unwrap();
        assert_eq!(used(&card(&store).await), expected);
        let c = store.conn.lock().await;
        let tiers = c
            .prepare(
                "SELECT service_tier FROM share_usage_hours WHERE share_id=?1 ORDER BY hour DESC",
            )
            .unwrap()
            .query_map(params![SHARE], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(tiers, ["standard", "priority", "priority"]);
        assert_eq!(
            c.query_row("SELECT count(*) FROM share_usage_dirty_hours", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn forecasts_group_bound_interfaces_and_prefer_a_newer_reading_even_after_a_reset() {
    let now = Utc::now();
    let bindings = BTreeMap::from([("claude".into(), "c".into()), ("codex".into(), "x".into())]);
    let runtime = |app, email, used, age: i64| {
        json!({
            "app":app,"kind":"official_oauth","providerType":"codex_oauth","accountEmail":email,
            "quota":{"status":"ok","queriedAt":now.timestamp_millis()-age,
                "tiers":[{"label":"weekly","utilization":used,"resetsAt":(now+chrono::Duration::days(5)).to_rfc3339()}]}
        })
    };
    let book = Book::default();
    let read = |email, used, source| {
        let apps = serde_json::from_value(json!({
            "claude":runtime("claude","a@example.com",65,1000),
            "codex":runtime("codex",email,used,0),
        }))
        .unwrap();
        book.for_dashboard("demo", "", &bindings, &apps, &Default::default(), source)
            .1
    };
    let same = read("A@example.com", 70, None);
    assert_eq!(same.len(), 1);
    assert_eq!(same[0].apps, ["claude", "codex"]);
    assert_eq!(same[0].limit.used_percent, 70.0);
    assert!(read("a@example.com", 0, None).is_empty());
    assert_eq!(read("b@example.com", 100, None).len(), 2);
    let custom = json!({"interfaces":{"codex":{"profile":"demo.custom_http"}}});
    assert!(read("a@example.com", 70, Some(&custom)).is_empty());
}
