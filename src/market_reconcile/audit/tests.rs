use super::*;

const AT: &str = "2026-12-29T00:00:00Z";

#[test]
fn every_finding_keeps_its_code_object_and_count() {
    let c = crate::test_support::database().unwrap();
    crate::market_wallet::credit_verified_topup_tx(&c, "healthy", "ok", 100, "receipt", AT)
        .unwrap();
    assert_eq!(audit_finance_tx(&c, AT).unwrap(), 0);
    // Simulate damaged sources without disabling immutable evidence triggers.
    // Empty copies preserve the real columns but allow a missing parent.
    for table in [
        "market_voucher_cards",
        "market_voucher_orders",
        "market_voucher_batches",
        "market_voucher_exports",
        "token_market_orders",
        "share_market_terminations",
        "client_market_terminations",
        "market_journal_transactions",
        "market_provider_earning_lots",
        "market_platform_periods",
        "market_platform_service_evidence",
        "market_topup_orders",
        "market_earning_wallet_conversions",
        "market_wallet_transfers",
        "market_wallet_pending_transfers",
        "market_transfer_returns",
        "market_payout_destinations",
        "market_payout_requests",
        "market_buyer_refund_requests",
        "market_financial_request_proofs",
    ] {
        c.execute_batch(&format!(
            "CREATE TEMP TABLE {table} AS SELECT * FROM main.{table} LIMIT 0"
        ))
        .unwrap();
    }
    c.execute_batch(r#"
        INSERT INTO market_voucher_cards(id) VALUES('card');
        INSERT INTO market_voucher_orders(id) VALUES('order');
        INSERT INTO market_voucher_batches(id,quantity) VALUES('batch',1);
        INSERT INTO market_voucher_exports(id,quantity) VALUES('export',1);
        INSERT INTO token_market_orders(id) VALUES('token');
        INSERT INTO share_market_terminations(id,payload_json) VALUES('share','{
            "id":"share","subscriptionId":"","shareId":"","seatId":"","listingId":"","entitlementId":"",
            "installationId":"","shareName":"","subdomain":"","buyerUserId":"","providerUserId":"",
            "buyerEmail":"","providerEmail":"","policyVersion":1,"rateBps":0,"periodAmountUnits":0,
            "timeEarnedUnits":0,"priorRefundedUnits":0,"quotaEarnedUnits":0,"remainingUnits":0,
            "compensationCapUnits":0,"returnedUnits":0,"compensationUnits":0,"heldUnits":0,"policy":{},
            "periodStartMs":0,"periodEndMs":1,"cutoffAt":"t","revokedAt":"t","status":"closed",
            "reason":"","claim":"","responsibility":"","version":1,"updatedAt":"t"}');
        INSERT INTO client_market_terminations(id,returned_units) VALUES('client',1);
        INSERT INTO market_journal_transactions(id,source_kind,source_id,action) VALUES
            ('unsealed','other','x','test'),('voucher-j','voucher','x','issue'),
            ('share-j','share_termination','x','test'),('client-j','client_termination','x','test'),
            ('token-j','token_order','x','test'),('daily-j','share_daily','x','test'),
            ('cover-j','monthly_segment','x','platform_cover'),('conversion-j','earning_conversion','x','test'),
            ('commission-j','earning_lot','x','commission'),('transfer-j','wallet_transfer','x','test'),
            ('return-j','wallet_transfer_return','x','test');
        CREATE TEMP VIEW market_journal_seals AS SELECT id AS journal_id,2 AS posting_count
            FROM market_journal_transactions WHERE id!='unsealed';
        INSERT INTO market_wallet_accounts(user_id,posted_units,created_at,updated_at) VALUES('wallet',1,'t','t');
        INSERT INTO market_provider_earning_lots(id,provider_user_id,net_amount_units,reversed_units,
            unlocked_units,held_units,paid_units,converted_units) VALUES('lot','seller',2,0,0,0,0,1);
        INSERT INTO market_platform_periods(id,amount_units,fulfilled_units,refunded_units,
            termination_compensation_units,share_quota_units) VALUES('period',1,0,0,0,0);
        INSERT INTO market_platform_service_evidence(id,source_kind,reason_code)
            VALUES('cover','client_host_health','platform_down');
        INSERT INTO share_addon_orders(id,subscription_id,share_id,entitlement_id,buyer_id,request_key,
            contract_id,period_id,operation_id,hold_id,request_json,price_minor,amount,unit,period_start_ms,
            end_ms,status,created_at,updated_at)
            VALUES('addon','s','s','e','a','k','c','p','o','missing','{}',1,'1','tokens',0,1,'pending','t','t');
        INSERT INTO market_topup_orders(id,status) VALUES('credit','credited'),('pending','pending');
        INSERT INTO market_earning_wallet_conversions(id) VALUES('conversion');
        INSERT INTO market_wallet_transfers(id) VALUES('transfer');
        INSERT INTO market_wallet_pending_transfers(id) VALUES('pending');
        INSERT INTO market_transfer_returns(id,status) VALUES('return','approved'),('waiting','requested');
        INSERT INTO market_payout_destinations(id,network) VALUES('dest','TRON');
        INSERT INTO market_payout_requests(id,status,destination_id) VALUES('payout','paid','dest');
        INSERT INTO market_buyer_refund_requests(id,status) VALUES('refund','paid'),('waiting','requested');
        INSERT INTO market_financial_request_proofs(id,public_key,signature,canonical) VALUES('proof','','','');
    "#).unwrap();
    crate::market_provider_rank::tests::daily_listing(&c, "daily-seller", "offer");
    crate::market_provider_rank::tests::settled_days(
        &c,
        "offer",
        "daily",
        "paid",
        20000,
        1,
        (60, 0),
    );
    let expected = [
        ("voucher_card_mismatch", "voucher_card", "card"),
        ("voucher_order_mismatch", "voucher_order", "order"),
        ("voucher_batch_mismatch", "voucher_batch", "batch"),
        ("voucher_export_mismatch", "voucher_export", "export"),
        ("voucher_orphan_journal", "journal", "voucher-j"),
        ("token_order_mismatch", "token_order", "token"),
        (
            "share_termination_evidence_mismatch",
            "share_termination",
            "share",
        ),
        ("share_termination_orphan_journal", "journal", "share-j"),
        (
            "client_termination_evidence_mismatch",
            "client_termination",
            "client",
        ),
        ("client_termination_orphan_journal", "journal", "client-j"),
        ("journal_unsealed", "journal", "unsealed"),
        ("wallet_projection_mismatch", "wallet", "wallet"),
        ("provider_liability_mismatch", "provider", "seller"),
        ("period_unfulfilled_mismatch", "period", "period"),
        ("client_cover_mismatch", "service_evidence", "cover"),
        ("share_addon_mismatch", "addon", "addon"),
        ("share_daily_mismatch", "share_daily_lot", "daily"),
        ("credited_topup_missing_evidence", "topup", "credit"),
        ("commission_evidence_mismatch", "earning_lot", "lot"),
        (
            "earning_conversion_allocation_mismatch",
            "earning_lot",
            "lot",
        ),
        (
            "earning_conversion_missing_evidence",
            "earning_conversion",
            "conversion",
        ),
        ("token_order_orphan_journal", "journal", "token-j"),
        ("share_daily_orphan_journal", "journal", "daily-j"),
        ("client_cover_orphan_journal", "journal", "cover-j"),
        (
            "earning_conversion_orphan_journal",
            "journal",
            "conversion-j",
        ),
        ("commission_orphan_journal", "journal", "commission-j"),
        (
            "wallet_transfer_missing_evidence",
            "wallet_transfer",
            "transfer",
        ),
        ("wallet_transfer_orphan_journal", "journal", "transfer-j"),
        (
            "wallet_pending_transfer_mismatch",
            "wallet_transfer",
            "pending",
        ),
        (
            "paid_payout_missing_evidence",
            "provider_withdrawal",
            "payout",
        ),
        ("paid_payout_missing_evidence", "buyer_refund", "refund"),
        (
            "wallet_transfer_return_missing_evidence",
            "wallet_transfer_return",
            "return",
        ),
        (
            "wallet_transfer_return_orphan_journal",
            "journal",
            "return-j",
        ),
        (
            "financial_request_proof_invalid",
            "financial_request_proof",
            "proof",
        ),
    ];
    assert!(
        CRITICAL_CODES
            .iter()
            .all(|code| expected.iter().any(|e| e.0 == *code))
    );
    assert_eq!(audit_finance_tx(&c, AT).unwrap(), expected.len());
    for (code, kind, id) in expected {
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM market_finance_reconciliation_cases
            WHERE code=?1 AND object_kind=?2 AND object_id=?3 AND status='open'",
                params![code, kind, id],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1,
            "{code} {kind}"
        );
    }
    assert_eq!(audit_finance_tx(&c, AT).unwrap(), 0);
}

