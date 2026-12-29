//! Settle a reviewed DujiaoPay payment using only the authenticated order.
use super::*;
use crate::market_payments::{
    chain_fingerprint, chain_verifier, correction, dujiaopay, ensure_unused_receipt_tx,
    order_payment_terms_tx, paid_review_detail, valid_positive_decimal, validate_paid_terms_tx,
};
use serde_json::json;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Preview {
    gateway_status: String,
    payable_amount: Option<String>,
    payable_token_id: Option<String>,
    settled_amount: Option<String>,
    token_id: Option<String>,
    chain: Option<String>,
    tx_hash: Option<String>,
    confirmations: i64,
    minimum: Option<i64>,
    blocked: Option<&'static str>,
    credit_minor: i64,
    fee_minor: i64,
    can_credit_order: bool,
}

fn gross_minor(g: &GatewayOrder) -> Option<i64> {
    let amount = g
        .settled_amount
        .as_deref()
        .filter(|s| dujiaopay::valid_decimal(s))?;
    let end = amount
        .find('.')
        .map_or(amount.len(), |i| (i + 3).min(amount.len()));
    let cents = dujiaopay::parse_gateway_fiat_minor(&amount[..end]).ok()?;
    Some(cents.min(g.fiat_amount_minor))
}

// The independent check must cover the full reported transfer, even when
// the correction itself is rounded down or capped at the original order.
pub(super) async fn verify_received(
    snapshot: &OrderSnapshot,
    g: &GatewayOrder,
) -> Option<chain_verifier::Evidence> {
    let mut received = g.clone();
    received.fiat_amount_minor = gross_minor(g)?;
    received.payable_amount = g.settled_amount.clone();
    chain_verifier::verify(&snapshot.channel_id, &received)
        .await
        .ok()
        .flatten()
}

fn block_reason(g: &GatewayOrder) -> Option<&'static str> {
    if g.paid_source.as_deref() != Some("chain") {
        return Some("source");
    }
    let Some(rail) = g.token_id.as_deref().and_then(token_rail) else {
        return Some("currency");
    };
    if !rail.usd_stable() || g.chain.as_deref() != Some(rail.chain) {
        return Some("currency");
    }
    if !g.tx_id.as_deref().is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 200
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    }) {
        return Some("hash");
    }
    if g.confirmations.unwrap_or(0) < rail.min_confirmations {
        return Some("confirmations");
    }
    if gross_minor(g).is_none() {
        return Some("amount");
    }
    None
}

