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
