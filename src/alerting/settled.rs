//! Market incident lifetimes. Only the alerting worker reads business state.
//! The API and the worker use the same rule for each kind and object.
use crate::db::{Connection, OptionalExtension, params};
use crate::error::AppError;
use serde_json::Value;

pub(super) enum Rule<'a> {
    Manual,
    Signal,
    Record,
    Share(&'a str),
    DailyClaim,
    TokenClaim,
    Audit,
    StaleReviews,
    PaymentReport,
    Topup,
    ChannelCases,
    GatewayOrder(Option<&'a str>),
    Channel,
    BinanceAccount,
    Circuit,
    Earning,
    Dispute,
    Termination,
}

fn field<'a>(details: &'a Value, key: &str) -> Option<&'a str> {
    details[key].as_str().filter(|s| !s.trim().is_empty())
}

pub(super) fn rule<'a>(scope: &str, kind: &str, entity: &str, details: &'a Value) -> Rule<'a> {
    use Rule::*;
    if scope != "client" {
        return Signal;
    }
    match (kind, entity) {
        ("market_token_usage_rejected", "token_order") => {
            field(details, "shareId").map_or(Manual, Share)
        }
        ("market_share_daily_claim", "share_daily_claim") => DailyClaim,
        ("market_token_dispute", "token_order") => TokenClaim,
        ("market_finance_audit_mismatch", "finance_control") => Audit,
        ("market_topup_review_stale", "finance_control") => StaleReviews,
        ("market_topup_payment_reported", "topup") => PaymentReport,
        (
            "market_topup_review_stale"
            | "market_topup_reconcile_failing"
            | "market_gateway_identity_conflict"
            | "market_gateway_external_refund"
            | "market_gateway_orphan_paid_order",
            "topup",
        ) => Topup,
        ("market_gateway_orphan_paid_order", "payment_channel") => ChannelCases,
        ("market_gateway_orphan_paid_order", "gateway_order") => {
            GatewayOrder(field(details, "channelId"))
        }
        (
            "market_payment_channel_auth_failed"
            | "market_payment_channel_stopped"
            | "market_payment_secret_unreadable"
            | "market_topup_reconcile_failing",
            "payment_channel",
        ) => Channel,
        ("market_payment_secret_unreadable", "binance_pay_account") => BinanceAccount,
        ("market_topup_risk_circuit", "topup") => Circuit,
        ("market_earning_unlock_failed", "earning_lot") => Earning,
        ("market_dispute_opened", "service_dispute") => Dispute,
        ("market_share_termination_finance_pending", "share_termination") => Termination,
        (
            "market_commission_policy_changed"
            | "market_wallet_policy_changed"
            | "market_channel_promoted_live"
            | "market_service_notice_circuit",
            _,
        ) => Record,

        // These producers already send a matching resolved signal. The Binance
        // signals only cover the account and transfer respectively.
        ("market_payment_channel_auth_failed", "binance_pay_account")
        | ("market_payment_channel_failing", "payment_channel" | "binance_pay_account")
        | ("market_payment_fx_stale", "payment_channel" | "voucher_market")
        | ("market_gateway_orphan_paid_order", "binance_pay_transfer")
        | (
            "client_offline"
            | "share_control_dead_letter"
            | "market_voucher_dispute"
            | "market_token_source_review_requested"
            | "market_token_review_due"
            | "market_share_daily_control_failed"
            | "market_share_usage_high"
            | "market_share_daily_private_use"
            | "market_client_compensation_dispute"
            | "market_client_compensation_dispute_overdue"
            | "market_wallet_contract_reconcile_failed"
            | "market_client_cleanup_finalization_failed",
            _,
        ) => Signal,
        _ => Manual,
    }
}

