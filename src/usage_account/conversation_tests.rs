use super::*;

#[tokio::test]
async fn conversations_reconcile_with_the_page_in_all_periods() {
    let store = market_fixture().await;
    let now = Utc::now().timestamp();
    {
        let c = store.conn.lock().await;
        for i in 0..360 {
            let mut log = test_share_request_log_entry(&format!("c{i}"), "s", now - i);
            log.user_email = Some(BUYER.into());
            log.session_id = Some(format!("  item-{i}  "));
            log.input_tokens = (i + 1) as u32;
            log.latency_ms = if (120..220).contains(&i) { 99999 } else { 2 };
            if i == 0 {
                log.actual_model = "missing-model".into();
                log.status_code = 503;
            }
            upsert_share_request_log_tx(&c, "inst", log).unwrap();
        }
    }
    for period in ["24h", "7d", "30d"] {
        let page = store.usage_consumer(BUYER, period).await.unwrap();
        let list = store.usage_conversations(BUYER, period).await.unwrap();
        let market = page.token_market.unwrap();
        let micros = |v: &UsageValue| {
            v.usd_micros
                .as_deref()
                .unwrap_or("0")
                .parse::<i128>()
                .unwrap()
        };
        assert_eq!(list.total, 361);
        assert!(list.items.len() <= 300 && list.rest.count > 0);
        assert_eq!(list.total, list.items.len() + list.rest.count);
        let scattered = list.items.iter().find(|r| r.id == "none").unwrap();
        assert_eq!((scattered.value.requests, scattered.failed), (1, 1));
        let unknown = list.items.iter().find(|r| r.id == "s:item-0").unwrap();
        assert!(unknown.value.unpriced && unknown.value.usd_micros.is_none());
        assert_eq!((unknown.value.requests, unknown.failed), (1, 1));
        let values = list
            .items
            .iter()
            .map(|r| &r.value)
            .chain([&list.rest.value, &market.value]);
        assert_eq!(
            values.clone().map(micros).sum::<i128>(),
            micros(&page.value)
        );
        assert_eq!(values.map(|v| v.requests).sum::<u64>(), page.value.requests);
        assert_eq!(
            list.items.iter().map(|r| r.total_tokens).sum::<u64>()
                + list.rest.total_tokens
                + market.total_tokens,
            page.total_tokens
        );
    }
}

#[tokio::test]
async fn grouping_uses_actual_models_one_unassigned_group_and_only_consistent_known_tools() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    store.reload_pricing_catalog().await.unwrap();
    let today = Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp();
    {
        let c = store.conn.lock().await;
        for (i, sid, key, family) in [
            ("a", "same", Some("codex"), None),
            ("b", " same ", None, Some("codex")),
            ("c", "mixed", Some("codex"), None),
            ("d", "mixed", Some("pi"), None),
            ("e", "conflict", Some("pi"), Some("codex")),
            ("f", "unknown", None, Some("not-codex")),
            ("g", " ", None, None),
            ("h", "", None, None),
            ("i", "d:2026-05-01", None, Some("claude-code")),
            ("j", "Bearer secret with spaces", None, None),
        ] {
            let mut l = test_share_request_log_entry(i, i, today - i64::from(i != "a" && i != "g"));
            l.user_email = Some(BUYER.into());
            l.session_id = Some(sid.into());
            l.agent_key = key.map(str::to_owned);
            l.client_family = family.map(str::to_owned);
            l.input_tokens = if i == "a" { 100 } else { 20 };
            l.cache_creation_tokens = 4;
            l.cache_read_tokens = 6;
            l.actual_model = if i == "a" { "gpt-5" } else { "not-priced" }.into();
            upsert_share_request_log_tx(&c, "inst", l).unwrap();
        }
    }
    let list = store.usage_conversations(BUYER, "7d").await.unwrap();
    assert_eq!(list.items.iter().filter(|c| c.id == "none").count(), 1);
    let get = |id: &str| list.items.iter().find(|c| c.id == id).unwrap();
    assert_eq!(get("none").value.requests, 2);
    let c = get("s:same");
    assert_eq!((c.first_ms, c.last_ms), ((today - 1) * 1000, today * 1000));
    assert_eq!(c.models, ["gpt-5", "not-priced"]);
    assert_eq!((c.model_count, c.share_count), (2, 2));
    assert_eq!((c.average_context, c.max_context), (70, 110));
    assert_eq!(c.tool, Some("Codex"));
    assert_eq!(get("s:d:2026-05-01").tool, Some("Claude Code"));
    for id in ["s:mixed", "s:unknown", "s:conflict"] {
        assert_eq!(get(id).tool, None);
    }
    assert!(!json!(list).to_string().contains("secret"));
}

