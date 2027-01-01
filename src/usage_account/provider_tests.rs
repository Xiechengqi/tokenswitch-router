use super::*;

const OWNER: &str = "owner@example.com";

async fn provider_fixture() -> AppStore {
    let mut store = AppStore::new_in_memory_for_tests().unwrap();
    store.market_email = Arc::new(" Relay@Example.org ".into());
    store.reload_pricing_catalog().await.unwrap();
    insert_installation(&store, "inst").await;
    insert_share(&store, "inst", "s", "small--node", "active").await;
    store
}

#[tokio::test]
async fn provider_snapshot_keeps_both_cursor_orders_and_deduplicates_across_pages() {
    let store = provider_fixture().await;
    let n = PAGE_SIZE as i64 + 7;
    let now = Utc::now() - Duration::seconds(5);
    let writer = store.conn.lock().await;
    writer.execute("WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<?1)
        INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
            app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,
            cache_creation_tokens,is_streaming,user_email,created_at)
        SELECT 'r'||i,'inst','s','name','p','p','codex','gpt-5','gpt-5',200,1,4,0,0,0,0,?2,?3 FROM t",
        params![2*n,BUYER,now.timestamp()]).unwrap();
    writer.execute("WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<?1)
        INSERT INTO gateway_request_observations(request_id,gateway_id,share_id,request_agent,actual_model,status,input_tokens,created_at,observed_at)
        SELECT 'r'||i,'g','s','codex','gpt-5','success',8,?2,?2 FROM t",
        params![n,now.to_rfc3339()]).unwrap();
    let usage = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        store.usage_provider(OWNER, "7d"),
    )
    .await
    .unwrap()
    .unwrap();
    drop(writer);
    assert_eq!(usage.value.requests, 2 * n as u64);
    assert_eq!(usage.total_tokens, 12 * n as u64);
    assert_eq!(usage.value.usd_micros, Some((15 * n).to_string()));
    assert_eq!(
        usage.installations[0].shares[0].callers[0].value.requests,
        n as u64
    );
}

#[tokio::test]
async fn provider_open_failure_never_falls_back_to_the_writer_or_caches_an_error() {
    let mut store = AppStore::new_in_memory_for_tests().unwrap();
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let file = dir.path().join("usage.sqlite");
    let moved = dir.path().join("moved.sqlite");
    let c = crate::test_support::database_at(&file).unwrap();
    store.conn = Arc::new(crate::database_lock::DatabaseLock::new(c));
    std::fs::rename(&file, &moved).unwrap();
    assert!(store.usage_provider(OWNER, "7d").await.is_err());
    assert!(!file.exists());
    std::fs::rename(moved, file).unwrap();
    assert!(store.usage_provider(OWNER, "7d").await.is_ok());
    let memory = crate::test_support::in_memory_store();
    assert_eq!(
        memory
            .usage_provider(OWNER, "7d")
            .await
            .unwrap()
            .total_tokens,
        0
    );
}

#[tokio::test]
#[ignore = "manual 100k-row timing on a release build"]
async fn time_provider_people_overhead() {
    use std::time::{Duration, Instant};
    let store = provider_fixture().await;
    store.conn.lock().await.execute("WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<100000)
        INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
            app_type,model,request_model,actual_model,status_code,stream_status,latency_ms,input_tokens,output_tokens,
            cache_read_tokens,cache_creation_tokens,is_streaming,user_email,created_at)
        SELECT 'r'||i,'inst','s','name','p','p','codex','gpt-5','gpt-5','gpt-5',iif(i%50=0,504,200),
            iif(i%50=0,'timeout',NULL),1200,10000,200,60000,0,1,'user'||(i%150)||'@example.org',?1-i*4 FROM t",
        params![Utc::now().timestamp()]).unwrap();
    let window = normalize_account_usage_period("7d").unwrap();
    let start = Instant::now();
    // Original one-Share projection, page locks, pricing and caller totals.
    let mut previous = Usage::new(&window, true);
    previous.installations = Some(BTreeMap::new());
    previous.read_share(&store, "s", &window).await.unwrap();
    let old = start.elapsed();
    let start = Instant::now();
    let page = store.usage_provider(OWNER, "7d").await.unwrap();
    let elapsed = start.elapsed();
    let extra = elapsed.saturating_sub(old);
    eprintln!("baseline={old:?} provider={elapsed:?} extra={extra:?}");
    assert_eq!(page.value.requests, 100_000);
    assert_eq!(page.value.usd_micros, previous.totals.value().usd_micros);
    assert_eq!(page.total_tokens, previous.totals.tokens.total());
    assert!(extra <= Duration::from_millis(300));
}