impl Rule<'_> {
    pub(super) fn check(self, c: &Connection, id: &str, now: i64) -> Result<bool, AppError> {
        use Rule::*;
        let (sql, args) = match self {
            Signal | Manual | Record | GatewayOrder(None) => return Ok(false),
            Share(share) => (
                "SELECT NOT EXISTS(SELECT 1 FROM token_market_blocks WHERE kind='share' AND subject=?1)",
                params![share],
            ),
            DailyClaim => ("SELECT resolved_ms IS NOT NULL FROM share_daily_claims WHERE id=?1", params![id]),
            TokenClaim => ("SELECT resolved_ms IS NOT NULL FROM token_market_claims WHERE order_id=?1", params![id]),
            Audit => return Ok(crate::market_reconcile::critical_case_count_tx(c)? == 0),
            StaleReviews => {
                let Some(at) = chrono::DateTime::from_timestamp(now, 0) else {
                    return Ok(false);
                };
                return Ok(crate::market_payments::stale_topup_review_count_at_tx(c, at)? == 0);
            }
            PaymentReport => (
                "SELECT payment_report_ended_at IS NOT NULL FROM market_topup_orders WHERE id=?1",
                params![id],
            ),
            Topup => (
                "SELECT status IN ('credited','expired','cancelled') AND NOT EXISTS(
                    SELECT 1 FROM market_finance_reconciliation_cases
                    WHERE object_kind='topup' AND object_id=?1 AND status='open')
                 FROM market_topup_orders WHERE id=?1",
                params![id],
            ),
            ChannelCases | Earning => (
                "SELECT COUNT(*)>0 AND MIN(status='resolved') FROM market_finance_reconciliation_cases
                 WHERE object_kind=?1 AND object_id=?2 AND code=?3",
                match self {
                    ChannelCases => params!["payment_channel", id, "gateway_unmatched_claim"],
                    _ => params!["earning_lot", id, "earning_unlock_failed"],
                },
            ),
            // Require evidence from this channel, including older revisions.
            // The alert fingerprint only holds the order number, so an open
            // case for the same number under another merchant also blocks it.
            GatewayOrder(Some(channel)) => (
                "SELECT EXISTS(
                    SELECT 1 FROM market_finance_reconciliation_cases
                    WHERE object_kind='gateway_order' AND code='gateway_orphan_paid_order' AND status='resolved'
                      AND object_id IN (SELECT merchant_fingerprint || ':' || ?1
                          FROM market_payment_channel_revisions WHERE channel_id=?2))
                 AND NOT EXISTS(
                    SELECT 1 FROM market_finance_reconciliation_cases
                    WHERE object_kind='gateway_order' AND code='gateway_orphan_paid_order' AND status='open'
                      AND substr(object_id, -length(?1)-1) = ':' || ?1)",
                params![id, channel],
            ),
            Channel => (
                "SELECT rollout_state!='off' OR archived_at IS NOT NULL FROM market_payment_channels WHERE id=?1",
                params![id],
            ),
            BinanceAccount => (
                "SELECT archived_at IS NOT NULL OR last_error_code IS NOT 'SECRET_UNREADABLE'
                 FROM market_binance_pay_accounts WHERE id=?1",
                params![id],
            ),
            Circuit => ("SELECT topup_circuit_open=0 FROM market_financial_risk_policy WHERE id=1", params![]),
            Dispute => ("SELECT status='resolved' FROM market_service_disputes WHERE id=?1", params![id]),
            Termination => ("SELECT status!='finance_pending' FROM share_market_terminations WHERE id=?1", params![id]),
        };
        Ok(c.query_row(sql, args, |r| r.get(0))
            .optional()?
            .unwrap_or(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market_payments::{finance_audits, run_finance_audit};
    use crate::market_reconcile::{case_tx, critical_case_count_tx, finance_hold_tx};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Default, Clone)]
    struct Log(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn assert_held(c: &Connection) {
        assert!(
            !rule(
                "client",
                "market_finance_audit_mismatch",
                "finance_control",
                &Value::Null
            )
            .check(c, "1", 0)
            .unwrap()
        );
        assert!(finance_hold_tx(c, "old").unwrap().is_some());
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM operator_alert_signal_outbox
            WHERE kind='market_finance_audit_mismatch' AND transition='resolved'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }

    #[tokio::test(start_paused = true)]
    async fn restart_is_silent_for_five_minutes_and_shutdown_discards_a_waiting_read() {
        use futures_util::poll;
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let log = Log::default();
        let writer = log.clone();
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::ERROR)
                .with_writer(move || writer.clone())
                .finish(),
        );
        {
            let c = store.conn.lock().await;
            c.execute_batch("INSERT INTO market_wallet_accounts(user_id,posted_units,created_at,updated_at)
                VALUES('old',0,'t','t'),('new',1,'t','t');
                UPDATE market_finance_control SET share_termination_audit_cursor='share',earning_conversion_audit_cursor='conversion';
                UPDATE market_commission_audit_cursor SET last_lot_id='lot';
                INSERT INTO market_financial_audit_cursors VALUES('finance_recheck','old','t')").unwrap();
            case_tx(&c, "wallet_projection_mismatch", "wallet", "old", "t").unwrap();
        }
        let mut worker = Box::pin(finance_audits(store.clone(), shutdown));
        assert!(poll!(&mut worker).is_pending());
        tokio::time::advance(Duration::from_secs(299)).await;
        assert!(poll!(&mut worker).is_pending());
        assert!(poll!(Box::pin(store.conn.reader_wait.notified())).is_pending());
        let c = store.conn.lock().await;
        assert_held(&c);
        assert_eq!(critical_case_count_tx(&c).unwrap(), 1);
        assert!(c.query_row("SELECT share_termination_audit_cursor='share' AND earning_conversion_audit_cursor='conversion'
            AND (SELECT last_lot_id FROM market_commission_audit_cursor)='lot'
            AND (SELECT COUNT(*) FROM market_financial_audit_cursors)=1
            AND (SELECT last_id FROM market_financial_audit_cursors WHERE name='finance_recheck')='old'
            AND NOT EXISTS(SELECT 1 FROM operator_alert_signal_outbox)
            FROM market_finance_control",[],|r|r.get::<_,bool>(0)).unwrap());
        assert!(log.0.lock().unwrap().is_empty());
        drop(c);
        // Keep the first snapshot queued without holding the writer.
        let _readers = store
            .conn
            .readers
            .clone()
            .acquire_many_owned(4)
            .await
            .unwrap();
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::select! {
            _ = &mut worker => panic!("early audit exit"),
            _ = store.conn.reader_wait.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(1)) => panic!("missing first audit"),
        }
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(1), worker)
            .await
            .unwrap();
        let c = store.conn.lock().await;
        assert_held(&c);
        assert_eq!(critical_case_count_tx(&c).unwrap(), 1);
        assert!(log.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_check_does_not_close_an_incident_or_hide_a_later_finding() {
        let store = crate::test_support::in_memory_store();
        {
            let c = store.conn.lock().await;
            case_tx(&c, "wallet_projection_mismatch", "wallet", "old", "t").unwrap();
            c.execute_batch("CREATE TEMP VIEW market_verified_wallet_transfer_evidence AS SELECT 'broken' AS missing;
                CREATE TEMP TRIGGER fail_cursor BEFORE INSERT ON market_financial_audit_cursors
                    WHEN NEW.name='voucher_order_mismatch' BEGIN SELECT RAISE(ABORT,'private@example.org'); END;").unwrap();
        }
        let log = Log::default();
        let writer = log.clone();
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::ERROR)
                .with_writer(move || writer.clone())
                .finish(),
        );
        // One new batch and the final summary share the incident.
        for (expected, signals) in [(0, 0), (1, 2)] {
            let audit = run_finance_audit(&store).await;
            assert!(audit.unavailable);
            assert_eq!(audit.findings, expected);
            let c = store.conn.lock().await;
            assert_held(&c);
            assert_eq!(
                c.query_row(
                    "SELECT COUNT(*) FROM operator_alert_signal_outbox
                WHERE kind='market_finance_audit_mismatch'",
                    [],
                    |r| r.get::<_, usize>(0)
                )
                .unwrap(),
                signals
            );
            assert_eq!(
                c.query_row(
                    "SELECT COUNT(*) FROM market_financial_audit_cursors
                WHERE name IN ('wallet_transfer_missing_evidence','voucher_order_mismatch')",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                0
            );
            if expected == 0 {
                c.execute(
                    "INSERT INTO market_wallet_accounts(user_id,posted_units,created_at,updated_at)
                    VALUES('new',1,'t','t')",
                    [],
                )
                .unwrap();
            }
        }
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert_eq!(text.matches("market finance audit unavailable").count(), 2);
        assert!(
            text.contains("wallet_transfer_missing_evidence")
                && text.contains("voucher_order_mismatch")
        );
        assert!(!text.contains("private@example.org"));
    }

    #[tokio::test]
    async fn stale_topup_review_failure_warns_without_marking_the_audit_unavailable() {
        let store = crate::test_support::in_memory_store();
        // Only the top-up age check needs review.detail_code.
        store.conn.lock().await.execute_batch(
            "CREATE TEMP VIEW market_finance_reconciliation_cases AS
             SELECT id,code,object_kind,object_id,status,created_at FROM main.market_finance_reconciliation_cases",
        ).unwrap();
        let log = Log::default();
        let writer = log.clone();
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::WARN)
                .with_writer(move || writer.clone())
                .finish(),
        );
        let audit = run_finance_audit(&store).await;
        assert!(!audit.unavailable);
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert_eq!(
            text.matches("market top-up review age check unavailable")
                .count(),
            1
        );
        assert!(!text.contains("market finance audit unavailable"));
    }
}