#[tokio::test]
async fn public_token_json_has_exactly_the_original_keys_and_no_private_diagnostics() {
    use crate::embed_usage::{EmbedRenderOptions, render_global_usage_svg, render_user_usage_svg};
    let store = market_fixture().await;
    let settings = store.get_usage_card_settings(BUYER).await.unwrap();
    let (_, card) = store
        .usage_consumer_by_user_id(&settings.user_id, "7d")
        .await
        .unwrap()
        .unwrap();
    let global = store.usage_global("7d").await.unwrap();
    let provider = store.usage_provider(BUYER, "7d").await.unwrap();
    let data = json!(card);
    let tokens = [
        "inputTokens",
        "outputTokens",
        "cacheReadTokens",
        "cacheCreationTokens",
        "totalTokens",
    ];
    for (obj, extra) in [
        (
            &data,
            vec!["period", "bucketGranularity", "days", "models", "daily"],
        ),
        (&data["daily"][0], vec!["date"]),
        (&data["models"][0], vec!["model"]),
    ] {
        let fields = obj.as_object().unwrap();
        assert_eq!(fields.len(), tokens.len() + extra.len());
        assert!(
            tokens
                .iter()
                .chain(&extra)
                .all(|key| fields.contains_key(*key))
        );
    }
    let opts = EmbedRenderOptions::default();
    for output in [
        data.to_string(),
        json!(global).to_string(),
        json!(provider).to_string(),
        render_user_usage_svg(BUYER, &card, &opts),
        render_global_usage_svg(&global, &opts, "example.org"),
    ] {
        for field in [
            "\"wait\"",
            "cacheMiss",
            "sessionId",
            "conversation",
            "firstTokenMs",
            "latencyMs",
            "averageContext",
        ] {
            assert!(!output.contains(field), "{field}");
        }
    }
}

#[tokio::test]
async fn misses_compare_adjacent_usage_per_session_and_actual_model() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    store.reload_pricing_catalog().await.unwrap();
    let start = Utc::now().timestamp() - 1000;
    {
        let c = store.conn.lock().await;
        for (i, sid, model, share, offset, tokens) in [
            ("read-b", "another", "gpt-5", "b", -10, 1),
            ("read-a", "another", "another-unknown", "a", -12, 1),
            ("old", "one", "gpt-5", "a", 0, 50000),
            ("other", "one", "different", "a", 3, 60000),
            ("empty", "one", "gpt-5", "a", 4, 0),
            ("new", "one", "gpt-5", "b", 45, 50000),
            ("old2", "two", "another-unknown", "a", 50, 50000),
            ("new2", "two", "another-unknown", "a", 52, 40000),
            ("no1", "", "gpt-5", "a", 60, 60000),
            ("no2", "", "gpt-5", "a", 62, 60000),
        ] {
            let mut log = test_share_request_log_entry(i, share, start + offset);
            log.session_id = Some(sid.into());
            if i.starts_with("read-") {
                log.cache_read_tokens = 1;
            }
            log.user_email = Some(BUYER.into());
            log.started_at_ms = Some((start + offset) * 1000);
            log.latency_ms = 1000;
            log.actual_model = model.into();
            log.input_tokens = tokens;
            log.output_tokens = 0;
            if tokens == 0 {
                log.status_code = 502;
            }
            upsert_share_request_log_tx(&c, "inst", log).unwrap();
        }
    }
    let overview = store.usage_consumer(BUYER, "7d").await.unwrap();
    let miss = overview.cache_miss.unwrap();
    assert_eq!(miss.count, 2);
    assert_eq!(miss.extra_usd_micros.as_deref(), Some("56250"));
    assert!(miss.unpriced);
    let detail = store
        .usage_conversation(BUYER, "7d", "s:one")
        .await
        .unwrap();
    assert_eq!(detail.summary.cache_miss.unwrap().count, 1);
    let missed = detail
        .items
        .iter()
        .find_map(|r| r.cache_miss.as_ref())
        .unwrap();
    assert!(missed.changed_share);
    assert_eq!(missed.gap_seconds, 44);
    assert_eq!(missed.extra_usd_micros.as_deref(), Some("56250"));
    let unknown = store
        .usage_conversation(BUYER, "7d", "s:two")
        .await
        .unwrap();
    assert_eq!(unknown.summary.cache_miss.as_ref().unwrap().count, 1);
    assert!(
        unknown
            .summary
            .cache_miss
            .unwrap()
            .extra_usd_micros
            .is_none()
    );
}