#[test]
fn explicit_causes_precede_http_defaults_and_never_guess_a_cancellation() {
    use people::Failure::{Cancelled, Reason};
    for (status, kind, stream, message, reason) in [
        (429, "value_quota_busy", "", "", "busy"),
        (409, "", "concurrency_limited", "", "busy"),
        (503, "tokenswitch_upstream_capacity_shed", "", "", "busy"),
        (
            409,
            "",
            "",
            r#"{"code":"tokenswitch_share_concurrency_limit_exceeded"}"#,
            "busy",
        ),
        (403, "value_quota_exhausted", "", "", "quota"),
        (429, "", "", "tokenswitch_user_quota_exceeded", "quota"),
        (429, "", "", "", "limited"),
        (401, "", "", "", "denied"),
        (403, "", "", "", "denied"),
        (404, "", "", "", "denied"),
        (409, "SHARE_CAPABILITY_DISABLED", "", "", "denied"),
        (422, "", "client_error", "", "request"),
        (400, "", "", "timeout 参数不对", "request"),
        (400, "", "", "invalid read_timeout parameter", "request"),
        (401, "", "", "login timed out", "denied"),
        (403, "", "", "授权超时", "denied"),
        (404, "", "", "timeout not found", "denied"),
        (429, "", "", "retry after timeout", "limited"),
        (408, "", "", "", "request"),
        (408, "", "", "Request TIMED OUT", "timeout"),
        (500, "", "", "upstream timeout", "timeout"),
        (599, "", "", "上游超时", "timeout"),
        (600, "", "", "timed out", "other"),
        (400, "timeout", "", "", "timeout"),
        (403, "first_event_timeout", "", "", "timeout"),
        (429, "", "", "router_stream_idle_timeout", "timeout"),
        (429, "", "", r#"{"code":"tokenswitch_timeout"}"#, "timeout"),
        (520, "", "router_stream_idle_timeout", "", "timeout"),
        (504, "", "", "", "timeout"),
        (502, "", "timeout", "", "timeout"),
        (502, "", "", "First token timed out after 120 s", "timeout"),
        (503, "tokenswitch_timeout", "", "", "timeout"),
        (502, "first_event_timeout", "", "", "timeout"),
        (502, "", "router_stream_idle_timeout", "", "timeout"),
        (502, "", "", "上游等待首字超时", "timeout"),
        (520, "", "timeout", "", "timeout"),
        (520, "", "", "timeout", "upstream"),
        (500, "", "interrupted", "", "upstream"),
        (600, "", "", "", "other"),
    ] {
        assert_eq!(
            people::failure(status, kind, stream, message),
            Some(Reason(reason)),
            "{status} {kind} {stream} {message}"
        );
    }
    for (status, kind, stream) in [
        (499, "quota_exceeded", ""),
        (502, "downstream_cancelled", ""),
        (500, "", "client_cancelled"),
        (408, "request_cancelled", ""),
    ] {
        assert_eq!(people::failure(status, kind, stream, ""), Some(Cancelled));
    }
    assert_eq!(
        people::failure(200, "client_cancelled", "timeout", ""),
        None
    );
}

#[test]
fn people_count_failures_with_and_without_usage_and_keep_empty_requests_unchanged() {
    let window = normalize_account_usage_period("24h").unwrap();
    let mut usage = Usage::new(&window, true);
    usage.people = Some(people::People::default());
    for (status, tokens) in [(200, 0), (502, 0), (499, 0), (499, 2), (429, 3)] {
        usage.record(Request {
            caller: BUYER.into(),
            share: "s".into(),
            model: "m".into(),
            at: window.end.timestamp(),
            status_code: status,
            failed: status >= 400,
            failure: people::failure(status, "", "", ""),
            tokens: TokenSplit {
                input: tokens,
                ..Default::default()
            },
            ..Default::default()
        });
    }
    assert_eq!(usage.empty, 2);
    assert_eq!(usage.totals.requests, 2);
    let people = usage.people.unwrap();
    assert_eq!((people.failed, people.cancelled), (2, 2));
}

fn assert_conserved(page: &serde_json::Value) {
    let people = page["people"].as_array().unwrap();
    let rest = &page["peopleRest"];
    let split = &page["split"];
    let groups = [
        &split["owner"],
        &split["others"],
        &split["tokenMarket"],
        &split["unnamed"],
    ];
    assert_eq!(
        page["peopleTotal"],
        people.len() + rest["count"].as_u64().unwrap() as usize
    );
    for rows in [
        people.iter().chain([rest]).collect::<Vec<_>>(),
        groups.to_vec(),
    ] {
        for key in [
            "requests",
            "inputTokens",
            "outputTokens",
            "cacheReadTokens",
            "cacheCreationTokens",
            "totalTokens",
            "failedRequests",
            "cancelledRequests",
        ] {
            assert_eq!(
                page[key],
                rows.iter().map(|r| r[key].as_u64().unwrap()).sum::<u64>(),
                "{key}"
            );
        }
        let micros = rows
            .iter()
            .filter_map(|r| r["usdMicros"].as_str())
            .map(|n| n.parse::<i128>().unwrap())
            .reduce(|a, b| a + b);
        assert_eq!(page["usdMicros"], json!(micros.map(|n| n.to_string())));
        assert_eq!(page["unpriced"], rows.iter().any(|r| r["unpriced"] == true));
    }
    for person in people {
        let daily = person["daily"].as_array().unwrap();
        assert_eq!(daily.len(), page["daily"].as_array().unwrap().len());
        let mut amount = None;
        for (i, day) in daily.iter().enumerate() {
            assert_eq!(day["date"], page["daily"][i]["date"]);
            if let Some(n) = day["usdMicros"].as_str() {
                *amount.get_or_insert(0i128) += n.parse::<i128>().unwrap();
            }
        }
        assert_eq!(person["usdMicros"], json!(amount.map(|n| n.to_string())));
        assert_eq!(
            person["totalTokens"],
            daily
                .iter()
                .map(|d| d["totalTokens"].as_u64().unwrap())
                .sum::<u64>()
        );
        assert_eq!(
            person["failedRequests"],
            person["failureReasons"]
                .as_object()
                .unwrap()
                .values()
                .map(|v| v.as_u64().unwrap())
                .sum::<u64>()
        );
    }
}

#[tokio::test]
async fn people_reconcile_across_installations_failures_market_and_unnamed_gateway() {
    let store = provider_fixture().await;
    insert_installation(&store, "other").await;
    insert_share(&store, "other", "t", "big--node", "active").await;
    insert_share(&store, "inst", "private", "secret--node", "active").await;
    let now = Utc::now().timestamp() - 10;
    {
        let c = store.conn.lock().await;
        c.execute(
            "UPDATE shares SET owner_email='stranger@example.org' WHERE share_id='private'",
            [],
        )
        .unwrap();
        for (id, share, email, status, input) in [
            ("own", "s", " Owner@EXAMPLE.com ", 200, 100),
            ("first", "s", " BUYER@example.org ", 200, 200),
            ("last", "t", BUYER, 502, 300),
            ("busy", "s", "locked@example.org", 429, 0),
            ("cancel", "s", "locked@example.org", 499, 0),
            ("market", "s", "relay@example.org", 200, 20),
            ("market2", "t", " RELAY@EXAMPLE.ORG ", 409, 40),
            ("gateway", "s", "hidden@example.org", 200, 2000),
            ("bad-json", "t", "locked@example.org", 404, 0),
            ("silent", "s", "silent@example.org", 200, 0),
            ("foreign", "private", "foreign@example.org", 400, 9999),
        ] {
            let mut log =
                test_share_request_log_entry(id, share, now - if id == "first" { 7200 } else { 0 });
            log.user_email = Some(email.into());
            log.session_id = Some("private-session".into());
            log.agent_key = Some("private-tool".into());
            log.input_tokens = input;
            log.output_tokens = 0;
            log.status_code = status;
            if id == "first" {
                log.output_tokens = 13;
                log.cache_read_tokens = 7;
                log.cache_creation_tokens = 3;
            } else if id == "last" {
                log.actual_model = "not-in-catalog".into();
                log.stream_status = Some("timeout".into());
            } else if id == "busy" {
                log.service_terminal = Some(crate::models::ShareServiceTerminal {
                    outcome: "rate_limited".into(),
                    failure_kind: Some("value_quota_busy".into()),
                    completed_at_ms: now * 1000,
                });
            } else if id == "market2" {
                log.error_message =
                    Some("private-error tokenswitch_user_concurrency_limit_exceeded".into());
            }
            upsert_share_request_log_tx(&c, if share == "t" { "other" } else { "inst" }, log)
                .unwrap();
        }
        c.execute("UPDATE share_request_logs SET service_terminal_json='invalid' WHERE request_id='bad-json'", []).unwrap();
        for (id, status, code, tokens) in [
            ("gateway", 429, "tokenswitch_user_quota_exceeded", 9),
            ("cancel-g", 502, "client_cancelled", 0),
        ] {
            c.execute("INSERT INTO gateway_request_observations(request_id,gateway_id,share_id,request_agent,actual_model,
                status,status_code,error_message,input_tokens,created_at,observed_at)
                VALUES(?1,'g','s','codex','gpt-5','error',?2,?3,?4,?5,?5)",
                params![id,status,code,tokens,DateTime::from_timestamp(now,0).unwrap().to_rfc3339()]).unwrap();
        }
    }
    for period in ["24h", "7d", "30d"] {
        let page = json!(
            store
                .usage_provider(" OWNER@Example.com ", period)
                .await
                .unwrap()
        );
        assert_conserved(&page);
        assert_eq!(page["peopleTotal"], 5);
        assert_eq!(page["totalTokens"], 692);
        assert_eq!(page["requests"], 6);
        assert_eq!(page["failedRequests"], 5);
        assert_eq!(page["cancelledRequests"], 2);
        assert_eq!(page["emptyRequests"], 4);
        assert_eq!(page["split"]["owner"]["totalTokens"], 100);
        assert_eq!(page["split"]["others"]["count"], 2);
        assert_eq!(page["split"]["others"]["totalTokens"], 523);
        assert_eq!(page["split"]["tokenMarket"]["requests"], 2);
        assert_eq!(page["split"]["unnamed"]["totalTokens"], 9);
        let rows = page["people"].as_array().unwrap();
        let named = |email: &str| rows.iter().find(|p| p["email"] == email).unwrap();
        assert_eq!(named(OWNER)["kind"], "owner");
        let buyer = named(BUYER);
        assert_eq!(buyer["shares"].as_array().unwrap().len(), 2);
        assert_eq!(buyer["shares"][1]["failedRequests"], 1);
        assert_eq!(buyer["shares"][0]["subdomain"], "small--node");
        assert_eq!(buyer["failureReasons"], json!({"timeout":1}));
        assert_eq!(buyer["lastMs"], now * 1000);
        assert_eq!(buyer["unpriced"], true);
        assert!(buyer["usdMicros"].is_string());
        assert!(buyer["models"][1]["usdMicros"].is_null());
        let locked = named("locked@example.org");
        assert_eq!(locked["requests"], 0);
        assert_eq!(locked["cancelledRequests"], 1);
        assert_eq!(locked["failureReasons"], json!({"busy":1,"denied":1}));
        assert_eq!(locked["shares"][0]["failedRequests"], 1);
        assert_eq!(locked["unpriced"], false);
        let by_kind = |kind: &str| rows.iter().find(|p| p["kind"] == kind).unwrap();
        assert_eq!(by_kind("tokenMarket")["failureReasons"], json!({"busy":1}));
        assert_eq!(by_kind("unnamed")["failureReasons"], json!({"quota":1}));
        for secret in [
            "secret--node",
            "foreign@",
            "hidden@",
            "silent@",
            "private-session",
            "private-tool",
            "private-error",
            "sessionId",
            "conversation",
            "requestId",
            "errorMessage",
            "failureKind",
            "agentKey",
            "\"tool\"",
        ] {
            assert!(!page.to_string().contains(secret), "{secret}");
        }
    }
    let other = json!(
        store
            .usage_provider("stranger@example.org", "7d")
            .await
            .unwrap()
    );
    assert_eq!(other["peopleTotal"], 1);
    assert_eq!(other["people"][0]["email"], "foreign@example.org");
    let none = json!(store.usage_provider(BUYER, "7d").await.unwrap());
    assert_eq!(none["peopleTotal"], 0);
    assert_conserved(&none);
}

