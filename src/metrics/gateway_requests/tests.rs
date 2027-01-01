use super::*;
use crate::model_route_traffic::ModelRouteTraffic;
use crate::model_route_traffic::tests::{headers, start};
use crate::test_support::TestDirectory;
use axum::extract::Query;
use serde_json::json;

fn registry(dir: &TestDirectory, enabled: bool) -> Arc<MetricsRegistry> {
    let mut cfg = crate::proxy::tests::proxy_test_config("gateway-history").metrics;
    cfg.enabled = enabled;
    cfg.db_path = dir.path().join("history.db");
    MetricsRegistry::new(cfg)
}

fn query(s: &str) -> RequestQuery {
    Query::try_from_uri(&format!("/?range=7d{s}").parse().unwrap())
        .unwrap()
        .0
}

async fn page(metrics: &MetricsRegistry, user: &str, s: &str) -> Value {
    serde_json::to_value(
        metrics
            .gateway_requests(user.into(), query(s))
            .await
            .unwrap(),
    )
    .unwrap()
}

fn reject(traffic: &ModelRouteTraffic, user: &str, n: u64) {
    traffic.rejected(user, n, start(None), 404, "user_model_route_not_configured");
}

#[test]
fn matches_request_view() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../tests/fixtures/gateway-requests.json"
    ))
    .unwrap();
    for case in cases {
        assert_eq!(
            serde_json::to_value(classify(&case["event"])).unwrap(),
            case["expected"],
            "{}",
            case["name"]
        );
    }
}

#[tokio::test]
async fn answer_models_survive_the_live_snapshot_and_history_reopen() {
    let dir = TestDirectory::new().unwrap();
    let metrics = registry(&dir, true);
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let traffic = &store.model_route_traffic;
    let guard = traffic.begin("u", 1, start(Some("r"))).unwrap();
    let mut h = headers(400);
    h.attempts[0].answer_model = Some("first".into());
    h.attempts[1].answer_model = Some("second".into());
    guard.headers(h);
    drop(guard);
    let snapshot = serde_json::to_value(traffic.snapshot("u", None, None)).unwrap();
    let attempts = &snapshot["events"][0]["attempts"];
    assert_eq!(attempts[0]["answerModel"], "first");
    assert_eq!(attempts[1]["answerModel"], "second");
    metrics.flush_gateway_requests(&store).await.unwrap();
    drop(metrics);

    let reopened = registry(&dir, true);
    let raw: String = reopened
        .store
        .open()
        .unwrap()
        .query_row("SELECT event FROM gateway_requests", [], |r| r.get(0))
        .unwrap();
    let mut event: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(&event["attempts"], attempts);
    let facts = json!(classify(&event));
    for attempt in event["attempts"].as_array_mut().unwrap() {
        attempt.as_object_mut().unwrap().remove("answerModel");
    }
    assert_eq!(json!(classify(&event)), facts);
    for range in ["24h", "7d"] {
        let query = Query::try_from_uri(&format!("/?range={range}").parse().unwrap())
            .unwrap()
            .0;
        let page = reopened.gateway_requests("u".into(), query).await.unwrap();
        assert_eq!(&json!(page)["events"][0]["attempts"], attempts);
    }
}