#[tokio::test]
async fn file_usage_reads_without_the_writer_and_only_memory_can_fall_back() {
    let store = market_fixture().await;
    assert!(
        store
            .conn
            .open_read_only()
            .unwrap()
            .unwrap()
            .execute("DELETE FROM users WHERE 0", [])
            .is_err()
    );
    let writer = store.conn.lock().await;
    let read = async {
        assert_eq!(
            store
                .usage_consumer(BUYER, "7d")
                .await
                .unwrap()
                .total_tokens,
            360
        );
        assert_eq!(
            store.usage_conversations(BUYER, "7d").await.unwrap().total,
            1
        );
        assert_eq!(
            store
                .usage_conversation(BUYER, "7d", "none")
                .await
                .unwrap()
                .total,
            2
        );
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), read)
        .await
        .unwrap();
    drop(writer);
    let memory = crate::test_support::in_memory_store();
    assert_eq!(
        memory
            .usage_consumer(BUYER, "7d")
            .await
            .unwrap()
            .total_tokens,
        0
    );
}

#[tokio::test]
async fn missing_file_does_not_create_a_database_or_scan_the_writer() {
    let mut store = AppStore::new_in_memory_for_tests().unwrap();
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let file = dir.path().join("usage.sqlite");
    let connection = crate::test_support::database_at(&file).unwrap();
    store.conn = std::sync::Arc::new(crate::database_lock::DatabaseLock::new(connection));
    std::fs::rename(&file, dir.path().join("moved.sqlite")).unwrap();
    assert!(store.usage_consumer(BUYER, "7d").await.is_err());
    assert!(!file.exists());
}

#[tokio::test]
async fn conversation_id_namespace_and_source_and_model_limits() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let now = Utc::now().timestamp();
    {
        let c = store.conn.lock().await;
        for i in 1..=5 {
            let mut r = test_share_request_log_entry(&format!("req-{i}"), &format!("s-{i}"), now);
            r.user_email = Some(BUYER.into());
            r.session_id = Some(" none ".into());
            r.actual_model = format!("m-{i}");
            r.input_tokens = i;
            upsert_share_request_log_tx(&c, "inst", r).unwrap();
        }
    }
    let list = store.usage_conversations(BUYER, "7d").await.unwrap();
    let row = &list.items[0];
    assert_eq!(row.id, "s:none");
    assert_eq!((row.share_count, row.model_count), (5, 5));
    assert_eq!((row.shares.len(), row.models.len()), (3, 3));
}

#[tokio::test]
async fn no_cache_evidence_omits_fields_and_other_pairs_do_not_qualify() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let now = Utc::now().timestamp();
    {
        let c = store.conn.lock().await;
        for (id, share, model, sid, read) in [
            ("a", "s", "gpt-5", "empty", 0),
            ("b", "s", "gpt-5", "empty", 0),
            ("c", "x", "gpt-5", "other", 1),
            ("d", "s", "gpt-4", "other", 2),
            ("e", "s", "gpt-5", "", 0),
            ("f", "s", "gpt-5", "", 0),
        ] {
            let mut l = test_share_request_log_entry(id, share, now - i64::from(id == "a"));
            l.user_email = Some(BUYER.into());
            l.actual_model = model.into();
            l.session_id = Some(sid.into());
            l.input_tokens = 50_000;
            l.cache_read_tokens = read;
            upsert_share_request_log_tx(&c, "inst", l).unwrap();
        }
    }
    assert_eq!(
        store
            .usage_consumer(BUYER, "7d")
            .await
            .unwrap()
            .cache_miss
            .unwrap()
            .count,
        0
    );
    for id in ["s:empty", "none"] {
        let d = json!(store.usage_conversation(BUYER, "7d", id).await.unwrap());
        assert!(d["summary"].get("cacheMiss").is_none());
        assert!(
            d["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r.get("cacheMiss").is_none())
        );
    }
    store
        .conn
        .lock()
        .await
        .execute("UPDATE share_request_logs SET cache_read_tokens=0", [])
        .unwrap();
    assert!(
        json!(store.usage_consumer(BUYER, "24h").await.unwrap())
            .get("cacheMiss")
            .is_none()
    );
    assert!(
        json!(store.usage_conversations(BUYER, "24h").await.unwrap())["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.get("cacheMiss").is_none())
    );
}

#[tokio::test]
async fn same_second_uses_start_order_even_if_sync_order_is_reversed() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let now = Utc::now().timestamp() - 10;
    {
        let c = store.conn.lock().await;
        for (id, start, read) in [("later", 900, 0), ("first", 100, 50000)] {
            let mut r = test_share_request_log_entry(id, "s", now);
            r.user_email = Some(BUYER.into());
            r.session_id = Some("same".into());
            r.started_at_ms = Some(now * 1000 + start);
            r.input_tokens = 50000 - read;
            r.cache_read_tokens = read;
            upsert_share_request_log_tx(&c, "inst", r).unwrap();
        }
    }
    let d = store
        .usage_conversation(BUYER, "7d", "s:same")
        .await
        .unwrap();
    assert_eq!(d.summary.cache_miss.unwrap().count, 1);
    assert_eq!(
        d.items
            .iter()
            .find_map(|r| r.cache_miss.as_ref())
            .unwrap()
            .gap_seconds,
        0
    );
}

