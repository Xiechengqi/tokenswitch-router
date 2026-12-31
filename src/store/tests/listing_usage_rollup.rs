use super::*;
use crate::db::types::Value;

// Independent pre-split query, including the original lower bound and INSERT SELECT.
async fn rebuild_once(store: &AppStore, now_unix: i64, window_days: u32) -> Result<u64, AppError> {
    let catalog = store.pricing_catalog();
    let horizon = rollup_bucket_start(now_unix)
        - i64::from(window_days).saturating_mul(ROLLUP_BUCKET_SECONDS);

    let conn = store.conn.lock().await;
    let mut observed_stmt = conn
            .prepare(
                "SELECT DISTINCT coalesce(price_supplier,''), lower(COALESCE(NULLIF(trim(actual_model), ''),
                                                NULLIF(trim(model), ''), ''))
                   FROM share_request_logs
                  WHERE created_at >= ?1
                    AND is_health_check = 0",
            )
            .map_err(|e| AppError::Internal(format!("prepare rollup model keys failed: {e}")))?;
    let observed_models: Vec<(String, String)> = observed_stmt
        .query_map(params![horizon], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|e| AppError::Internal(format!("query rollup model keys failed: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| AppError::Internal(format!("read rollup model key failed: {e}")))?;
    drop(observed_stmt);

    let mut thresholds: Vec<(String, String, i64, bool)> = Vec::new();
    for (supplier, model_key) in observed_models {
        if model_key.is_empty() {
            continue;
        }
        if let Some((_, price)) = catalog.lookup_for(Some(&supplier), &model_key, now_unix)
            && let Some(threshold) = price.long_context_threshold
        {
            thresholds.push((
                supplier,
                model_key,
                threshold as i64,
                price.long_context_inclusive,
            ));
        }
    }

    let mut values: Vec<crate::db::types::Value> = vec![crate::db::types::Value::Integer(horizon)];
    let (thresholds_cte, thresholds_join, long_ctx_expr) = if thresholds.is_empty() {
        (String::new(), String::new(), "'base'".to_string())
    } else {
        let mut rendered = Vec::with_capacity(thresholds.len());
        for (supplier, model_key, threshold, inclusive) in &thresholds {
            let base = values.len() + 1;
            rendered.push(format!(
                "(?{base}, ?{}, ?{}, ?{})",
                base + 1,
                base + 2,
                base + 3
            ));
            values.push(crate::db::types::Value::Text(supplier.clone()));
            values.push(crate::db::types::Value::Text(model_key.clone()));
            values.push(crate::db::types::Value::Integer(*threshold));
            values.push(crate::db::types::Value::Integer(i64::from(*inclusive)));
        }
        (
                format!(
                    "thresholds(supplier,model_key, threshold, inclusive) AS (VALUES {}),",
                    rendered.join(", ")
                ),
                " LEFT JOIN thresholds th ON th.model_key = e.model_key AND th.supplier=e.supplier".to_string(),
                "CASE WHEN th.threshold IS NULL THEN 'base'
                      WHEN th.inclusive = 1 AND (e.input_tokens + e.cache_read_tokens + e.cache_write_tokens) >= th.threshold THEN 'long'
                      WHEN th.inclusive = 0 AND (e.input_tokens + e.cache_read_tokens + e.cache_write_tokens) >  th.threshold THEN 'long'
                      ELSE 'base' END"
                    .to_string(),
            )
    };
    values.push(crate::db::types::Value::Integer(now_unix));

    // Service tier is normalised in SQL here (unlike the owner path, which
    // needs the note that an unknown tier was seen): the rollup column has
    // a CHECK constraint, so anything unrecognised must land on 'standard'.
    let sql = format!(
            "WITH {thresholds_cte}
                  entries AS (
                    SELECT sr.share_id AS share_id,coalesce(sr.price_supplier,'') AS supplier,
                           (sr.created_at / {ROLLUP_BUCKET_SECONDS}) * {ROLLUP_BUCKET_SECONDS} AS bucket_start,
                           lower(COALESCE(NULLIF(trim(sr.actual_model), ''), NULLIF(trim(sr.model), ''), '')) AS model_key,
                           CASE {tier_sr}
                                WHEN 'priority' THEN 'priority'
                                WHEN 'fast'     THEN 'priority'
                                WHEN 'flex'     THEN 'flex'
                                WHEN 'batch'    THEN 'flex'
                                WHEN 'ultrafast' THEN 'ultrafast'
                                ELSE 'standard' END AS service_tier,
                           lower(trim(COALESCE(sr.user_email, ''))) AS user_email,
                           COALESCE(sr.input_tokens, 0) AS input_tokens,
                           COALESCE(sr.output_tokens, 0) AS output_tokens,
                           COALESCE(sr.cache_read_tokens, 0) AS cache_read_tokens,
                           COALESCE(sr.cache_creation_tokens, 0) AS cache_write_tokens,
                           CASE WHEN COALESCE(sr.input_tokens, 0) + COALESCE(sr.output_tokens, 0)
                                     + COALESCE(sr.cache_read_tokens, 0) + COALESCE(sr.cache_creation_tokens, 0) = 0
                                THEN COALESCE(sr.quota_tokens, 0) ELSE 0 END AS unattributed_tokens
                      FROM share_request_logs sr
                     WHERE sr.created_at >= ?1
                       AND sr.is_health_check = 0
                  )
             INSERT INTO share_listing_usage_rollup (
                 share_id, bucket_start, model_key, service_tier, context_tier,
                 input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                 unattributed_tokens, distinct_users, request_count, computed_at)
             SELECT e.share_id, e.bucket_start, e.model_key, e.service_tier,
                    {long_ctx_expr} AS context_tier,
                    SUM(e.input_tokens), SUM(e.output_tokens), SUM(e.cache_read_tokens),
                    SUM(e.cache_write_tokens), SUM(e.unattributed_tokens),
                    COUNT(DISTINCT NULLIF(e.user_email, '')),
                    COUNT(*), ?{computed_at}
               FROM entries e{thresholds_join}
              GROUP BY e.share_id, e.bucket_start, e.model_key, e.service_tier, context_tier",
            computed_at = values.len(),
            tier_sr = crate::model_pricing::service_tier_sql!("sr"),
        );

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| AppError::Internal(format!("begin usage rollup rebuild failed: {e}")))?;
    tx.execute(
        "DELETE FROM share_listing_usage_rollup WHERE bucket_start >= ?1",
        params![horizon],
    )
    .map_err(|e| AppError::Internal(format!("clear usage rollup buckets failed: {e}")))?;
    let inserted = tx
        .execute(&sql, params_from_iter(values))
        .map_err(|e| AppError::Internal(format!("rebuild usage rollup failed: {e}")))?;
    tx.commit()
        .map_err(|e| AppError::Internal(format!("commit usage rollup rebuild failed: {e}")))?;
    Ok(inserted as u64)
}

const DAY: i64 = ROLLUP_BUCKET_SECONDS;
const ALIAS: &str = "claude-4-sonnet-alias";

fn rows(c: &Connection) -> Vec<Vec<Value>> {
    c.prepare("SELECT * FROM share_listing_usage_rollup ORDER BY 1,2,3,4,5")
        .unwrap()
        .query_map([], |r| (0..r.column_count()).map(|i| r.get(i)).collect())
        .unwrap()
        .collect::<crate::db::Result<_>>()
        .unwrap()
}

async fn fixture(name: &str) -> (AppStore, Config, i64) {
    let (store, config) = setup_store(name).await;
    insert_installation(&store, "inst").await;
    insert_share(&store, "inst", "s", "rollup-test", "active").await;
    let now = rollup_bucket_start(Utc::now().timestamp()) + 3600;
    let today = rollup_bucket_start(now);
    let horizon = today - 31 * DAY;
    store.conn.lock().await.execute(
        "INSERT INTO model_price_aliases (pattern,match_kind,price_key,priority,source,updated_at)
         VALUES (?1,'exact','claude-4-sonnet-20250514',0,'admin',1)", params![ALIAS],
    ).unwrap();
    store.reload_pricing_catalog().await.unwrap();
    let catalog = store.pricing_catalog();
    let threshold = catalog
        .lookup_for(None, ALIAS, now)
        .unwrap()
        .1
        .long_context_threshold
        .unwrap() as u32;
    {
        let c = store.conn.lock().await;
        for (id, at) in [
            ("outside", horizon - 1),
            ("edge", horizon),
            ("plus", horizon + 1),
            ("mid-a", today - 16 * DAY),
            ("mid-b", today - 16 * DAY),
            ("before", today - 1),
            ("midnight", today),
            ("after", today + 1),
            ("future", now + 60),
            ("next-day", today + DAY + 1),
            ("health", today - 2 * DAY),
        ] {
            let mut l = test_share_request_log_entry(id, "s", at);
            l.model = ALIAS.into();
            l.actual_model = format!("  {} ", ALIAS.to_uppercase());
            l.user_email = Some(
                if id == "after" {
                    "second@example.org"
                } else {
                    "one@example.org"
                }
                .into(),
            );
            l.input_tokens = threshold - 3 + u32::from(id == "before");
            l.cache_read_tokens = 2;
            l.cache_creation_tokens = 1;
            l.is_health_check = id == "health";
            if id == "next-day" {
                l.input_tokens = 0;
                l.output_tokens = 0;
                l.cache_read_tokens = 0;
                l.cache_creation_tokens = 0;
                l.quota_tokens = Some(17);
                l.client_service_tier = Some("batch".into());
            }
            upsert_share_request_log_tx(&c, "inst", l).unwrap();
        }
        c.execute_batch("UPDATE share_request_logs SET price_supplier = CASE request_id
            WHEN 'edge' THEN 'claude' WHEN 'plus' THEN 'openrouter' END;
            INSERT INTO share_listing_usage_rollup VALUES ('s',0,'old','standard','base',1,2,3,4,5,6,7,8);").unwrap();
    }
    (store, config, now)
}

#[tokio::test]
async fn daily_rows_match_all_columns_of_the_original_query_and_replace_empty_days() {
    let (store, config, now) = fixture("daily-rollup").await;
    let expected_count = rebuild_once(&store, now, 31).await.unwrap();
    let expected = rows(&*store.conn.lock().await);
    assert_eq!(expected.len() as u64, expected_count + 1);
    assert!(expected.iter().any(|r| r[4] == Value::Text("long".into())));
    assert!(
        expected
            .iter()
            .any(|r| r[10] == Value::Integer(1) && r[11] == Value::Integer(2))
    );
    for _ in 0..2 {
        assert_eq!(
            store.rebuild_listing_usage_at(31, now).await.unwrap(),
            expected_count
        );
        assert_eq!(rows(&*store.conn.lock().await), expected);
    }
    store
        .conn
        .lock()
        .await
        .execute(
            "DELETE FROM share_request_logs WHERE request_id IN ('mid-a','mid-b','next-day')",
            [],
        )
        .unwrap();
    store.rebuild_listing_usage_at(31, now).await.unwrap();
    let remaining: Vec<_> = expected
        .into_iter()
        .filter(|r| {
            r[1] != Value::Integer(rollup_bucket_start(now) - 16 * DAY)
                && r[1] != Value::Integer(rollup_bucket_start(now) + DAY)
        })
        .collect();
    assert_eq!(rows(&*store.conn.lock().await), remaining);
    drop(store);
    let _ = std::fs::remove_file(config.database.path);
}

#[tokio::test]
async fn another_reader_gets_the_complete_old_window_between_days_and_after_interruption() {
    let (store, config, now) = fixture("rollup-interrupt").await;
    rebuild_once(&store, now - 1, 31).await.unwrap();
    let old = rows(&*store.conn.lock().await);
    assert!(old[1..].iter().all(|r| r[12] == Value::Integer(now - 1)));
    store
        .conn
        .lock()
        .await
        .execute("UPDATE share_request_logs SET output_tokens=75", [])
        .unwrap();
    let mut task = Box::pin(store.rebuild_listing_usage_at(31, now));
    for _ in 0..16 {
        assert!(futures_util::poll!(&mut task).is_pending());
    }
    let reader = store.clone();
    let observed = tokio::spawn(async move {
        let c = reader.conn.try_lock().expect("released before yielding");
        rows(&c)
    })
    .await
    .unwrap();
    assert_eq!(observed, old);
    drop(task);
    drop(store);
    let store = AppStore::new(&config).unwrap();
    assert_eq!(rows(&*store.conn.lock().await), old);
    store.rebuild_listing_usage_at(31, now).await.unwrap();
    let new = rows(&*store.conn.lock().await);
    assert_ne!(new, old);
    rebuild_once(&store, now, 31).await.unwrap();
    assert_eq!(new, rows(&*store.conn.lock().await));
    drop(store);
    let _ = std::fs::remove_file(config.database.path);
}

#[tokio::test(start_paused = true)]
async fn only_the_failed_day_retries_and_exhaustion_leaves_every_row_untouched() {
    let (store, config, now) = fixture("rollup-retry").await;
    rebuild_once(&store, now, 31).await.unwrap();
    let expected = rows(&*store.conn.lock().await);
    let queries: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let scans = || {
        queries
            .lock()
            .unwrap()
            .iter()
            .filter(|sql| sql.contains("SELECT DISTINCT coalesce(price_supplier"))
            .count()
    };
    let fail =
        "UPDATE share_request_logs SET output_tokens=9223372036854775807 WHERE request_id='mid-a'";
    {
        let mut c = store.conn.lock().await;
        c.query_log = Some(queries.clone());
        c.execute(fail, []).unwrap(); // SUM over mid-a + mid-b overflows.
        c.execute(
            "DELETE FROM share_listing_usage_rollup WHERE bucket_start>0",
            [],
        )
        .unwrap();
    }
    let mut task = Box::pin(store.rebuild_listing_usage_at(31, now));
    for _ in 0..16 {
        assert!(futures_util::poll!(&mut task).is_pending());
    }
    assert_eq!(scans(), 16);
    store
        .conn
        .try_lock()
        .unwrap()
        .execute(
            "UPDATE share_request_logs SET output_tokens=2 WHERE request_id='mid-a'",
            [],
        )
        .unwrap();
    let start = tokio::time::Instant::now();
    task.await.unwrap();
    assert!(start.elapsed() >= std::time::Duration::from_secs(1));
    assert_eq!(scans(), 33);
    assert_eq!(rows(&*store.conn.lock().await), expected);
    queries.lock().unwrap().clear();
    store.conn.lock().await.execute(fail, []).unwrap();
    assert!(store.rebuild_listing_usage_at(31, now).await.is_err());
    assert_eq!(scans(), 15 + 1 + 3);
    assert_eq!(rows(&*store.conn.lock().await), expected);
    drop(store);
    let _ = std::fs::remove_file(config.database.path);
}