fn check(code: &str) -> Check {
    checks().into_iter().find(|c| c.rule.code == code).unwrap()
}

fn wallet(c: &Connection) {
    c.execute_batch(
        "INSERT INTO market_wallet_accounts(user_id,posted_units,created_at,updated_at)
        VALUES('old',1,'t','t'),('new',0,'t','t')",
    )
    .unwrap();
}

fn pending_mismatches(c: &Connection) -> Vec<(usize, usize, usize)> {
    c.prepare(
        "SELECT json_extract(details_json,'$.findings'), json_extract(details_json,'$.openCases'),
                json_extract(details_json,'$.recovered')
         FROM operator_alert_signal_outbox WHERE kind='market_finance_audit_mismatch'
           AND fingerprint='market:finance_audit_mismatch:finance_control:1'
           AND transition='firing' AND status='pending' ORDER BY rowid",
    )
    .unwrap()
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
    .unwrap()
    .collect::<crate::db::Result<_>>()
    .unwrap()
}

#[tokio::test]
async fn failed_summary_leaves_the_committed_batch_signal_pending() {
    let store = crate::test_support::in_memory_store();
    {
        let c = store.conn.lock().await;
        wallet(&c);
        // Only the final report knows this existing case now reconciles.
        case_tx(&c, "wallet_projection_mismatch", "wallet", "new", AT).unwrap();
        c.execute_batch(
            "CREATE TEMP TRIGGER reject_summary BEFORE INSERT ON operator_alert_signal_outbox
             WHEN NEW.kind='market_finance_audit_mismatch' AND json_extract(NEW.details_json,'$.recovered')=1
             BEGIN SELECT RAISE(ABORT,'summary failed'); END;",
        )
        .unwrap();
    }
    let audit = crate::market_payments::run_finance_audit(&store).await;
    assert_eq!((audit.findings, audit.unavailable), (1, true));
    let c = store.conn.lock().await;
    assert_eq!(critical_case_count_tx(&c).unwrap(), 2);
    assert_eq!(pending_mismatches(&c), [(1, 2, 0)]);
}