#[tokio::test]
async fn restart_time_is_absent_from_wait_and_detail_but_the_request_remains() {
    let store = market_fixture().await;
    {
        let c = store.conn.lock().await;
        let now = Utc::now().timestamp();
        for (id, code, ms) in [
            ("legacy", 0, 77_484_756),
            ("restart", 502, 77_484_756),
            ("new", 0, 0),
            ("video", 200, 7_200_000),
            ("cancelled", 499, 500),
        ] {
            let mut l = test_share_request_log_entry(id, "s", now);
            l.user_email = Some(BUYER.into());
            l.session_id = Some("restart".into());
            l.latency_ms = ms;
            l.first_token_ms = Some(42);
            l.status_code = code;
            if id == "video" {
                l.request_kind = "video".into();
            } else {
                l.usage_state = "interrupted".into();
            }
            if id == "restart" {
                l.service_terminal = Some(crate::models::ShareServiceTerminal {
                    outcome: "interrupted".into(),
                    failure_kind: Some("server_restarted".into()),
                    completed_at_ms: now * 1000 + ms as i64,
                });
            }
            upsert_share_request_log_tx(&c, "inst", l).unwrap();
        }
        c.execute(
            "UPDATE share_request_logs SET latency_ms=77484756
                   WHERE request_id IN ('legacy','restart')",
            [],
        )
        .unwrap();
    }
    let detail = store
        .usage_conversation(BUYER, "7d", "s:restart")
        .await
        .unwrap();
    assert_eq!((detail.total, detail.summary.failed), (5, 2));
    let wait = detail.summary.wait;
    assert_eq!(
        (wait.total_ms, wait.first_ms, wait.slow_output),
        (7_200_500, 84, 1)
    );
    let rows = serde_json::to_value(detail.items).unwrap();
    for row in rows.as_array().unwrap() {
        assert_eq!(row["firstTokenMs"], 42);
        assert_eq!(
            row["latencyMs"],
            match row["statusCode"].as_u64().unwrap() {
                200 => 7_200_000,
                499 => 500,
                _ => 0,
            }
        );
    }
}

#[tokio::test]
async fn wait_counts_usage_only_caps_first_and_separates_unknown_slow_requests() {
    let store = market_fixture().await;
    {
        let c = store.conn.lock().await;
        let now = Utc::now().timestamp();
        for (id, latency, first) in [
            ("first", 40_000, Some(20_000)),
            ("output", 40_000, Some(19_999)),
            ("below", 29_999, Some(15_000)),
            ("clamped", 30_000, Some(32_000)),
            ("unknown", 31_000, None),
            ("empty-failure", 70_000, Some(68_000)),
        ] {
            let mut l = test_share_request_log_entry(id, "s", now);
            l.user_email = Some(BUYER.into());
            l.session_id = Some("t".into());
            l.latency_ms = latency;
            l.first_token_ms = first;
            if id == "empty-failure" {
                l.input_tokens = 0;
                l.output_tokens = 0;
                l.status_code = 502;
            }
            upsert_share_request_log_tx(&c, "inst", l).unwrap();
        }
    }
    let overview = store.usage_consumer(BUYER, "7d").await.unwrap();
    let detail = store.usage_conversation(BUYER, "7d", "s:t").await.unwrap();
    let w = detail.summary.wait;
    assert_eq!(
        (w.total_ms, w.first_ms, w.output_ms, w.unknown_ms),
        (170_999, 84_999, 55_000, 31_000)
    );
    assert_eq!((w.slow_first, w.slow_output, w.slow_unknown), (2, 1, 1));
    assert_eq!(overview.wait.slow_first, 2);
    assert_eq!(overview.wait.total_ms, w.total_ms + 100); // One direct Share request, no orders.
    assert_eq!(overview.wait.unknown_ms, w.unknown_ms + 100);
    assert_eq!(
        (
            detail.summary.value.requests,
            detail.summary.failed,
            detail.total
        ),
        (5, 1, 6)
    );
    assert!(
        detail
            .items
            .iter()
            .any(|r| r.first_token_ms == Some(30_000))
    );
}

