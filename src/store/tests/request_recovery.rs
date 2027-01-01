// Extend the signed-report/outbox restart test with a live WAL and Key accounting.
// Share Keys meter usage. Wallet holds are a separate ledger, so exercise the same
// reserve/capture/release operations as paid orders independently of log ingestion.
use super::conditional_writes::{changes, new_key};
use super::*;
use crate::db::types::Value;
use crate::{market_wallet as wallet, metrics::MetricsRegistry};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Crash {
    Reserved,
    Completed,
    Settled,
}

fn signed(
    key: &SigningKey,
    log: &ShareRequestLogEntry,
    ms: i64,
    nonce: &str,
) -> ShareRequestLogBatchSyncRequest {
    let logs = vec![log.clone()];
    let signature = sign_test_payload(
        key,
        "inst",
        "share_request_logs_batch_sync",
        &logs,
        ms,
        nonce,
    );
    ShareRequestLogBatchSyncRequest {
        installation_id: "inst".into(),
        timestamp_ms: ms,
        nonce: nonce.into(),
        signature,
        logs,
    }
}

async fn submit(store: &AppStore, batch: ShareRequestLogBatchSyncRequest) -> Result<(), AppError> {
    let response = store
        .batch_sync_share_request_logs(
            batch,
            ClientMetadata {
                ip: None,
                country_code: None,
            },
            "",
            HashMap::new(),
        )
        .await?;
    assert_eq!(response.acks.len(), 1);
    Ok(())
}

async fn capture(store: &AppStore, hold: &str, cost: i64) -> bool {
    let c = store.conn.lock().await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    assert_eq!(tx.synchronous().unwrap(), 2);
    let now = wallet::now();
    let result = wallet::capture_hold_tx(
        &tx,
        hold,
        cost,
        "unfulfilled",
        "req_power",
        "token_order",
        "req_power",
        &now,
    )
    .unwrap();
    wallet::release_hold_tx(&tx, hold, &now).unwrap();
    tx.commit().unwrap();
    result.inserted
}

async fn recovered_request(crash: Crash, recent: bool, now: i64) -> Vec<Value> {
    let (store, config) = setup_store("power").await;
    let key = insert_signed_installation(&store, "inst").await;
    insert_share(&store, "inst", "s", "power-share", "active").await;
    let hash = new_key(&store).await;
    if recent {
        store
            .lookup_key_for_request(&hash, "share:invoke", false)
            .await
            .unwrap()
            .unwrap();
    }
    reset_wal(&store, &config.database.path).await;
    let before = changes(&*store.conn.lock().await);
    let actor = store
        .lookup_key_for_request(&hash, "share:invoke", false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        changes(&*store.conn.lock().await) - before,
        i64::from(!recent)
    );
    let buyer = &actor.user_id;
    let mut log = test_share_request_log_entry("req_power", "s", now);
    log.input_tokens = 1800;
    log.output_tokens = 300;
    log.user_email = Some(actor.email);
    log.usage_revision = 1;
    log.export_sequence = 1;
    let book = store.price_book("inst").await.unwrap();
    let price = crate::model_price_catalog::execution_price(
        book.for_supplier(None, &log.model, now).unwrap(),
    )
    .unwrap();
    let expected = price
        .price(
            "standard",
            &crate::share_value_pricing::ValueTokens {
                fresh_input: log.input_tokens.into(),
                output: log.output_tokens.into(),
                ..Default::default()
            },
        )
        .unwrap()
        .usage_picos;
    let cost = i64::try_from(
        expected * i128::from(wallet::units_from_minor(100).unwrap())
            / crate::share_value_pricing::PICOS_PER_USD,
    )
    .unwrap();
    let reserve = wallet::units_from_minor(10).unwrap();
    assert!(cost > 0 && cost < reserve);
    store
        .bind_share_key(&log.request_id, actor.key_id.as_ref().unwrap(), "s", "inst")
        .await
        .unwrap();
    let hold = {
        let c = store.conn.lock().await;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        assert_eq!(tx.synchronous().unwrap(), 2);
        let at = wallet::now();
        wallet::credit_verified_topup_tx(&tx, buyer, "topup", 100, "receipt", &at).unwrap();
        let hold = wallet::reserve_wallet_tx(
            &tx,
            buyer,
            "token_order",
            &log.request_id,
            "generation",
            reserve,
            None,
            &at,
        )
        .unwrap();
        tx.commit().unwrap();
        hold
    };
    let ms = Utc::now().timestamp_millis();
    let completion = || signed(&key, &log, ms, "completion");
    match crash {
        Crash::Reserved => {}
        Crash::Completed => {
            // The upstream receipt arrived. The authenticated nonce is durable,
            // but the log transaction has not started.
            let c = store.conn.lock().await;
            let installation = get_installation(&c, "inst").unwrap().unwrap();
            verify_log_batch(&c, &installation.public_key, &completion()).unwrap();
        }
        Crash::Settled => {
            submit(&store, completion()).await.unwrap();
            assert!(capture(&store, &hold, cost).await);
        }
    }
    let copy = test_config("power-reopened");
    {
        let c = store.conn.lock().await;
        assert_eq!(c.synchronous().unwrap(), 2);
        let path = &config.database.path;
        assert!(wal_commit_frames(path) > 0);
        std::fs::copy(path, &copy.database.path).unwrap();
        std::fs::copy(
            route_health_wal_path(path),
            route_health_wal_path(&copy.database.path),
        )
        .unwrap();
    }
    let recovered = AppStore::new(&copy).unwrap();
    assert_main_database_full(&recovered).await;
    let settled = crash == Crash::Settled;
    {
        let c = recovered.conn.lock().await;
        assert_eq!(
            wallet::wallet_snapshot_tx(&c, buyer).unwrap().held_units,
            if settled { 0 } else { reserve }
        );
        assert_eq!(
            c.query_row(
                "SELECT day IS NOT NULL FROM share_key_requests WHERE request_id='req_power'",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap(),
            settled
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM metrics_usage_outbox", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            i64::from(settled)
        );
    }
    if crash != Crash::Reserved {
        assert!(
            matches!(submit(&recovered,completion()).await,Err(AppError::Unauthorized(reason)) if reason=="nonce already used")
        );
    }
    // Replay the history page, then deliver the same completion twice with fresh nonces.
    let metrics = MetricsRegistry::new(copy.metrics.clone());
    let mut cursor = None;
    metrics.project_once(&recovered, &mut cursor).await.unwrap();
    recovered
        .persist_share_request_log_recovery_page("inst", "s", 1, std::slice::from_ref(&log))
        .await
        .unwrap();
    assert_eq!(capture(&recovered, &hold, cost).await, !settled);
    for nonce in ["again-1", "again-2"] {
        submit(
            &recovered,
            signed(&key, &log, Utc::now().timestamp_millis(), nonce),
        )
        .await
        .unwrap();
        assert!(!capture(&recovered, &hold, cost).await);
    }
    metrics.project_once(&recovered, &mut cursor).await.unwrap();
    assert_eq!(recovered.metric_page([0, 0]).await.unwrap().depth, 0);
    {
        let db = rusqlite::Connection::open(&copy.metrics.db_path).unwrap();
        assert_eq!(db.query_row("SELECT count(*),sum(input_tokens),sum(output_tokens) FROM llm_request_metrics WHERE request_id='req_power'",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?))).unwrap(),(1,1800,300));
    }
    let c = recovered.conn.lock().await;
    wallet::reconcile_wallet_tx(&c, buyer).unwrap();
    let balances = wallet::wallet_snapshot_tx(&c, buyer).unwrap();
    assert_eq!(
        (balances.held_units, balances.available_units),
        (0, wallet::units_from_minor(100).unwrap() - cost)
    );
    assert_eq!(c.query_row("SELECT COUNT(*) FROM market_journal_transactions WHERE source_id='req_power' AND action='capture'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(
        c.query_row(
            "SELECT COUNT(*) FROM market_wallet_holds WHERE remaining_units<>0 OR status='active'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert!(matches!(
        share_keys::lookup(&c, &hash, now * 1000, false).unwrap(),
        Err(KeyError::DailyLimit(_))
    ));
    let result=c.query_row("SELECT d.requests,d.usage_picos,k.usage_picos,k.day,l.* FROM share_key_requests k
        JOIN share_key_days d ON d.key_id=k.key_id AND d.day=k.day JOIN share_request_logs l ON k.request_id=l.request_id",
        [],|r|(0..r.column_count()).map(|i|r.get(i)).collect::<crate::db::Result<Vec<Value>>>()).unwrap();
    assert_eq!(
        &result[..4],
        &[
            Value::Integer(1),
            Value::Text(expected.to_string()),
            Value::Text(expected.to_string()),
            Value::Integer(now / 86400)
        ]
    );
    drop(c);
    drop((metrics, recovered, store));
    for path in [
        config.database.path,
        copy.database.path,
        copy.metrics.db_path,
    ] {
        let _ = std::fs::remove_file(path);
    }
    result
}

