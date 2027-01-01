use super::*;
use super::{
    cache::{CACHE_LIMIT, ViewCache},
    pages::{LogScope, PAGE_SIZE, log_sql, orders_sql},
};
use crate::store::{
    tests::{insert_installation, insert_share, test_share_request_log_entry},
    upsert_share_request_log_tx,
};
use serde_json::json;
const BUYER: &str = "buyer@example.org";

#[tokio::test]
async fn private_usage_reads_in_one_read_only_transaction_and_releases_the_permit() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let permits = store.conn.readers.available_permits();
    let period = store
        .with_usage_snapshot(
            normalize_account_usage_period("1w").unwrap(),
            move |c, _, window| {
                assert!(!c.is_autocommit());
                assert!(c.execute("DELETE FROM users WHERE 0", []).is_err());
                Ok(window.period.clone())
            },
            |period, _| Ok(period),
        )
        .await
        .unwrap();
    assert_eq!(period, "7d");
    assert_eq!(store.conn.readers.available_permits(), permits);
}

async fn market_fixture() -> AppStore {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    store.reload_pricing_catalog().await.unwrap();
    let user = store.ensure_user_by_email(BUYER).await.unwrap();
    let now = Utc::now().timestamp();
    let c = store.conn.lock().await;
    let tokens = |input| {
        serde_json::to_string(&ValueTokens {
            fresh_input: input,
            ..Default::default()
        })
        .unwrap()
    };
    let buyer = user.id.as_str();
    let standard = r#"{"tier":"standard"}"#;
    for (id, buyer, status, seq, input, paid, payout, terms) in [
        (
            "order", buyer, "success", 1, 999, 86_400, "credited", standard,
        ),
        ("cut", buyer, "interrupted", 2, 80, 0, "credited", "invalid"),
        ("fail", buyer, "failed", 3, 0, 0, "credited", "{}"),
        (
            "other",
            "another-buyer",
            "success",
            4,
            555,
            0,
            "credited",
            "{}",
        ),
        ("refund", buyer, "success", 5, 40, 43_200, "refunded", "{}"),
    ] {
        c.execute("INSERT INTO market_wallet_holds(id,user_id,asset_code,source_kind,source_id,purpose,amount_units,remaining_units,status,created_at,updated_at)
              VALUES(?1,?2,'USD','token_order',?1,'generation',86400,0,'captured','2026-01-01','2026-01-01')",params![id,buyer]).unwrap();
        c.execute("INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,deadline_ms,
            status,seller,share_id,attempt_id,input_estimate,input_cap,output_cap,reserve_units,settlement_seq,settled_ms,paid_units,due_units,unlock_ms,payout,usage_json)
            VALUES(?1,?2,'key',?1,'req','gpt-5',?3,?1,?4,?4+10,?5,'seller','s',?1||'-last',0,1000,100,86400,?6,?4+5,?7,?7,?4+9,?8,?9)",
            params![id,buyer,terms,now*1000,status,seq,paid,payout,(input>0).then(||tokens(input))]).unwrap();
    }
    let decision = json!({"usage":ValueTokens{fresh_input:120, output:10,cache_read:8,cache_write5m:2, ..Default::default()}});
    c.execute("INSERT INTO token_market_contracts(order_id,version,wait_ms,stop_limit,decision_json) VALUES('order',2,1,1,?1)",params![decision.to_string()]).unwrap();
    for (id, order, n, status) in [
        ("try", "order", 1, 500),
        ("order-last", "order", 2, 200),
        ("fail-last", "fail", 1, 503),
    ] {
        c.execute("INSERT INTO token_market_attempts(id,order_id,position,seller,share_id,model,pool,binding,generation,account_generation,started_ms,finished_ms,http_status)
            VALUES(?1,?2,?3,'seller','s','gpt-5',?1,'{}',1,1,1,2,?4)",params![id,order,n,status]).unwrap();
    }
    for id in ["share", "order", "try", "order-last", "silent", "bad"] {
        let mut l = test_share_request_log_entry(id, "s", now);
        if id == "order-last" {
            l.user_email = Some("token@example.org".into());
            l.effective_service_tier = Some("priority".into());
        } else {
            l.user_email = Some(BUYER.into());
        }
        l.input_tokens = if matches!(id, "silent" | "bad") {
            0
        } else {
            100
        };
        l.output_tokens = 0;
        if id == "bad" {
            l.status_code = 400;
            l.model.clear();
            l.actual_model.clear();
        }
        upsert_share_request_log_tx(&c, "inst", l).unwrap();
    }
    drop(c);
    store
}

#[tokio::test]
async fn market_uses_buyer_and_settlement_once_even_with_retries() {
    let store = market_fixture().await;
    let result = store.usage_consumer(BUYER, "7d").await.unwrap();
    let data = json!(result);
    assert_eq!(data["requests"], 4);
    assert_eq!(data["emptyRequests"], 2);
    assert_eq!(data["totalTokens"], 360);
    assert_eq!(data["byShare"][0]["totalTokens"], 100);
    assert_eq!(data["models"].as_array().unwrap().len(), 1);
    assert_eq!(data["models"][0]["requests"], 4);
    let market = &data["tokenMarket"];
    // The refund keeps its 40 tokens and 50 micros of value, but no payment.
    assert_eq!(market["totalTokens"], 260);
    assert_eq!(market["requests"], 3);
    assert_eq!(market["paidUsdMicros"], "10000");
    // The standard contract is worth 251 micros despite the seller's priority log.
    assert_eq!(market["usdMicros"], "401"); // 251 + 100 + 50
    assert_eq!(data["usdMicros"], "526");
    assert_eq!(data["daily"][6]["usdMicros"], data["usdMicros"]);
    assert_eq!(store.usage_global("7d").await.unwrap().total_tokens, 400);
    let other = json!(
        store
            .usage_consumer("stranger@example.org", "7d")
            .await
            .unwrap()
    );
    assert_eq!(other["totalTokens"], 0);
    assert!(other.get("tokenMarket").is_none());
}

#[test]
fn consumer_shares_sort_by_value_then_tokens_with_missing_prices_last() {
    let window = normalize_account_usage_period("7d").unwrap();
    let mut usage = Usage::new(&window, true);
    for (id, input, micros) in [
        ("missing", 500, None),
        ("fewer", 100, Some(20)),
        ("more", 200, Some(20)),
        ("top", 50, Some(30)),
    ] {
        let share = usage.shares.entry((String::new(), id.into())).or_default();
        share.totals.add(
            &TokenSplit {
                input,
                ..Default::default()
            },
            micros.map(|n| [n, 0, 0, 0]),
        );
    }
    let rows = usage.consumer(&window).by_share;
    assert_eq!(
        rows.iter().map(|r| r.share_id.as_str()).collect::<Vec<_>>(),
        ["top", "more", "fewer", "missing"]
    );
}

#[tokio::test]
async fn context_is_per_request_and_missing_prices_are_lower_bounds() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    store.reload_pricing_catalog().await.unwrap();
    {
        let c = store.conn.lock().await;
        for (i, input) in [150000, 150000, 200000, 1].into_iter().enumerate() {
            let mut l =
                test_share_request_log_entry(&format!("req{i}"), "s", Utc::now().timestamp());
            l.user_email = Some(BUYER.into());
            l.model = if i == 3 {
                "not-in-catalog"
            } else {
                "claude-4-sonnet-20250514"
            }
            .into();
            l.actual_model = l.model.clone();
            l.input_tokens = input;
            l.output_tokens = 0;
            if i == 2 {
                l.cache_read_tokens = 10;
                l.cache_creation_tokens = 4;
            }
            upsert_share_request_log_tx(&c, "inst", l).unwrap();
        }
    }
    let data = json!(store.usage_consumer(BUYER, "7d").await.unwrap());
    assert_eq!(data["inputUsdMicros"], "2100000");
    assert_eq!(data["cacheReadUsdMicros"], "6");
    assert_eq!(data["cacheWriteUsdMicros"], "30");
    assert_eq!(data["usdMicros"], "2100036");
    assert_eq!(data["unpricedModels"], json!(["not-in-catalog"]));
    assert_eq!(data["byShare"][0]["unpriced"], true);
    assert!(data["models"][1]["usdMicros"].is_null());
    store
        .conn
        .lock()
        .await
        .execute(
            "ALTER TABLE share_value_owner_model_price_history RENAME TO unavailable",
            [],
        )
        .unwrap();
    let missing = json!(store.usage_consumer(BUYER, "30d").await.unwrap());
    assert_eq!(missing["totalTokens"], 500015);
    assert!(missing["usdMicros"].is_null());
    assert!(missing["daily"][29]["usdMicros"].is_null());
}