#[tokio::test]
async fn filters_cover_all_pages_and_replay_keeps_the_first_copy() {
    let dir = TestDirectory::new().unwrap();
    let metrics = registry(&dir, true);
    let traffic = Arc::new(ModelRouteTraffic::new(true));
    for n in 1..=6 {
        reject(&traffic, if n == 5 { "other" } else { "me" }, n);
    }
    let mut batch = traffic.take_history().unwrap();
    let now = chrono::Utc::now();
    for item in &mut batch.items {
        let e = &mut item.event;
        e.started_at = now;
        if e.sequence == "6" {
            e.started_at -= chrono::Duration::days(2);
        } else if e.sequence == "2" || e.sequence == "4" {
            e.agent.agent_key = Some(AgentKey::Codex);
            e.status_code = Some(200);
            if e.sequence == "4" {
                e.attempts = headers(200).attempts;
            }
        } else if e.sequence == "3" {
            e.answer_end = Some(crate::route_answers::AnswerEnd::ClientLeft);
        }
    }
    {
        let mut c = metrics.store.open().unwrap();
        for _ in 0..2 {
            insert(&mut c, &batch.items, batch.instance(), &Names::new()).unwrap();
        }
    }
    batch.committed();
    let first = page(&metrics, "me", "&limit=2").await;
    assert_eq!(first["events"][0]["sequence"], "h4");
    assert_eq!(first["events"][1]["sequence"], "h3");
    assert_eq!(first["tools"], json!({"codex":2,"unknown":3}));
    assert_eq!(
        first["summary"],
        json!({"total":5,"ended":4,"succeeded":2,"switched":1})
    );
    assert_eq!(
        first["oldestAt"],
        json!(chrono::DateTime::from_timestamp_millis(
            (now - chrono::Duration::days(2)).timestamp_millis()
        ))
    );
    let second = page(
        &metrics,
        "me",
        &format!("&limit=2&before={}", first["next"].as_str().unwrap()),
    )
    .await;
    assert_eq!(second["events"][0]["sequence"], "h2");
    assert_eq!(second["events"][1]["sequence"], "h1");
    assert!(second.get("summary").is_none() && second.get("tools").is_none());
    let last = page(
        &metrics,
        "me",
        &format!("&before={}", second["next"].as_str().unwrap()),
    )
    .await;
    assert_eq!(last["events"][0]["sequence"], "h6");
    assert_eq!(last["next"], Value::Null);
    let trouble = page(&metrics, "me", "&tool=codex&trouble=1").await;
    assert_eq!(
        trouble["summary"],
        json!({"total":1,"ended":1,"succeeded":1,"switched":1})
    );
    assert_eq!(trouble["tools"], first["tools"]);
    assert_eq!(trouble["events"][0]["sequence"], "h4");
    let day = metrics
        .gateway_requests(
            "me".into(),
            serde_json::from_value(json!({"range":"24h"})).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(json!(day)["summary"]["total"], 4);
    assert_eq!(page(&metrics, "other", "").await["summary"]["total"], 1);
    assert_eq!(page(&metrics, "empty", "").await["events"], json!([]));
    assert_eq!(
        page(&registry(&dir, false), "me", "").await["available"],
        false
    );
}

#[tokio::test(start_paused = true)]
async fn name_reads_batch_only_new_or_expired_ids_including_negative_hits() {
    let traffic = Arc::new(ModelRouteTraffic::new(true));
    reject(&traffic, "u", 1);
    let mut batch = traffic.take_history().unwrap();
    batch.items[0].event.attempts = headers(200).attempts;
    let mut cache = NameCache::default();
    let mut reads = 0;
    let mut read = async |ids: &HashSet<&str>| {
        reads += 1;
        match reads {
            1 => {
                assert_eq!(ids, &HashSet::from(["a", "b"]));
                Ok(Names::from([("a".into(), "alpha".into())]))
            }
            2 => {
                assert_eq!(ids, &HashSet::from(["c"]));
                Ok(Names::from([("c".into(), "charlie".into())]))
            }
            3 => {
                assert_eq!(ids, &HashSet::from(["a", "b"]));
                Ok(Names::from([
                    ("a".into(), "renamed".into()),
                    ("b".into(), "bravo".into()),
                ]))
            }
            _ => panic!("unexpected name lookup: {ids:?}"),
        }
    };
    for _ in 0..3 {
        let labels = cache.names(&batch.items, &mut read).await;
        assert_eq!(labels["a"], "alpha");
        assert_eq!(labels["b"], "");
        tokio::time::advance(MINUTE).await;
    }
    batch.items[0].event.target_share_id = Some("c".into());
    let labels = cache.names(&batch.items, &mut read).await;
    assert_eq!(labels["a"], "alpha");
    assert_eq!(labels["c"], "charlie");
    tokio::time::advance(2 * MINUTE).await;
    let labels = cache.names(&batch.items, &mut read).await;
    assert_eq!(labels["a"], "renamed");
    assert_eq!(labels["b"], "bravo");
    assert_eq!(labels["c"], "charlie");
    assert_eq!(reads, 3);
}

#[tokio::test]
async fn failed_name_read_keeps_expired_labels_and_retries_all_misses() {
    let traffic = Arc::new(ModelRouteTraffic::new(true));
    reject(&traffic, "u", 1);
    let mut batch = traffic.take_history().unwrap();
    batch.items[0].event.attempts = headers(200).attempts;
    let mut cache = NameCache::default();
    cache
        .entries
        .insert("a".into(), ("old".into(), Instant::now()));
    let mut reads = 0;
    let mut read = async |ids: &HashSet<&str>| {
        reads += 1;
        assert_eq!(ids, &HashSet::from(["a", "b"]));
        if reads == 1 {
            return Err(AppError::Internal("read failed".into()));
        }
        Ok(Names::from([("b".into(), "bravo".into())]))
    };
    let labels = cache.names(&batch.items, &mut read).await;
    assert_eq!(labels, Names::from([("a".into(), "old".into())]));
    let labels = cache.names(&batch.items, &mut read).await;
    assert_eq!(labels["a"], "");
    assert_eq!(labels["b"], "bravo");
    assert_eq!(reads, 2);
}

#[tokio::test]
async fn name_cache_evicts_expired_entries_first_and_preserves_this_batch() {
    let traffic = Arc::new(ModelRouteTraffic::new(true));
    reject(&traffic, "u", 1);
    let mut batch = traffic.take_history().unwrap();
    let mut cache = NameCache::default();
    let now = Instant::now();
    for n in 0..NAME_CAP {
        let expires = if n == 0 { now } else { now + NAME_TTL };
        cache
            .entries
            .insert(n.to_string(), (String::new(), expires));
    }
    batch.items[0].event.target_share_id = Some("a".into());
    cache
        .names(&batch.items, async |_| {
            Ok(Names::from([("a".into(), "alpha".into())]))
        })
        .await;
    assert_eq!(cache.entries.len(), NAME_CAP);
    assert!(!cache.entries.contains_key("0"));
    batch.items[0].event.attempts = headers(200).attempts;
    let labels = cache.names(&batch.items, async |_| Ok(Names::new())).await;
    assert_eq!(labels["a"], "alpha");
    assert_eq!(cache.entries.len(), 1);
    assert!(cache.entries.contains_key("b"));
}

#[tokio::test]
async fn names_are_per_event_and_missing_names_do_not_block_writes() {
    use crate::store::tests::{insert_installation, insert_share};
    use futures_util::FutureExt;
    let dir = TestDirectory::new().unwrap();
    let metrics = registry(&dir, true);
    let store = AppStore::new_in_memory_for_tests().unwrap();
    insert_installation(&store, "client").await;
    insert_share(&store, "client", "a", "alpha", "active").await;
    for (n, outcome) in [(1, "response"), (2, "missing"), (3, "unauthorized")] {
        let guard = store
            .model_route_traffic
            .begin("u", n, start(Some("r")))
            .unwrap();
        let mut h = headers(200);
        h.attempts[0].outcome = outcome;
        guard.headers(h);
        drop(guard);
    }
    metrics.flush_gateway_requests(&store).await.unwrap();
    let result = page(&metrics, "u", "").await;
    let rows = result["events"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2]["shareNames"], json!({"a":"alpha"}));
    assert!(rows[0].get("shareNames").is_none() && rows[1].get("shareNames").is_none());
    assert!(!result.to_string().contains("owner@example.com"));

    // Use an uncached Share so a stalled read pool actually hits the timeout.
    insert_share(&store, "client", "c", "charlie", "active").await;
    let enqueue = |n| {
        let guard = store
            .model_route_traffic
            .begin("u", n, start(Some("r")))
            .unwrap();
        let mut h = headers(200);
        h.attempts[0].target_share_id = "c".into();
        guard.headers(h);
    };
    let busy = store.conn.readers.acquire_many(4).await.unwrap();
    enqueue(4);
    metrics.flush_gateway_requests(&store).await.unwrap();
    let result = page(&metrics, "u", "").await;
    assert_eq!(result["summary"]["total"], 4);
    assert!(result["events"][0].get("shareNames").is_none());
    drop(busy);
    enqueue(5);
    metrics.flush_gateway_requests(&store).await.unwrap();
    assert_eq!(
        page(&metrics, "u", "").await["events"][0]["shareNames"],
        json!({"c":"charlie"})
    );

    // Consume the previous read notification. With all readers busy again,
    // a warm batch must keep its labels without even queuing a store.read.
    let reader_called = || store.conn.reader_wait.notified().now_or_never().is_some();
    assert!(reader_called());
    let _busy = store.conn.readers.acquire_many(4).await.unwrap();
    enqueue(6);
    metrics.flush_gateway_requests(&store).await.unwrap();
    assert!(!reader_called());
    let result = page(&metrics, "u", "").await;
    assert_eq!(result["summary"]["total"], 6);
    assert_eq!(result["events"][0]["shareNames"], json!({"c":"charlie"}));
}