#[tokio::test]
async fn details_are_buyer_scoped_period_scoped_and_cached_with_the_list() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    insert_installation(&store, "inst").await;
    insert_share(&store, "inst", "s", "node", "active").await;
    let now = Utc::now().timestamp();
    {
        let c = store.conn.lock().await;
        for (id, email, session) in [
            ("mine", BUYER, "mine"),
            ("other", "other@example.org", "mine"),
            ("other2", BUYER, "unrelated"),
        ] {
            let mut r = test_share_request_log_entry(id, "s", now - 86401);
            r.user_email = Some(email.into());
            r.session_id = Some(session.into());
            r.input_tokens = 6;
            r.output_tokens = 10;
            r.cache_read_tokens = 4;
            r.cache_creation_tokens = 3;
            upsert_share_request_log_tx(&c, "inst", r).unwrap();
        }
    }
    for (email, period, id) in [
        ("owner@example.com", "7d", "s:mine"),
        ("stranger@example.org", "7d", "s:mine"),
        (BUYER, "7d", "s:absent"),
        (BUYER, "24h", "s:mine"),
    ] {
        assert!(matches!(
            store.usage_conversation(email, period, id).await,
            Err(AppError::NotFound(_))
        ));
    }
    let view = store.usage_consumer(BUYER, "7d").await.unwrap();
    assert_eq!(view.value.requests, 2);
    let detail = store
        .usage_conversation(BUYER, "7d", "s:mine")
        .await
        .unwrap();
    assert_eq!((detail.total, detail.summary.total_tokens), (1, 23));
    let row = json!(detail.items[0]);
    assert_eq!(row["inputTokens"], 6);
    assert_eq!(row["outputTokens"], 10);
    assert_eq!(row["cacheReadTokens"], 4);
    assert_eq!(row["cacheCreationTokens"], 3);
    assert_eq!(row["source"]["shareId"], "s");
    store
        .conn
        .lock()
        .await
        .execute("DELETE FROM share_request_logs", [])
        .unwrap();
    assert_eq!(
        store.usage_conversations(BUYER, "1w").await.unwrap().total,
        2
    );
    assert_eq!(
        store
            .usage_conversation(BUYER, "1w", "s:mine")
            .await
            .unwrap()
            .total,
        1
    );
}

#[tokio::test]
async fn request_union_retains_all_three_tops_once_and_the_full_summary() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    store.reload_pricing_catalog().await.unwrap();
    let now = Utc::now().timestamp();
    {
        let c = store.conn.lock().await;
        for i in 0..405 {
            let mut r = test_share_request_log_entry(&format!("r{i}"), "s", now - i);
            r.session_id = Some("long".into());
            r.user_email = Some(BUYER.into());
            r.input_tokens = 4 * (i as u32 + 1);
            r.latency_ms = if (150..250).contains(&i) { 50000 } else { 1 };
            if i == 0 {
                r.status_code = 502;
                r.input_tokens = 0;
                r.output_tokens = 0;
            }
            upsert_share_request_log_tx(&c, "inst", r).unwrap();
        }
    }
    let d = store
        .usage_conversation(BUYER, "7d", "s:long")
        .await
        .unwrap();
    assert_eq!(
        (
            d.total,
            d.items.len(),
            d.summary.value.requests,
            d.summary.failed
        ),
        (405, 300, 404, 1)
    );
    let times = d
        .items
        .iter()
        .map(|r| r.at_ms)
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(times.len(), 300);
    assert!(d.items.iter().any(|r| r.status_code == 502));
    for i in (0..100).chain(150..250).chain(305..405) {
        assert!(times.contains(&((now - i) * 1000)));
    }
}