#[tokio::test]
async fn equal_seconds_across_pages_are_counted_once() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    store.reload_pricing_catalog().await.unwrap();
    let n = 2 * PAGE_SIZE + 3;
    store.conn.lock().await.execute("WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<?1)
        INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,app_type,model,request_model,status_code,latency_ms,
           input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,is_streaming,user_email,created_at)
        SELECT 'p'||i,'inst','s','name','p','p','codex','gpt-5','gpt-5',200,1,4,0,0,0,0,?2,?3 FROM t",params![n as i64,BUYER,Utc::now().timestamp()]).unwrap();
    let data = json!(store.usage_consumer(BUYER, "7d").await.unwrap());
    assert_eq!(data["requests"], n);
    assert_eq!(data["totalTokens"], n * 4);
    assert_eq!(data["usdMicros"], (n * 5).to_string());
}

fn assert_plan(c: &Connection, sql: &str, index: &str) {
    let plan = c
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap()
        .query_map(params![BUYER, 0, 0, 1], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<crate::db::Result<Vec<_>>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.contains(index) && !plan.contains("SCAN ") && !plan.contains("TEMP B-TREE"),
        "{plan}"
    );
}

#[test]
fn usage_seeks_existing_indexes() {
    let c = crate::test_support::database().unwrap();
    assert_plan(
        &c,
        &log_sql(LogScope::Consumer),
        "idx_share_request_logs_user_email_created",
    );
    assert_plan(
        &c,
        &log_sql(LogScope::Global),
        "idx_share_request_logs_created_at",
    );
    assert_plan(&c, &orders_sql(), "token_market_orders_buyer");
}