#[tokio::test]
async fn people_keep_three_disjoint_tops_and_merge_the_rest_without_losing_partial_prices() {
    let store = provider_fixture().await;
    let now = Utc::now().timestamp() - 1;
    {
        let c = store.conn.lock().await;
        for i in 0..410 {
            let mut r = test_share_request_log_entry(&format!("r{i}"), "s", now - i);
            r.user_email = Some(format!("p{i}@example.org"));
            r.input_tokens = if i >= 310 { 1000 } else { 4 };
            r.output_tokens = 0;
            if (100..200).contains(&i) {
                r.status_code = 503;
                r.input_tokens = 0;
            }
            if i == 202 {
                r.actual_model = "not-priced".into();
            }
            if i == 210 {
                r.status_code = 499;
            }
            upsert_share_request_log_tx(&c, "inst", r).unwrap();
        }
    }
    let page = json!(store.usage_provider(OWNER, "7d").await.unwrap());
    assert_conserved(&page);
    assert_eq!(page["peopleTotal"], 410);
    let rows = page["people"].as_array().unwrap();
    assert_eq!(rows.len(), 300);
    for i in (0..200).chain(310..410) {
        assert!(
            rows.iter()
                .any(|p| p["email"] == format!("p{i}@example.org"))
        );
    }
    assert_eq!(page["peopleRest"]["count"], 110);
    assert_eq!(page["peopleRest"]["cancelledRequests"], 1);
    assert_eq!(page["peopleRest"]["unpriced"], true);
    assert_eq!(page["peopleRest"]["usdMicros"], "545");
}