#[tokio::test]
async fn only_a_missing_gateway_table_triggers_schema_repair_and_replay_is_safe() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = TestDirectory::new().unwrap();
    let metrics = registry(&dir, true);
    let mut db = metrics.store.open().unwrap();
    let traffic = Arc::new(ModelRouteTraffic::new(true));
    reject(&traffic, "u", 1);
    reject(&traffic, "u", 2);
    let batch = traffic.take_history().unwrap();
    let write = |c: &mut Connection| insert(c, &batch.items, batch.instance(), &Names::new());

    // Count DDL attempts even when a later statement would roll them back.
    let creates = Arc::new(AtomicUsize::new(0));
    let counter = creates.clone();
    db.authorizer(Some(move |ctx: AuthContext<'_>| {
        if let AuthAction::CreateTable {
            table_name: "gateway_requests",
        } = ctx.action
        {
            counter.fetch_add(1, Ordering::Relaxed);
        }
        Authorization::Allow
    }));
    db.execute_batch(
        "CREATE TRIGGER other_table BEFORE INSERT ON gateway_requests
         BEGIN DELETE FROM gateway_requests_other; END",
    )
    .unwrap();
    let error = write(&mut db).unwrap_err();
    assert!(error.to_string().contains("gateway_requests_other"));
    db.execute_batch(
        "DROP TRIGGER other_table;
         CREATE TRIGGER misleading_message BEFORE INSERT ON gateway_requests
         WHEN NEW.user_id='u' AND json_extract(NEW.event, '$.sequence') LIKE '%:2'
         BEGIN SELECT RAISE(ABORT,'no such table: gateway_requests'); END",
    )
    .unwrap();
    assert_eq!(
        write(&mut db).unwrap_err().to_string(),
        "no such table: gateway_requests"
    );
    assert_eq!(page(&metrics, "u", "").await["summary"]["total"], 0);
    db.execute_batch("DROP TRIGGER misleading_message").unwrap();
    write(&mut db).unwrap();
    assert_eq!(creates.load(Ordering::Relaxed), 0);

    db.execute_batch("DROP TABLE gateway_requests").unwrap();
    metrics
        .store
        .prune_gateway_requests(chrono::Utc::now().timestamp_millis())
        .await
        .unwrap();
    write(&mut db).unwrap();
    write(&mut db).unwrap();
    assert_eq!(creates.load(Ordering::Relaxed), 1);
    batch.committed();
    assert_eq!(page(&metrics, "u", "").await["summary"]["total"], 2);
}