#[tokio::test(start_paused = true)]
async fn cache_coalesces_expires_and_stays_bounded() {
    let cache = ViewCache::<usize>::default();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let compute = || async {
        tokio::task::yield_now().await;
        Ok(calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    };
    let (a, b) = tokio::join!(
        cache.get(BUYER, "7d", compute()),
        cache.get(BUYER, "7d", compute())
    );
    assert_eq!(a.unwrap(), b.unwrap());
    tokio::time::advance(std::time::Duration::from_secs(61)).await;
    assert_eq!(cache.get(BUYER, "7d", compute()).await.unwrap(), 1);
    for i in 0..CACHE_LIMIT + 1 {
        cache.get(&i.to_string(), "7d", compute()).await.unwrap();
    }
    assert_eq!(cache.0.lock().await.len(), CACHE_LIMIT);
}

#[tokio::test]
async fn public_json_and_svg_only_contain_token_breakdowns() {
    use crate::embed_usage::{EmbedRenderOptions, render_global_usage_svg, render_user_usage_svg};
    let store = market_fixture().await;
    let settings = store.get_usage_card_settings(BUYER).await.unwrap();
    let private = json!(store.usage_consumer(BUYER, "7d").await.unwrap());
    assert!(private["tokenMarket"]["paidUsdMicros"].is_string());
    let (email, card) = store
        .usage_consumer_by_user_id(&settings.user_id, "7d")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.total_tokens, 360);
    let global = store.usage_global("7d").await.unwrap();
    let opts = EmbedRenderOptions::default();
    for output in [
        json!(card).to_string(),
        json!(global).to_string(),
        render_user_usage_svg(&email, &card, &opts),
        render_global_usage_svg(&global, &opts, "example.org"),
    ] {
        for key in [
            "usd",
            "micros",
            "paid",
            "tokenmarket",
            "token market",
            "byshare",
            "requests",
            "unpriced",
            "$",
        ] {
            assert!(!output.to_ascii_lowercase().contains(key), "{key}");
        }
    }
    store
        .update_usage_card_settings(
            BUYER,
            UpdateUsageCardSettingsRequest {
                public_stats_enabled: false,
            },
        )
        .await
        .unwrap();
    assert!(
        store
            .usage_consumer_by_user_id(&settings.user_id, "7d")
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn provider_logs_and_observations_seek_by_share() {
    let c = crate::test_support::database().unwrap();
    assert_plan(
        &c,
        &log_sql(LogScope::Provider),
        "idx_share_request_logs_share_id",
    );
    assert_plan(
        &c,
        &pages::gateway_sql(),
        "idx_gateway_request_observations_share_time",
    );
}

#[tokio::test]
async fn provider_prices_one_request_per_observation_or_log() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    store.reload_pricing_catalog().await.unwrap();
    insert_installation(&store, "inst").await;
    insert_share(&store, "inst", "s", "small--node", "active").await;
    {
        let c = store.conn.lock().await;
        let now = Utc::now();
        for id in ["direct", "gateway", "fallback", "bad"] {
            let mut l = test_share_request_log_entry(id, "s", now.timestamp());
            l.user_email = Some(BUYER.to_string());
            l.input_tokens = 100;
            l.output_tokens = 0;
            l.client_service_tier = Some("priority".into());
            l.service_tier_decision = Some("server_disabled".into());
            if id == "bad" {
                l.status_code = 500;
                l.input_tokens = 0;
            }
            upsert_share_request_log_tx(&c, "inst", l).unwrap();
        }
        for (id, total, read) in [("gateway", 48, 8), ("fallback", 0, 0)] {
            c.execute("INSERT INTO gateway_request_observations(request_id,gateway_id,share_id,request_agent,actual_model,status,input_tokens,cache_read_tokens,created_at,observed_at)
                VALUES(?1,'g','s','codex','gpt-5','success',?2,?3,?4,?4)",params![id,total,read,now.to_rfc3339()]).unwrap();
        }
    }
    let data = json!(
        store
            .usage_provider("owner@example.com", "7d")
            .await
            .unwrap()
    );
    let inst = &data["installations"][0];
    let share = &inst["shares"][0];
    for group in [&data, inst, share, &share["models"][0], &data["daily"][6]] {
        assert_eq!(group["totalTokens"], 248);
        assert_eq!(group["requests"], 3);
        assert_eq!(group["usdMicros"], "301");
    }
    assert_eq!(data["emptyRequests"], 1);
    assert_eq!(share["callers"][0]["usdMicros"], "125");
    assert_eq!(share["callers"][0]["requests"], 1);
    assert_eq!(
        store
            .usage_consumer(BUYER, "7d")
            .await
            .unwrap()
            .total_tokens,
        100
    );
    assert_eq!(
        store
            .usage_provider(BUYER, "7d")
            .await
            .unwrap()
            .total_tokens,
        0
    );
}

#[tokio::test]
async fn market_page_keeps_every_order_in_the_same_millisecond() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    store.reload_pricing_catalog().await.unwrap();
    let user = store.ensure_user_by_email(BUYER).await.unwrap();
    let n = PAGE_SIZE + 7;
    {
        let c = store.conn.lock().await;
        c.execute(
            "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<?1)
             INSERT INTO market_wallet_holds(id,user_id,asset_code,source_kind,source_id,purpose,
                    amount_units,remaining_units,status,created_at,updated_at)
             SELECT 'h'||i,?2,'USD','token_order','o'||i,'generation',1,0,'captured','2026-01-01','2026-01-01' FROM ids",
            params![n as i64,user.id],
        ).unwrap();
        let usage = serde_json::to_string(&ValueTokens {
            fresh_input: 4,
            ..Default::default()
        })
        .unwrap();
        c.execute(
            "INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,
                started_ms,deadline_ms,status,input_estimate,input_cap,output_cap,reserve_units,settlement_seq,usage_json)
             SELECT source_id,user_id,'key',source_id,'req','gpt-5','{}',id,?1,?1+10,'interrupted',
                0,4,1,1,rowid,?2 FROM market_wallet_holds WHERE user_id=?3",
            params![Utc::now().timestamp_millis(),usage,user.id],
        ).unwrap();
    }
    let usage = store.usage_consumer(BUYER, "7d").await.unwrap();
    let market = usage.token_market.unwrap();
    assert_eq!(market.value.requests, n as u64);
    assert_eq!(market.total_tokens, 4 * n as u64);
    assert_eq!(market.value.usd_micros, Some((5 * n).to_string()));
}

#[path = "conversation_tests.rs"]
mod conversation_tests;

#[path = "provider_tests.rs"]
mod provider_tests;