#[tokio::test]
async fn person_shares_and_models_have_separate_caps_and_unpriced_groups_keep_tokens() {
    let store = provider_fixture().await;
    let now = Utc::now().timestamp() - 1;
    for i in 1..=12 {
        let id = format!("s{i}");
        insert_share(&store, "inst", &id, &format!("node-{i}"), "active").await;
        let mut r = test_share_request_log_entry(&format!("log{i}"), &id, now);
        r.user_email = Some(OWNER.into());
        r.actual_model = format!("unpriced-{i}");
        r.input_tokens = i;
        upsert_share_request_log_tx(&*store.conn.lock().await, "inst", r).unwrap();
    }
    let page = json!(store.usage_provider(OWNER, "7d").await.unwrap());
    assert_conserved(&page);
    let p = &page["people"][0];
    assert_eq!(p["shares"].as_array().unwrap().len(), 10);
    assert_eq!(p["shares"][0]["shareId"], "s12");
    assert_eq!(p["sharesRest"], 2);
    assert_eq!(p["models"].as_array().unwrap().len(), 5);
    assert_eq!(p["models"][0]["model"], "unpriced-12");
    assert_eq!(p["modelsRest"], 7);
    assert_eq!(p["unpriced"], true);
    assert!(p["usdMicros"].is_null());
    store
        .conn
        .lock()
        .await
        .execute("DELETE FROM share_request_logs", [])
        .unwrap();
    assert_eq!(
        page,
        json!(store.usage_provider(OWNER, "1w").await.unwrap())
    );
}