fn reviewable_tx(conn: &Connection, id: &str) -> Result<bool, AppError> {
    conn.query_row(
        "SELECT COUNT(*) > 0 AND COUNT(*) = SUM(CASE WHEN code='topup_verification_failed'
             AND detail_code IN ('paid_amount_short','paid_amount_missing','paid_method_not_allowed',
                 'paid_confirmations_low','paid_source_manual','gateway_terminal_payment_evidence')
             THEN 1 ELSE 0 END)
         AND NOT EXISTS(SELECT 1 FROM market_topup_receipts WHERE order_id=?1)
         AND NOT EXISTS(SELECT 1 FROM market_journal_transactions WHERE source_kind='topup' AND source_id=?1)
         FROM market_finance_reconciliation_cases
         WHERE object_kind='topup' AND object_id=?1 AND status='open'",
         params![id], |r| r.get(0),
    ).map_err(db_error("check chain payment review"))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_tx(
    conn: &Connection,
    id: &str,
    actor: &str,
    input: &ManualCreditRequest,
    loaded: &LoadedRevision,
    g: &GatewayOrder,
    independent: Option<chain_verifier::Evidence>,
    time: &str,
) -> Result<Preview, AppError> {
    let order = validated_snapshot_tx(conn, id, input, loaded, g)?;
    let terminal = matches!(g.status.as_str(), "expired" | "cancelled" | "canceled")
        && g.tx_id.as_deref().is_some_and(|s| !s.is_empty())
        && g.settled_amount
            .as_deref()
            .is_some_and(valid_positive_decimal);
    if g.status != "paid" && !terminal {
        return Err(AppError::coded_conflict(
            "topup_gateway_unpaid",
            "DujiaoPay has not matched a payment to this order.",
            json!({}),
        ));
    }
    // DujiaoPay already has the payment, but the next scheduled check has not
    // moved this closed order to review yet.
    if matches!(order.status.as_str(), "expired" | "cancelled") {
        return Err(AppError::coded_conflict(
            "topup_not_in_review",
            "Router has not checked this payment yet. Try again in a few minutes.",
            json!({}),
        ));
    }
    if order.status != "review_required" || !reviewable_tx(conn, id)? {
        return Err(AppError::Conflict(
            "this top-up has no reviewable payment".into(),
        ));
    }
    let terms = order_payment_terms_tx(conn, id, loaded)?;
    let due = g.payable_amount.clone().or(terms.payable_amount);
    let rail = g.token_id.as_deref().and_then(token_rail);
    let rate = conn
        .query_row(
            "SELECT platform_fee_rate_bps FROM market_topup_orders WHERE id=?1",
            params![id],
            |r| r.get(0),
        )
        .map_err(db_error("read frozen maintenance rate"))?;
    let gross = gross_minor(g).unwrap_or_default();
    let mut blocked = block_reason(g);
    let (fee, credit) = crate::market_wallet_policy::topup_amounts(gross, rate).unwrap_or_default();
    if blocked.is_none() && credit <= 0 {
        blocked = Some("fee");
    }
    let chain = g.chain.as_deref().unwrap_or_default();
    let token = g.token_id.as_deref().unwrap_or_default();
    let hash = g.tx_id.as_deref().unwrap_or_default();
    let fingerprint = chain_fingerprint(&loaded.merchant_fingerprint, chain, token, hash);
    if blocked.is_none() {
        ensure_unused_receipt_tx(conn, id, chain, hash, &fingerprint)?;
        if crate::market_risk::policy_tx(conn)?.chain_verification_required && independent.is_none()
        {
            blocked = Some("independent");
        } else if crate::market_risk::assess_settlement_tx(
            conn,
            id,
            &order.channel_id,
            gross,
            time,
            false,
        )?
        .is_some()
        {
            blocked = Some("risk");
        }
    }
    let settled = g.settled_amount.as_deref().unwrap_or_default();
    let covered = due.as_deref().is_some_and(|d| {
        valid_positive_decimal(d)
            && dujiaopay::compare_decimal(settled, d).is_some_and(|v| !v.is_lt())
    });
    let can_credit_order = blocked.is_none()
        && !terminal
        && covered
        && gross == order.amount_minor
        && validate_paid_terms_tx(conn, id, loaded, g)
            .err()
            .as_ref()
            .and_then(paid_review_detail)
            == Some("paid_method_not_allowed");
    let view = Preview {
        gateway_status: g.status.clone(),
        payable_amount: due,
        payable_token_id: terms.fixed_token_id.or_else(|| g.token_id.clone()),
        settled_amount: g.settled_amount.clone(),
        token_id: g.token_id.clone(),
        chain: g.chain.clone(),
        tx_hash: g.tx_id.clone(),
        confirmations: g.confirmations.unwrap_or(0),
        minimum: rail.map(|r| r.min_confirmations),
        blocked,
        credit_minor: credit,
        fee_minor: fee,
        can_credit_order,
    };
    if input.dry_run {
        return Ok(view);
    }
    let (target, kind, payload, action) = match input.decision.as_deref() {
        Some("refund") => {
            let reference = input
                .refund_reference
                .as_deref()
                .filter(|s| {
                    (1..=128).contains(&s.len())
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                })
                .ok_or_else(|| AppError::BadRequest("invalid refund reference".into()))?;
            correction::finish_order_tx(conn, id, "expired", actor, "owner_refunded", time)?;
            conn.execute(
                "UPDATE market_topup_orders SET refund_reference=?2, refunded_at=?3 WHERE id=?1",
                params![id, reference, time],
            )
            .map_err(db_error("record returned chain payment"))?;
            (
                id.to_owned(),
                "topup_refunded",
                json!({"reference":reference}),
                "topup_chain_refunded",
            )
        }
        Some(decision @ ("credit_received" | "credit"))
            if blocked.is_none() && (decision != "credit" || can_credit_order) =>
        {
            if let Some(evidence) = independent {
                chain_verifier::save_tx(conn, id, evidence, time)?;
            }
            let target = if decision == "credit_received" {
                let target =
                    correction::create_tx(conn, id, chain, token, settled, credit, fee, time)?;
                correction::finish_order_tx(
                    conn,
                    id,
                    "expired",
                    actor,
                    "owner_chain_credit",
                    time,
                )?;
                target
            } else {
                resolve_order_cases_tx(conn, id, actor, "owner_chain_credit", time)?;
                id.to_owned()
            };
            post_manual_credit_tx(
                conn,
                &target,
                actor,
                g.settled_amount.as_deref(),
                g.confirmations.unwrap_or(0),
                g.paid_at.as_deref(),
                chain,
                token,
                hash,
                &fingerprint,
                hash,
                "owner_chain_credit",
                time,
            )?;
            let (net, cost) = crate::market_wallet::topup_credit_terms_tx(conn, &target, gross)?;
            (
                target,
                "topup_credited_received",
                json!({"creditMinor":net,"feeMinor":cost}),
                "topup_chain_credited",
            )
        }
        _ => {
            return Err(AppError::Conflict(
                "payment cannot be credited; preview again".into(),
            ));
        }
    };
    audit_tx(
        conn,
        actor,
        action,
        "topup",
        id,
        input.decision.as_deref(),
        time,
    )?;
    conn.execute("UPDATE market_topup_events SET status='processed', processed_at=?2, processed_by='reconcile'
        WHERE order_id=?1 AND status='pending'",params![id,time]).map_err(db_error("close reviewed payment events"))?;
    crate::market_payments::payment_report::finish_tx(
        conn,
        id,
        if kind == "topup_refunded" {
            "refunded"
        } else {
            "credited"
        },
        time,
    )?;
    let mut payload = payload;
    payload["orderId"] = json!(target);
    payload["channel"] = json!("dujiaopay");
    if kind == "topup_credited_received"
        && !covered
        && view.payable_amount.is_some()
        && let Some(rail) = rail
    {
        payload["received"] = json!(format!("{settled} {}", rail.symbol));
    }
    crate::market_notifications::enqueue_user_notification_tx(
        conn,
        "buyer",
        &order.user_id,
        kind,
        "topup",
        &target,
        &format!("{kind}:dujiaopay:{id}"),
        payload,
        time,
    )?;
    Ok(view)
}