#[tokio::test]
#[ignore = "manual 100k-row timing on a release build"]
async fn time_consumer_overhead_and_conversation_detail() {
    use std::time::{Duration, Instant};
    let store = AppStore::new_in_memory_for_tests().unwrap();
    store.reload_pricing_catalog().await.unwrap();
    let now = Utc::now().timestamp();
    store.conn.lock().await.execute("WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<100000)
        INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
        app_type,model,request_model,actual_model,status_code,latency_ms,first_token_ms,input_tokens,output_tokens,
        cache_read_tokens,cache_creation_tokens,is_streaming,user_email,created_at,started_at_ms,session_id,agent_key,client_family)
        SELECT 'r'||i,'inst','s','name','p','p','codex','gpt-5','gpt-5','gpt-5',200,1200,350,10000,200,
            iif(i%31=0,0,60000),0,1,?1,?2-i*4,(?2-i*4)*1000,'c'||(i%600),'codex','codex' FROM t",params![BUYER,now]).unwrap();
    // The previous projection, page locks, price path and aggregations.
    let window = normalize_account_usage_period("7d").unwrap();
    let start = Instant::now();
    let mut baseline = Usage::new(&window, true);
    baseline
        .read_consumer(&store, Some(BUYER), &window)
        .await
        .unwrap();
    let previous = baseline.consumer(&window);
    let old = start.elapsed();
    let start = Instant::now();
    let page = store.usage_consumer(BUYER, "7d").await.unwrap();
    let overview = start.elapsed();
    let start = Instant::now();
    let rows = store.usage_conversations(BUYER, "7d").await.unwrap();
    let list = start.elapsed();
    let start = Instant::now();
    let d = store.usage_conversation(BUYER, "7d", "s:c1").await.unwrap();
    let detail = start.elapsed();
    let extra = (overview + list).saturating_sub(old);
    eprintln!(
        "baseline={old:?} overview={overview:?} list={list:?} extra={extra:?} detail={detail:?}"
    );
    assert_eq!(page.value.usd_micros, previous.value.usd_micros);
    assert_eq!(
        (page.value.requests, rows.total, d.total),
        (100000, 600, 167)
    );
    assert!(extra <= Duration::from_millis(300));
}

#[tokio::test]
async fn documented_consumer_totals_and_detail_use_different_failure_counts() {
    let store = market_fixture().await;
    let page = json!(store.usage_consumer(BUYER, "7d").await.unwrap());
    let list = json!(store.usage_conversations(BUYER, "7d").await.unwrap());
    let detail = json!(store.usage_conversation(BUYER, "7d", "none").await.unwrap());
    assert_eq!(page["wait"]["totalMs"], 100);
    assert_eq!(list["items"][0], detail["summary"]);
    assert_eq!(list["rest"]["count"], 0);
    assert_eq!(detail["summary"]["requests"], 1);
    assert_eq!(detail["summary"]["failed"], 1);
    assert_eq!(detail["total"], 2);
    assert!(
        detail["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["statusCode"] == 400)
    );
    assert!(page.get("cacheMiss").is_none());
}

#[tokio::test]
async fn detail_trims_whitespace_and_keeps_opaque_ids_distinct() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let now = Utc::now().timestamp();
    {
        let c = store.conn.lock().await;
        for (i, sid) in [
            " x ",
            "\t\u{3000}x\n",
            "xy",
            "\t ",
            "secret text",
            "sk-test",
        ]
        .into_iter()
        .enumerate()
        {
            let mut r = test_share_request_log_entry(&format!("f{i}"), "s", now);
            r.user_email = Some(BUYER.into());
            r.session_id = Some(sid.into());
            upsert_share_request_log_tx(&c, "inst", r).unwrap();
        }
    }
    let list = store.usage_conversations(BUYER, "7d").await.unwrap();
    assert_eq!(list.total, 5);
    for row in list.items {
        assert!(!row.id.contains("secret") && !row.id.contains("sk-test"));
        let d = store
            .usage_conversation(BUYER, "7d", &row.id)
            .await
            .unwrap();
        assert_eq!(d.total, if row.id == "s:x" { 2 } else { 1 });
        assert_eq!(json!(d.summary), json!(row));
    }
}