#[tokio::test]
async fn provider_fields_never_appear_in_card_global_or_consumer_json() {
    let store = market_fixture().await;
    let settings = store.get_usage_card_settings(BUYER).await.unwrap();
    let (_, card) = store
        .usage_consumer_by_user_id(&settings.user_id, "7d")
        .await
        .unwrap()
        .unwrap();
    for page in [
        json!(card),
        json!(store.usage_global("7d").await.unwrap()),
        json!(store.usage_consumer(BUYER, "7d").await.unwrap()),
    ] {
        let text = page.to_string();
        for key in [
            "people",
            "peopleRest",
            "peopleTotal",
            "split",
            "failedRequests",
            "cancelledRequests",
            "failureReasons",
            "sharesRest",
            "modelsRest",
            "lastMs",
            "unnamed",
            "others",
        ] {
            assert!(!text.contains(&format!("\"{key}\":")), "{key}");
        }
    }
}

#[tokio::test]
async fn documented_gateway_status_falls_back_to_receipt_without_naming_the_caller() {
    let store = provider_fixture().await;
    {
        let c = store.conn.lock().await;
        let now = Utc::now() - Duration::seconds(1);
        let mut log = test_share_request_log_entry("matched", "s", now.timestamp());
        log.user_email = Some(BUYER.into());
        log.status_code = 504;
        log.input_tokens = 0;
        log.output_tokens = 0;
        upsert_share_request_log_tx(&c, "inst", log).unwrap();
        for id in ["matched", "missing-status"] {
            c.execute("INSERT INTO gateway_request_observations(request_id,gateway_id,share_id,request_agent,status,
                error_message,created_at,observed_at) VALUES(?1,'g','s','codex','error','timeout',?2,?2)",
                params![id,now.to_rfc3339()]).unwrap();
        }
    }
    let page = json!(store.usage_provider(OWNER, "24h").await.unwrap());
    assert_conserved(&page);
    assert_eq!(page["requests"], 0);
    assert_eq!(page["emptyRequests"], 1);
    assert_eq!(page["failedRequests"], 1);
    assert_eq!(page["peopleTotal"], 1);
    assert_eq!(page["people"][0]["kind"], "unnamed");
    assert_eq!(page["people"][0]["failureReasons"], json!({"timeout":1}));
    assert!(!page.to_string().contains(BUYER));
}