#[tokio::test]
async fn failed_batch_signal_rolls_back_cases_and_cursor_then_retries() {
    let store = crate::test_support::in_memory_store();
    store.conn.lock().await.execute_batch(
        "INSERT INTO market_journal_transactions(id,source_kind,source_id,action,asset_code,fingerprint,created_at)
         VALUES ('j1','audit_test','1','test','USD','f','t'), ('j2','audit_test','2','test','USD','f','t');
         CREATE TEMP TRIGGER reject_batch BEFORE INSERT ON operator_alert_signal_outbox
         WHEN NEW.kind='market_finance_audit_mismatch' BEGIN SELECT RAISE(ABORT,'signal failed'); END;",
    ).unwrap();
    let failed = run(&store, AT).await;
    assert_eq!((failed.findings, failed.unavailable), (0, true));
    {
        let c = store.conn.lock().await;
        assert_eq!(critical_case_count_tx(&c).unwrap(), 0);
        assert!(pending_mismatches(&c).is_empty());
        assert!(c.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM market_financial_audit_cursors WHERE name='unsealed_journals')",
            [], |r| r.get::<_, bool>(0),
        ).unwrap());
        c.execute_batch("DROP TRIGGER reject_batch").unwrap();
    }
    let retry = run(&store, AT).await;
    assert_eq!((retry.findings, retry.unavailable), (2, false));
    let c = store.conn.lock().await;
    assert_eq!(critical_case_count_tx(&c).unwrap(), 2);
    assert_eq!(Cursor::Named("unsealed_journals").read(&c).unwrap(), "j2");
    assert_eq!(pending_mismatches(&c), [(2, 2, 0)]);
}