#[tokio::test]
async fn crash_recovery_charges_once_with_or_without_a_key_touch() {
    let now = Utc::now().timestamp();
    for crash in [Crash::Reserved, Crash::Completed, Crash::Settled] {
        let touched = recovered_request(crash, false, now).await;
        assert_eq!(
            recovered_request(crash, true, now).await,
            touched,
            "{crash:?}"
        );
    }
}

#[tokio::test]
async fn direct_share_query_plans_through_signed_accounting() {
    let (store, _config) = setup_store("direct-share-plans").await;
    let key = insert_signed_installation(&store, "inst").await;
    insert_share(&store, "inst", "s", "direct", "active").await;
    let hash = new_key(&store).await;
    {
        let mut c = store.conn.lock().await;
        c.execute(
            "UPDATE shares SET owner_email='buyer@example.org' WHERE share_id='s'",
            [],
        )
        .unwrap();
        c.record_request_sql();
    }
    let actor = store
        .lookup_key_for_request(&hash, "share:invoke", false)
        .await
        .unwrap()
        .unwrap();
    assert!(actor.allows("s"));
    let (allowed, _, _) = store
        .share_invocation_access_checked(&actor.email, "s", Some("codex"), None, true)
        .await
        .unwrap()
        .unwrap();
    assert!(allowed);
    store.ensure_not_blocked("s", &actor.email).await.unwrap();
    let ms = Utc::now().timestamp_millis();
    let mut log = test_share_request_log_entry("req_direct", "s", ms / 1000);
    log.user_email = Some(actor.email);
    log.export_sequence = 1;
    log.usage_revision = 1;
    store
        .bind_share_key(&log.request_id, actor.key_id.as_ref().unwrap(), "s", "inst")
        .await
        .unwrap();
    submit(&store, signed(&key, &log, ms, "direct-usage"))
        .await
        .unwrap();
    let mut c = store.conn.lock().await;
    assert!(
        !c.query_log
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .iter()
            .any(|sql| sql.contains("share_daily_answers"))
    );
    c.assert_request_plans(&[
        "user_api_tokens",
        "share_bindings",
        "share_key_requests",
        "INSERT INTO share_request_logs",
        "UPDATE share_key_requests",
    ]);
    assert!(
        c.query_row(
            "SELECT usage_picos IS NOT NULL FROM share_key_requests WHERE request_id=?1",
            params![log.request_id],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
}