#[tokio::test]
async fn only_failed_provider_rows_project_failure_evidence() {
    for scope in [
        LogScope::Consumer,
        LogScope::Conversation,
        LogScope::Card,
        LogScope::Global,
    ] {
        let sql = log_sql(scope);
        assert!(!sql.contains("error_message"));
        // Consumer queries may inspect the terminal only inside the numeric latency expression.
        let projected = if matches!(scope, LogScope::Consumer | LogScope::Conversation) {
            let (before, rest) = sql.split_once("l.client_family,").unwrap();
            let (duration, after) = rest.split_once("END AS latency_ms,").unwrap();
            assert!(duration.trim_start().starts_with("CASE"));
            format!("{before}{after}")
        } else {
            sql
        };
        for key in ["stream_status", "service_terminal_json"] {
            assert!(!projected.contains(key), "{key}");
        }
    }
    let store = provider_fixture().await;
    let now = Utc::now().timestamp();
    let c = store.conn.lock().await;
    for status in [200, 403] {
        let mut r = test_share_request_log_entry(&format!("check-{status}"), "s", now);
        r.status_code = status;
        r.stream_status = Some("completed".into());
        r.error_message = Some("private text".into());
        r.service_terminal = Some(crate::models::ShareServiceTerminal {
            outcome: "client_error".into(),
            failure_kind: Some("quota_exceeded".into()),
            completed_at_ms: now * 1000,
        });
        upsert_share_request_log_tx(&c, "inst", r).unwrap();
    }
    let rows = c
        .prepare(&log_sql(LogScope::Provider))
        .unwrap()
        .query_map(params!["s", now - 1, now + 1, 0], |r| {
            Ok((
                r.get::<_, i64>(11)?,
                r.get::<_, Option<String>>(19)?,
                r.get::<_, Option<String>>(20)?,
                r.get::<_, Option<String>>(21)?,
            ))
        })
        .unwrap()
        .collect::<crate::db::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (200, None, None, None),
            (
                403,
                Some("quota_exceeded".into()),
                Some("completed".into()),
                Some("private text".into())
            )
        ]
    );
}