#[tokio::test]
async fn recheck_only_opens_confirmed_findings_and_picks_up_new_damage_next_time() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    wallet(&*store.conn.lock().await);
    let check = check("wallet_projection_mismatch");
    let mut audit = Audit::default();
    let page = check.find(&store).await.unwrap();
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE market_wallet_accounts SET posted_units=1-posted_units",
            [],
        )
        .unwrap();
    audit.record(&store, &check, page, AT).await;
    assert_eq!(audit.findings, 0);
    let next = check.find(&store).await.unwrap();
    audit.record(&store, &check, next, AT).await;
    let c = store.conn.lock().await;
    assert!(!audit.unavailable);
    assert_eq!(audit.findings, 1);
    assert_eq!(
        c.query_row(
            "SELECT object_id FROM market_finance_reconciliation_cases",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "new"
    );
}

#[tokio::test]
async fn read_phase_finishes_under_the_file_writer_lock_and_memory_fallback_agrees() {
    for memory in [false, true] {
        let store = if memory {
            crate::test_support::in_memory_store()
        } else {
            AppStore::new_in_memory_for_tests().unwrap()
        };
        let c = store.conn.lock().await;
        wallet(&c);
        let guard = (!memory).then_some(c);
        let found = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let mut found = Vec::new();
            for check in checks() {
                for item in check.find(&store).await.unwrap().findings {
                    for id in item.ids.unwrap() {
                        found.push((item.rule.code, id));
                    }
                }
            }
            assert_eq!(store.read(recovered).await.unwrap().0, 0);
            found
        })
        .await
        .expect("audit reader waited for the writer");
        assert_eq!(found, [("wallet_projection_mismatch", "old".into())]);
        drop(guard);
        {
            let c = store.conn.lock().await;
            assert_eq!(critical_case_count_tx(&c).unwrap(), 0);
            assert_eq!(
                c.query_row(
                    "SELECT COUNT(*) FROM market_financial_audit_cursors",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                0
            );
        }
        let result = run(&store, AT).await;
        assert_eq!((result.findings, result.unavailable), (1, false));
    }
}

#[tokio::test]
async fn failed_second_write_retries_the_original_page_without_duplicate_cases() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let check = check("journal_unsealed");
    store.conn.lock().await.execute_batch("
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<22)
        INSERT INTO market_journal_transactions(id,source_kind,source_id,action,asset_code,fingerprint,created_at)
        SELECT printf('j%02d',i),'audit_test',printf('j%02d',i),'test','USD','f','t' FROM n;
        CREATE TEMP TRIGGER refuse_last BEFORE INSERT ON market_finance_reconciliation_cases
        WHEN NEW.object_id='j22' BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
    let first = run(&store, AT).await;
    assert_eq!((first.findings, first.unavailable), (20, true));
    {
        let c = store.conn.lock().await;
        assert_eq!(critical_case_count_tx(&c).unwrap(), 20);
        assert_eq!(pending_mismatches(&c), [(20, 20, 0)]);
        assert_eq!(check.cursor.read(&c).unwrap(), "");
        c.execute_batch("DROP TRIGGER refuse_last").unwrap();
    }
    let page = check.find(&store).await.unwrap();
    assert_eq!(page.findings[0].ids.as_ref().unwrap().len(), 22);
    let mut retry = Audit::default();
    retry.record(&store, &check, page, AT).await;
    let c = store.conn.lock().await;
    assert_eq!((retry.findings, retry.unavailable), (2, false));
    assert_eq!(critical_case_count_tx(&c).unwrap(), 22);
    assert_eq!(pending_mismatches(&c), [(20, 20, 0), (2, 22, 0)]);
    assert_eq!(check.cursor.read(&c).unwrap(), "j22");
}