#[tokio::test]
async fn background_retry_rolls_back_the_whole_batch_and_resumes_without_a_restart() {
    let dir = TestDirectory::new().unwrap();
    let metrics = registry(&dir, true);
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let traffic = &store.model_route_traffic;
    let db = metrics.store.open().unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_second BEFORE INSERT ON gateway_requests
        WHEN NEW.user_id='v' BEGIN SELECT RAISE(ABORT,'write failed'); END",
    )
    .unwrap();
    reject(traffic, "u", 1);
    reject(traffic, "v", 2);
    let (stop, receiver) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(metrics.clone().run_gateway_writer(store.clone(), receiver));
    let until = async |status: &str| {
        timeout(Duration::from_secs(10), async {
            while traffic.snapshot("u", None, None).history != status {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    };
    until("failing").await;
    assert_eq!(page(&metrics, "u", "").await["summary"]["total"], 0);
    db.execute_batch("DROP TRIGGER fail_second").unwrap();
    until("on").await;
    stop.send_replace(true);
    task.await.unwrap();
    for user in ["u", "v"] {
        assert_eq!(page(&metrics, user, "").await["summary"]["total"], 1);
    }
}

#[tokio::test]
async fn failures_back_off_and_recover_after_database_replacement() {
    let mut delay = Duration::ZERO;
    for n in [1, 2, 4, 8, 16, 32, 60, 60] {
        delay = retry_delay(delay, true);
        assert_eq!(delay, Duration::from_secs(n));
    }
    assert_eq!(retry_delay(delay, false), Duration::ZERO);
    let dir = TestDirectory::new().unwrap();
    let metrics = registry(&dir, true);
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let traffic = &store.model_route_traffic;
    metrics.init().await.unwrap();
    std::fs::write(metrics.store.path(), [0x55; 4096]).unwrap();
    reject(traffic, "u", 1);
    assert!(metrics.write_gateway_batch(&store).await.is_err());
    assert_eq!(traffic.snapshot("u", None, None).history, "failing");
    assert_eq!(page(&metrics, "u", "").await["available"], false);
    std::fs::write(metrics.store.path(), []).unwrap();
    reject(traffic, "u", 2);
    metrics.flush_gateway_requests(&store).await.unwrap();
    assert_eq!(traffic.snapshot("u", None, None).history, "on");
    assert_eq!(page(&metrics, "u", "").await["summary"]["total"], 2);
    let mut ro = Connection::open_with_flags(
        metrics.store.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    reject(traffic, "u", 3);
    let batch = traffic.take_history().unwrap();
    assert!(insert(&mut ro, &batch.items, batch.instance(), &Names::new()).is_err());
    drop(batch);
    assert_eq!(traffic.snapshot("u", None, None).history, "failing");
    assert_eq!(page(&metrics, "u", "").await["summary"]["total"], 2);
    drop(ro);
    metrics.flush_gateway_requests(&store).await.unwrap();
    assert_eq!(page(&metrics, "u", "").await["summary"]["total"], 3);
}

#[tokio::test]
async fn shutdown_flushes_multiple_batches_and_clear_discards_pending_requests() {
    let dir = TestDirectory::new().unwrap();
    let metrics = registry(&dir, true);
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let traffic = &store.model_route_traffic;
    for n in 1..=501 {
        reject(traffic, "u", n);
    }
    let drain = crate::shutdown::Drain::default();
    drain.begin();
    drain.flush(store.clone(), metrics, false).await;
    assert!(traffic.take_history().is_none());
    let reopened = registry(&dir, true);
    let result = page(&reopened, "u", "").await;
    assert_eq!(result["summary"]["total"], 501);
    assert_eq!(result["events"].as_array().unwrap().len(), 50);
    reject(traffic, "u", 502);
    let cleared = reopened.clear(traffic.clone()).await.unwrap();
    assert_eq!(cleared.deleted_rows["gateway_requests"], 501);
    reject(traffic, "u", 503);
    reopened.flush_gateway_requests(&store).await.unwrap();
    assert_eq!(page(&reopened, "u", "").await["summary"]["total"], 1);
}

#[tokio::test]
async fn clear_serializes_with_inflight_batch_and_its_retry() {
    let dir = TestDirectory::new().unwrap();
    let metrics = registry(&dir, true);
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let traffic = &store.model_route_traffic;
    let db = metrics.store.open().unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_write BEFORE INSERT ON gateway_requests
        BEGIN SELECT RAISE(ABORT,'write failed'); END",
    )
    .unwrap();
    let busy = store.conn.readers.acquire_many(4).await.unwrap();
    let guard = traffic.begin("u", 1, start(Some("r"))).unwrap();
    guard.headers(headers(200));
    drop(guard);
    let write = metrics.write_gateway_batch(&store);
    tokio::pin!(write);
    tokio::select! {
        _ = store.conn.reader_wait.notified() => {}
        result = &mut write => panic!("write unexpectedly finished: {result:?}"),
    }
    reject(traffic, "u", 2);
    let clear = metrics.clear(traffic.clone());
    drop(busy);
    let (result, cleared) = tokio::join!(write, clear);
    assert!(result.is_err());
    cleared.unwrap();
    assert!(traffic.take_history().is_none());
    db.execute_batch("DROP TRIGGER fail_write").unwrap();
    metrics.flush_gateway_requests(&store).await.unwrap();
    assert_eq!(page(&metrics, "u", "").await["summary"]["total"], 0);
}