#[tokio::test]
async fn late_writer_checks_current_status_and_keeps_the_newer_cursor() {
    let store = crate::test_support::in_memory_store();
    store
        .conn
        .lock()
        .await
        .execute_batch(
            "CREATE TEMP TABLE market_topup_orders(id TEXT,status TEXT,user_id TEXT);
        INSERT INTO market_topup_orders(id,status) VALUES('a','credited'),('a2','credited'),('b','pending')",
        )
        .unwrap();
    let check = check("credited_topup_missing_evidence");
    let old = check.find(&store).await.unwrap();
    store.conn.lock().await.execute_batch("UPDATE market_topup_orders SET status=CASE id WHEN 'b' THEN 'credited' ELSE 'pending' END").unwrap();
    let new = check.find(&store).await.unwrap();
    let mut audit = Audit::default();
    audit.record(&store, &check, new, AT).await;
    assert_eq!(audit.findings, 1);
    // The resolution predicate would also flag a pending top-up. The
    // original audit only includes credited ones.
    store
        .conn
        .lock()
        .await
        .execute_batch("UPDATE market_topup_orders SET status='credited' WHERE id='a'")
        .unwrap();
    audit.record(&store, &check, old, AT).await;
    let c = store.conn.lock().await;
    assert_eq!((audit.findings, audit.unavailable), (2, false));
    assert_eq!(check.cursor.read(&c).unwrap(), "b");
    assert_eq!(critical_case_count_tx(&c).unwrap(), 2);
}

#[test]
fn all_cursor_kinds_compare_the_old_value_even_when_the_row_was_absent() {
    let c = crate::test_support::database().unwrap();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    tx.execute_batch(
        "DELETE FROM market_finance_control; DELETE FROM market_commission_audit_cursor",
    )
    .unwrap();
    for cursor in [
        Cursor::Share,
        Cursor::Conversions,
        Cursor::Lots,
        Cursor::Named("finance_recheck"),
        Cursor::Named("token_orders"),
    ] {
        let (_, older) = cursor.page(&tx, "SELECT 'a' AS id").unwrap();
        let (_, newer) = cursor.page(&tx, "SELECT 'b' AS id").unwrap();
        newer.apply_tx(&tx, AT).unwrap();
        older.apply_tx(&tx, AT).unwrap();
        assert_eq!(cursor.read(&tx).unwrap(), "b");
        let (_, late) = cursor.page(&tx, "SELECT 'd' AS id").unwrap();
        let (_, current) = cursor.page(&tx, "SELECT 'e' AS id").unwrap();
        current.apply_tx(&tx, AT).unwrap();
        late.apply_tx(&tx, AT).unwrap();
        assert_eq!(cursor.read(&tx).unwrap(), "e");
    }
}

#[test]
fn voucher_posting_without_a_journal_is_not_a_new_voucher_case() {
    let c = crate::test_support::database().unwrap();
    c.execute_batch(
        "CREATE TEMP VIEW market_journal_postings AS SELECT 'missing' journal_id,
        'voucher_outstanding' account_kind",
    )
    .unwrap();
    assert!(
        critical_case_still_failed_tx(&c, "voucher_orphan_journal", "journal", "missing").unwrap()
    );
    assert_eq!(voucher_audit_tx(&c, AT).unwrap(), 0);
}

#[tokio::test]
async fn allocation_still_runs_when_commission_fails_on_the_shared_page() {
    let store = crate::test_support::in_memory_store();
    // Missing delivery_slice_id breaks the commission check only.
    store
        .conn
        .lock()
        .await
        .execute_batch(
            "CREATE TEMP TABLE market_provider_earning_lots(id TEXT, converted_units INTEGER, provider_user_id TEXT);
         INSERT INTO market_provider_earning_lots(id,converted_units) VALUES('lot',1)",
        )
        .unwrap();
    let check = check("commission_evidence_mismatch");
    let page = check.find(&store).await.unwrap();
    let mut audit = Audit::default();
    audit.record(&store, &check, page, AT).await;
    assert_eq!((audit.findings, audit.unavailable), (1, true));
    let c = store.conn.lock().await;
    assert_eq!(Cursor::Lots.read(&c).unwrap(), "");
    assert_eq!(
        c.query_row(
            "SELECT code FROM market_finance_reconciliation_cases WHERE object_id='lot'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "earning_conversion_allocation_mismatch"
    );
}
