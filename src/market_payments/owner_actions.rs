//! Owner money actions on top-ups that automatic verification cannot settle.
//!
//! Both actions accept a dry run that previews the outcome without writing,
//! and the committed call must match what the Owner reviewed. A manual credit
//! re-authenticates the gateway order and is optimistic on the order's
//! `updated_at`. A reversal requires a recorded or owner-confirmed refund and must
//! repeat the previewed shortfall, because the buyer's balance can change
//! between preview and commit. They are Router-owner only.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use uuid::Uuid;

use super::{
    GatewayOrder, LoadedRevision, ServerState, audit_tx, db_error, get_bound_gateway_order,
    load_order_revision, no_store, notify_topup_tx, now, token_rail, valid_reason_code,
    validate_gateway_identity_tx,
};
use crate::db::{Connection, OptionalExtension, TransactionBehavior, params};
use crate::error::AppError;

mod chain;
#[cfg(test)]
mod chain_tests;

const MANUAL_SOURCES: &[&str] = &["merchant_claim", "platform_manual", "merchant_manual"];

pub(super) fn valid_reference(value: &str) -> bool {
    (8..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
}

struct OrderSnapshot {
    user_id: String,
    channel_id: String,
    gateway_kind: String,
    revision: i64,
    status: String,
    updated_at: String,
    amount_minor: i64,
    gateway_order_id: Option<String>,
}

fn snapshot_tx(conn: &Connection, order_id: &str) -> Result<OrderSnapshot, AppError> {
    conn.query_row(
        "SELECT user_id, channel_id, channel_revision, status, updated_at, amount_minor,
                gateway_order_id, (SELECT gateway_kind FROM market_payment_channels
                    WHERE id=market_topup_orders.channel_id)
         FROM market_topup_orders WHERE id = ?1",
        params![order_id],
        |row| {
            Ok(OrderSnapshot {
                user_id: row.get(0)?,
                channel_id: row.get(1)?,
                revision: row.get(2)?,
                status: row.get(3)?,
                updated_at: row.get(4)?,
                amount_minor: row.get(5)?,
                gateway_order_id: row.get(6)?,
                gateway_kind: row.get(7)?,
            })
        },
    )
    .optional()
    .map_err(db_error("read top-up for owner action"))?
    .ok_or_else(|| AppError::NotFound("top-up order not found".into()))
}

async fn authenticated_gateway(
    state: &ServerState,
    order_id: &str,
) -> Result<(OrderSnapshot, LoadedRevision, GatewayOrder), AppError> {
    let (snapshot, loaded) = {
        let conn = state.store.conn.lock().await;
        super::perpay::reject_order(&conn, order_id)?;
        super::binance_pay::reject_order_tx(&conn, order_id)?;
        let snapshot = snapshot_tx(&conn, order_id)?;
        let loaded = load_order_revision(
            &conn,
            &state.market_payments,
            &snapshot.channel_id,
            snapshot.revision,
        )?;
        (snapshot, loaded)
    };
    let gateway_id = snapshot
        .gateway_order_id
        .clone()
        .ok_or_else(|| AppError::Conflict("top-up has no gateway order".into()))?;
    let gateway = get_bound_gateway_order(
        state,
        &snapshot.channel_id,
        snapshot.revision,
        &loaded,
        &gateway_id,
    )
    .await?;
    Ok((snapshot, loaded, gateway))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ManualCreditRequest {
    expected_updated_at: String,
    /// The transfer hash the merchant matched to this order. Defaults to the
    /// hash DujiaoPay recorded, which the Owner checks on the explorer.
    #[serde(default)]
    tx_hash: String,
    /// Used only when the gateway response omits the rail.
    token_id: Option<String>,
    /// Defaults to the transfer hash.
    #[serde(default)]
    evidence_reference: String,
    /// Defaults to `owner_verified_payment`.
    #[serde(default)]
    reason_code: String,
    dry_run: bool,
    expected_evidence: Option<String>,
    decision: Option<String>,
    refund_reference: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ManualCreditView {
    order_id: String,
    gateway_status: String,
    paid_source: Option<String>,
    amount_minor: i64,
    credit_minor: i64,
    fee_minor: i64,
    token_id: String,
    chain: String,
    tx_hash: String,
    credited: bool,
}

fn validated_snapshot_tx(
    conn: &Connection,
    order_id: &str,
    input: &ManualCreditRequest,
    loaded: &LoadedRevision,
    gateway: &GatewayOrder,
) -> Result<OrderSnapshot, AppError> {
    let snapshot = snapshot_tx(conn, order_id)?;
    if snapshot.updated_at != input.expected_updated_at {
        return Err(AppError::Conflict(
            "top-up changed; reload before crediting".into(),
        ));
    }
    if snapshot.status == "credited" || super::owner_payment_resolved_tx(conn, order_id)? {
        return Err(AppError::Conflict("top-up is already settled".into()));
    }
    let gateway_id = snapshot
        .gateway_order_id
        .as_deref()
        .ok_or_else(|| AppError::Conflict("top-up has no gateway order".into()))?;
    validate_gateway_identity_tx(
        conn,
        order_id,
        &snapshot.channel_id,
        snapshot.revision,
        loaded,
        gateway_id,
        gateway,
    )?;
    Ok(snapshot)
}

/// Credit a top-up whose gateway order is paid through a merchant claim or
/// manual reconciliation.
#[allow(clippy::too_many_arguments)]
fn apply_manual_credit_tx(
    conn: &Connection,
    order_id: &str,
    actor: &str,
    input: &ManualCreditRequest,
    loaded: &LoadedRevision,
    gateway: &GatewayOrder,
    time: &str,
) -> Result<ManualCreditView, AppError> {
    let snapshot = validated_snapshot_tx(conn, order_id, input, loaded, gateway)?;
    if gateway.status != "paid" {
        return Err(AppError::Conflict(
            "DujiaoPay does not report this order paid".into(),
        ));
    }
    if !gateway
        .paid_source
        .as_deref()
        .is_some_and(|source| MANUAL_SOURCES.contains(&source))
    {
        return Err(AppError::Conflict(
            "only merchant-claimed or manually reconciled payments use this action".into(),
        ));
    }
    if manual_amount_short_tx(conn, order_id, loaded, gateway)? {
        return Err(AppError::Conflict(
            "received less than the amount due; review the chain payment".into(),
        ));
    }
    let token = gateway
        .token_id
        .clone()
        .or_else(|| input.token_id.clone())
        .ok_or_else(|| AppError::BadRequest("payment token is required".into()))?;
    let rail =
        token_rail(&token).ok_or_else(|| AppError::BadRequest("unsupported token".into()))?;
    let chain = gateway.chain.clone().unwrap_or_else(|| rail.chain.into());
    if chain != rail.chain {
        return Err(AppError::Conflict(
            "payment chain does not match its token".into(),
        ));
    }
    let tx_hash = gateway
        .tx_id
        .clone()
        .unwrap_or_else(|| input.tx_hash.clone());
    if tx_hash != input.tx_hash {
        return Err(AppError::coded_conflict(
            "topup_hash_differs",
            "The transfer hash differs from the one DujiaoPay recorded.",
            serde_json::json!({"recorded": tx_hash}),
        ));
    }
    let receipt_fingerprint =
        super::chain_fingerprint(&loaded.merchant_fingerprint, &chain, &token, &tx_hash);
    super::ensure_unused_receipt_tx(conn, order_id, &chain, &tx_hash, &receipt_fingerprint)?;
    let (credit_minor, fee_minor) =
        crate::market_wallet::topup_credit_terms_tx(conn, order_id, snapshot.amount_minor)?;
    let view = ManualCreditView {
        order_id: order_id.into(),
        gateway_status: gateway.status.clone(),
        paid_source: gateway.paid_source.clone(),
        amount_minor: snapshot.amount_minor,
        credit_minor,
        fee_minor,
        token_id: token.clone(),
        chain: chain.clone(),
        tx_hash: tx_hash.clone(),
        credited: !input.dry_run,
    };
    if input.dry_run {
        return Ok(view);
    }
    post_manual_credit_tx(
        conn,
        order_id,
        actor,
        gateway.settled_amount.as_deref(),
        gateway.confirmations.unwrap_or(0),
        gateway.paid_at.as_deref(),
        &chain,
        &token,
        &tx_hash,
        &receipt_fingerprint,
        &input.evidence_reference,
        &input.reason_code,
        time,
    )?;
    resolve_order_cases_tx(conn, order_id, actor, &input.reason_code, time)?;
    audit_tx(
        conn,
        actor,
        "topup_manual_claim_credited",
        "topup",
        order_id,
        Some(&input.reason_code),
        time,
    )?;
    notify_topup_tx(conn, order_id, "topup_credited", time)?;
    Ok(view)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn post_manual_credit_tx(
    conn: &Connection,
    order_id: &str,
    actor: &str,
    settled_amount: Option<&str>,
    confirmations: i64,
    paid_at: Option<&str>,
    chain: &str,
    token: &str,
    tx_hash: &str,
    receipt_fingerprint: &str,
    evidence: &str,
    reason: &str,
    time: &str,
) -> Result<(), AppError> {
    let snapshot = snapshot_tx(conn, order_id)?;
    let settled = format!(
        "{}.{:02}",
        snapshot.amount_minor / 100,
        snapshot.amount_minor % 100
    );
    conn.execute(
        "INSERT INTO market_topup_receipts
         (order_id, chain, token_id, tx_id, settled_amount, confirmations,
          receipt_fingerprint, observed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            order_id,
            chain,
            token,
            tx_hash,
            settled_amount.unwrap_or(&settled),
            confirmations,
            receipt_fingerprint,
            time
        ],
    )
    .map_err(db_error("record manual top-up receipt"))?;
    let journal = crate::market_wallet::credit_manual_topup_tx(
        conn,
        &snapshot.user_id,
        order_id,
        snapshot.amount_minor,
        receipt_fingerprint,
        time,
    )?;
    if !journal.inserted {
        return Err(AppError::Internal(
            "manual top-up journal already exists".into(),
        ));
    }
    let changed = conn
        .execute(
            "UPDATE market_topup_orders
             SET status = 'credited', credited_journal_id = ?2, paid_at = ?3, updated_at = ?4,
                 next_reconcile_at = NULL, reconcile_hint_pending = 0
             WHERE id = ?1 AND updated_at = ?5 AND status != 'credited'",
            params![order_id, journal.id, paid_at, time, snapshot.updated_at],
        )
        .map_err(db_error("mark manual top-up credited"))?;
    if changed != 1 {
        return Err(AppError::Conflict(
            "top-up changed during manual credit".into(),
        ));
    }
    record_action_tx(
        conn,
        order_id,
        "credit_manual_claim",
        actor,
        snapshot.amount_minor,
        0,
        evidence,
        reason,
        &journal.id,
        time,
    )?;
    super::finish_buyer_recheck_tx(conn, order_id, Some("credited"))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_action_tx(
    conn: &Connection,
    order_id: &str,
    action: &str,
    actor: &str,
    amount_minor: i64,
    shortfall_minor: i64,
    evidence: &str,
    reason: &str,
    journal_id: &str,
    time: &str,
) -> Result<(), AppError> {
    conn.execute(
        "INSERT INTO market_topup_owner_actions
         (id, order_id, action, actor_user_id, amount_minor, shortfall_minor,
          evidence_reference, reason_code, journal_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            Uuid::new_v4().to_string(),
            order_id,
            action,
            actor,
            amount_minor,
            shortfall_minor,
            evidence,
            reason,
            journal_id,
            time
        ],
    )
    .map_err(|error| {
        if error.to_string().contains("UNIQUE") {
            AppError::Conflict("this owner action was already taken".into())
        } else {
            AppError::Internal(format!("record owner top-up action failed: {error}"))
        }
    })?;
    Ok(())
}

/// Close the top-up's open review cases. They are not critical cases, so the
/// direct update mirrors `resolve_case_tx` without its invariant recheck.
pub(super) fn resolve_order_cases_tx(
    conn: &Connection,
    order_id: &str,
    actor: &str,
    reason: &str,
    time: &str,
) -> Result<(), AppError> {
    let ids = {
        let mut statement = conn
            .prepare(
                "SELECT id FROM market_finance_reconciliation_cases
                 WHERE object_kind = 'topup' AND object_id = ?1 AND status = 'open'",
            )
            .map_err(db_error("prepare top-up cases"))?;
        statement
            .query_map(params![order_id], |row| row.get::<_, String>(0))
            .map_err(db_error("query top-up cases"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error("read top-up cases"))?
    };
    for id in ids {
        crate::market_reconcile::resolve_case_tx(conn, &id, actor, reason, time)?;
    }
    Ok(())
}

/// The one-step Owner flow sends only the order revision: the transfer hash
/// comes from the gateway and the evidence points at that hash.
fn fill_manual_credit_defaults(input: &mut ManualCreditRequest, gateway: &GatewayOrder) {
    if input.tx_hash.trim().is_empty() {
        input.tx_hash = gateway.tx_id.clone().unwrap_or_default();
    }
    if input.evidence_reference.trim().is_empty() {
        input.evidence_reference = input.tx_hash.clone();
    }
    if input.reason_code.trim().is_empty() {
        input.reason_code = "owner_verified_payment".into();
    }
}

fn manual_amount_short_tx(
    conn: &Connection,
    id: &str,
    loaded: &LoadedRevision,
    gateway: &GatewayOrder,
) -> Result<bool, AppError> {
    let Some(received) = gateway.settled_amount.as_deref() else {
        return Ok(false);
    };
    let terms = super::order_payment_terms_tx(conn, id, loaded)?;
    let fiat = format!(
        "{}.{:02}",
        gateway.fiat_amount_minor / 100,
        gateway.fiat_amount_minor % 100
    );
    let due = gateway
        .payable_amount
        .as_deref()
        .or(terms.payable_amount.as_deref())
        .unwrap_or(&fiat);
    Ok(!super::valid_positive_decimal(due)
        || super::dujiaopay::compare_decimal(received, due).is_none_or(|v| v.is_lt()))
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PaymentReview {
    Manual(ManualCreditView),
    Chain(chain::Preview),
}

#[derive(Serialize)]
struct PaymentView {
    evidence: String,
    #[serde(flatten)]
    review: PaymentReview,
}

#[allow(clippy::too_many_arguments)]
fn payment_tx(
    conn: &Connection,
    order_id: &str,
    actor: &str,
    input: &ManualCreditRequest,
    loaded: &LoadedRevision,
    gateway: &GatewayOrder,
    independent: Option<super::chain_verifier::Evidence>,
    time: &str,
) -> Result<PaymentView, AppError> {
    // Confirmations may advance while the dialog is open. Recheck their floor
    // below, but bind every other money field to the authenticated preview.
    let facts = serde_json::json!([
        order_id,
        input.expected_updated_at,
        gateway.order_id,
        gateway.status,
        gateway.paid_source,
        gateway.chain,
        gateway.token_id,
        gateway.tx_id,
        gateway.payable_amount,
        gateway.settled_amount,
        input.tx_hash,
        input.token_id
    ]);
    let evidence = hex::encode(sha2::Sha256::digest(facts.to_string()));
    if !input.dry_run && input.expected_evidence.as_ref() != Some(&evidence) {
        return Err(AppError::coded_conflict(
            "MARKET_TOPUP_PREVIEW_CHANGED",
            "payment changed; preview again",
            serde_json::json!({}),
        ));
    }
    let manual = gateway.status == "paid"
        && gateway
            .paid_source
            .as_deref()
            .is_some_and(|s| MANUAL_SOURCES.contains(&s));
    let review = if manual && !manual_amount_short_tx(conn, order_id, loaded, gateway)? {
        if input.decision.is_some()
            || !valid_reason_code(&input.reason_code)
            || !valid_reference(&input.evidence_reference)
            || !valid_reference(&input.tx_hash)
        {
            return Err(AppError::BadRequest(
                "enter a verified transfer hash and reference".into(),
            ));
        }
        PaymentReview::Manual(apply_manual_credit_tx(
            conn, order_id, actor, input, loaded, gateway, time,
        )?)
    } else {
        PaymentReview::Chain(chain::resolve_tx(
            conn,
            order_id,
            actor,
            input,
            loaded,
            gateway,
            independent,
            time,
        )?)
    };
    Ok(PaymentView { evidence, review })
}

pub(super) async fn credit_manual_claim(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(order_id): Path<String>,
    Json(mut input): Json<ManualCreditRequest>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = crate::market_finance_auth::write_owner_session(&state, &headers).await?;
    let (snapshot, loaded, gateway) = authenticated_gateway(&state, &order_id).await?;
    fill_manual_credit_defaults(&mut input, &gateway);
    let verify_chain = gateway.paid_source.as_deref() == Some("chain")
        && input.decision.as_deref() != Some("refund")
        && crate::market_risk::policy_tx(&*state.store.conn.lock().await)?
            .chain_verification_required;
    let evidence = if verify_chain {
        chain::verify_received(&snapshot, &gateway).await
    } else {
        None
    };
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin manual top-up credit"))?;
    crate::market_finance_auth::require_live_session_tx(&tx, &session, &now())?;
    let view = payment_tx(
        &tx,
        &order_id,
        &session.user_id,
        &input,
        &loaded,
        &gateway,
        evidence,
        &now(),
    )?;
    tx.commit()
        .map_err(db_error("commit manual top-up credit"))?;
    Ok((no_store(), Json(view)))
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ReverseRequest {
    pub(super) amount_minor: i64,
    pub(super) evidence_reference: String,
    pub(super) reason_code: String,
    pub(super) dry_run: bool,
    /// The shortfall the dry run showed. Required to commit: a different
    /// value means the balance moved and the Owner must review again.
    #[serde(default)]
    pub(super) expected_shortfall_minor: Option<i64>,
}

// PerPay constructs ReverseRequest internally after its own refund review.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ExternalRefundRequest {
    #[serde(default)]
    refund_confirmed: bool,
    expected_wallet_version: Option<i64>,
    expected_reversed_minor: Option<i64>,
    #[serde(flatten)]
    reversal: ReverseRequest,
}

impl ReverseRequest {
    pub(super) fn with_confirmation(&self, refund_confirmed: bool) -> ExternalRefundRequest {
        ExternalRefundRequest {
            reversal: self.clone(),
            refund_confirmed,
            expected_wallet_version: None,
            expected_reversed_minor: None,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReverseView {
    order_id: String,
    amount_minor: i64,
    principal_minor: i64,
    fee_minor: i64,
    from_wallet_minor: i64,
    shortfall_minor: i64,
    wallet_version: i64,
    reversed_minor: i64,
    remaining_minor: i64,
    refund_recorded: bool,
    reversed: bool,
}

pub(super) fn apply_reversal_tx(
    conn: &Connection,
    order_id: &str,
    actor: &str,
    request: &ExternalRefundRequest,
    time: &str,
) -> Result<ReverseView, AppError> {
    let (id, _) = super::credited_order_tx(conn, order_id)?
        .ok_or_else(|| AppError::Conflict("only a credited top-up can be reversed".into()))?;
    // PerPay registers the refund and checks the live order first, so an
    // Owner's word alone never reverses an Alipay top-up or its correction.
    if super::perpay::is_order_or_correction(conn, &id)? {
        return Err(AppError::coded_conflict(
            "topup_refund_perpay",
            "Reverse Alipay top-ups under Alipay orders.",
            serde_json::json!({}),
        ));
    }
    reverse_tx(conn, &id, actor, request, time)
}

pub(super) fn perpay_reversal_tx(
    conn: &Connection,
    order_id: &str,
    actor: &str,
    input: &ReverseRequest,
    time: &str,
) -> Result<ReverseView, AppError> {
    if !super::perpay::is_order_or_correction(conn, order_id)? {
        return Err(AppError::Conflict("PerPay order required".into()));
    }
    reverse_tx(conn, order_id, actor, &input.with_confirmation(true), time)
}

/// One outside refund settles one order. The callers' BEGIN IMMEDIATE makes
/// this check and `record_action_tx` one step. Chain hashes are compared
/// without case, on every channel.
pub(super) fn check_refund_reference_tx(
    conn: &Connection,
    reference: &str,
    own_order: Option<&str>,
) -> Result<(), AppError> {
    let used: Option<String> = conn
        .query_row(
            "SELECT order_id FROM market_topup_owner_actions
             WHERE action='reverse_external_refund' AND evidence_reference=?1 COLLATE NOCASE
               AND (?2 IS NULL OR order_id=?2)
             UNION ALL SELECT id FROM market_topup_orders
             WHERE ?2 IS NULL AND refund_reference=?1 COLLATE NOCASE
             UNION ALL SELECT order_id FROM market_binance_pay_transfers
             WHERE ?2 IS NULL AND outcome='refunded' AND outcome_reference=?1 COLLATE NOCASE
             UNION ALL SELECT order_id FROM market_perpay_decisions
             WHERE ?2 IS NULL AND action='refund' AND evidence=?1 COLLATE NOCASE
             LIMIT 1",
            params![reference, own_order],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_error("check refund reference"))?;
    if let Some(id) = used {
        return Err(AppError::coded_conflict(
            "topup_refund_reused",
            format!("This refund reference was already used on order {id}."),
            serde_json::json!({"orderId":id}),
        ));
    }
    if own_order.is_some() {
        return Ok(());
    }
    let incoming: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM market_binance_pay_transfers
                 WHERE binance_order_id=?1 OR transaction_id=?1)
               OR EXISTS(SELECT 1 FROM market_topup_receipts WHERE tx_id=?1 COLLATE NOCASE)",
            params![reference],
            |r| r.get(0),
        )
        .map_err(db_error("check incoming payment reference"))?;
    if incoming {
        return Err(AppError::coded_conflict(
            "topup_refund_incoming",
            "This is a payment reference. Enter the refund reference.",
            serde_json::json!({}),
        ));
    }
    Ok(())
}

fn reverse_tx(
    conn: &Connection,
    order_id: &str,
    actor: &str,
    request: &ExternalRefundRequest,
    time: &str,
) -> Result<ReverseView, AppError> {
    let input = &request.reversal;
    let snapshot = snapshot_tx(conn, order_id)?;
    if snapshot.status != "credited" {
        return Err(AppError::Conflict(
            "only a credited top-up can be reversed".into(),
        ));
    }
    if input.amount_minor <= 0 {
        return Err(AppError::BadRequest(
            "reversal must be positive and at most the credited amount".into(),
        ));
    }
    let refund_case: Option<String> = conn
        .query_row(
            "SELECT id FROM market_finance_reconciliation_cases
             WHERE object_kind = 'topup' AND object_id = ?1
               AND code = 'external_refund_recorded' AND status = 'open'",
            params![order_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error("check recorded gateway refund"))?;
    if refund_case.is_none() && !request.refund_confirmed {
        return Err(AppError::coded_conflict(
            "topup_refund_unconfirmed",
            "Confirm that the buyer has been refunded.",
            serde_json::json!({}),
        ));
    }
    // PerPay reserves references in its own two-step review.
    let own_order = (snapshot.gateway_kind == "perpay").then_some(order_id);
    check_refund_reference_tx(conn, &input.evidence_reference, own_order)?;
    let reversed_minor = crate::market_wallet::topup_reversed_minor_tx(conn, order_id)?;
    let remaining_minor = snapshot.amount_minor - reversed_minor;
    if input.amount_minor > remaining_minor {
        return Err(AppError::coded_conflict(
            "topup_refund_exceeds_remaining",
            "The amount exceeds the remaining payment.",
            serde_json::json!({"remainingMinor":remaining_minor}),
        ));
    }
    let wallet = crate::market_wallet::wallet_snapshot_tx(conn, &snapshot.user_id)?;
    let available_minor =
        wallet.available_units.max(0) / crate::market_common::MONEY_UNITS_PER_MINOR;
    let (principal_minor, fee_minor) =
        crate::market_wallet::topup_reversal_terms_tx(conn, order_id, input.amount_minor)?;
    let from_wallet_minor = principal_minor.min(available_minor);
    let mut view = ReverseView {
        order_id: order_id.into(),
        amount_minor: input.amount_minor,
        principal_minor,
        fee_minor,
        from_wallet_minor,
        shortfall_minor: principal_minor - from_wallet_minor,
        wallet_version: wallet.version,
        reversed_minor,
        remaining_minor,
        refund_recorded: refund_case.is_some(),
        reversed: false,
    };
    if input.dry_run {
        return Ok(view);
    }
    if request
        .expected_wallet_version
        .is_some_and(|v| v != wallet.version)
        || request
            .expected_reversed_minor
            .is_some_and(|v| v != reversed_minor)
    {
        return Err(AppError::coded_conflict(
            "MARKET_TOPUP_PREVIEW_CHANGED",
            "Payment changed. Preview again.",
            serde_json::json!({}),
        ));
    }
    if input.expected_shortfall_minor != Some(view.shortfall_minor) {
        return Err(AppError::Conflict(
            "the buyer balance changed since the preview; preview the reversal again".into(),
        ));
    }
    let (journal, shortfall) = crate::market_wallet::reverse_topup_credit_tx(
        conn,
        &snapshot.user_id,
        order_id,
        input.amount_minor,
        &input.evidence_reference,
        time,
    )?;
    if !journal.inserted {
        return Err(AppError::Conflict(
            "this top-up was already reversed".into(),
        ));
    }
    view.shortfall_minor = shortfall;
    view.from_wallet_minor = principal_minor - shortfall;
    view.reversed = true;
    record_action_tx(
        conn,
        order_id,
        "reverse_external_refund",
        actor,
        input.amount_minor,
        shortfall,
        &input.evidence_reference,
        &input.reason_code,
        &journal.id,
        time,
    )?;
    // A manual reversal must not dismiss another dispute on the same order.
    if snapshot.gateway_kind == "perpay" {
        resolve_order_cases_tx(conn, order_id, actor, &input.reason_code, time)?;
    } else if let Some(case) = refund_case {
        crate::market_reconcile::resolve_case_tx(conn, &case, actor, &input.reason_code, time)?;
    }
    audit_tx(
        conn,
        actor,
        if view.refund_recorded || snapshot.gateway_kind == "perpay" {
            "topup_external_refund_reversed"
        } else {
            "topup_owner_refund_reversed"
        },
        "topup",
        order_id,
        Some(&input.reason_code),
        time,
    )?;
    view.reversed_minor += input.amount_minor;
    view.remaining_minor -= input.amount_minor;
    let remaining_credit = if view.remaining_minor == 0 {
        0
    } else {
        crate::market_wallet::topup_reversal_terms_tx(conn, order_id, view.remaining_minor)?.0
    };
    crate::market_notifications::enqueue_user_notification_tx(
        conn,
        "buyer",
        &snapshot.user_id,
        "topup_reversed",
        "topup",
        order_id,
        &format!("topup_reversed:{order_id}:{}", input.evidence_reference),
        serde_json::json!({
            "orderId": order_id,
            "channel": snapshot.gateway_kind,
            "reference": input.evidence_reference,
            "fromWalletMinor": view.from_wallet_minor,
            "remainingCreditMinor": remaining_credit,
            "status": "reversed",
        }),
        time,
    )?;
    Ok(view)
}

pub(super) async fn reverse_external_refund(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(order_id): Path<String>,
    Json(request): Json<ExternalRefundRequest>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = crate::market_finance_auth::write_owner_session(&state, &headers).await?;
    let input = &request.reversal;
    if !valid_reason_code(&input.reason_code) || !valid_reference(&input.evidence_reference) {
        return Err(AppError::BadRequest(
            "reason code and evidence reference are required".into(),
        ));
    }
    // Two open previews of one refund must not both post.
    if !input.dry_run
        && (request.expected_wallet_version.is_none() || request.expected_reversed_minor.is_none())
    {
        return Err(AppError::BadRequest("preview the reversal first".into()));
    }
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin top-up reversal"))?;
    crate::market_finance_auth::require_live_session_tx(&tx, &session, &now())?;
    let view = apply_reversal_tx(&tx, &order_id, &session.user_id, &request, &now())?;
    tx.commit().map_err(db_error("commit top-up reversal"))?;
    Ok((no_store(), Json(view)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> Connection {
        crate::test_support::database().unwrap()
    }

    pub(super) fn seed(conn: &Connection, status: &str) {
        seed_terms(conn, status, 500, 0);
    }

    fn seed_terms(conn: &Connection, status: &str, credit: i64, fee: i64) {
        conn.execute(
            "INSERT INTO market_payment_channels
             (id, gateway_kind, display_name, enabled, current_revision, created_at, updated_at)
             VALUES ('channel', 'dujiaopay', 'Gateway', 1, 1, '2026-10-01', '2026-10-01')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO market_payment_channel_revisions
             (channel_id, revision, merchant_id, merchant_fingerprint, api_key_id,
              api_secret_ciphertext, api_secret_nonce, webhook_secret_ciphertext,
              webhook_secret_nonce, key_version, verified_at, created_at)
             VALUES ('channel', 1, 'merchant', 'merchant-fingerprint', 'key',
                     'c', 'n', 'c', 'n', 1, '2026-10-01', '2026-10-01')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO market_topup_orders
             (id, user_id, channel_id, channel_revision, merchant_fingerprint,
              merchant_order_id, idempotency_key, request_fingerprint, amount_minor,
              status, created_at, updated_at, gateway_order_id, credit_amount_minor, platform_fee_minor)
             VALUES ('order', 'buyer', 'channel', 1, 'merchant-fingerprint',
                     'router-00000000000000000000000000000001', 'k', 'channel:500', ?2 + ?3,
                     ?1, '2026-10-01', 'v1', 'gateway-1', ?2, ?3)",
            params![status, credit, fee],
        )
        .unwrap();
    }

    pub(super) fn loaded() -> LoadedRevision {
        LoadedRevision {
            merchant_id: "merchant".into(),
            merchant_fingerprint: "merchant-fingerprint".into(),
            allowed_methods: Vec::new(),
            credentials: super::super::Credentials {
                key_id: "key".into(),
                api_secret: zeroize::Zeroizing::new("secret".into()),
                webhook_secret: None,
            },
        }
    }

    pub(super) fn claimed_gateway() -> GatewayOrder {
        GatewayOrder {
            order_id: "gateway-1".into(),
            merchant_order_id: "router-00000000000000000000000000000001".into(),
            status: "paid".into(),
            fiat_currency: "USD".into(),
            fiat_amount_minor: 500,
            paid_source: Some("merchant_claim".into()),
            chain: Some("tron".into()),
            token_id: Some("tron-usdt".into()),
            tx_id: Some("claimedtransfer01".into()),
            settled_amount: Some("5.0003".into()),
            confirmations: Some(0),
            paid_at: Some("2026-10-02T00:00:00Z".into()),
            checkout_url: None,
            expires_at: None,
            selection_deadline: None,
            pay_address: None,
            payable_amount: None,
            fx_rate: None,
        }
    }

    pub(super) fn credit_request(dry_run: bool) -> ManualCreditRequest {
        ManualCreditRequest {
            expected_updated_at: "v1".into(),
            tx_hash: "claimedtransfer01".into(),
            token_id: None,
            evidence_reference: "djp-claim-123".into(),
            reason_code: "merchant_claim_verified".into(),
            dry_run,
            expected_evidence: None,
            decision: None,
            refund_reference: None,
        }
    }

    #[test]
    fn manual_claim_credits_once_and_never_counts_as_chain_evidence() {
        let conn = memory();
        seed(&conn, "review_required");
        let preview = apply_manual_credit_tx(
            &conn,
            "order",
            "owner",
            &credit_request(true),
            &loaded(),
            &claimed_gateway(),
            "2026-10-03T00:00:00Z",
        )
        .unwrap();
        assert!(!preview.credited);
        assert_eq!(
            crate::market_wallet::wallet_snapshot_tx(&conn, "buyer")
                .unwrap()
                .posted_units,
            0
        );
        apply_manual_credit_tx(
            &conn,
            "order",
            "owner",
            &credit_request(false),
            &loaded(),
            &claimed_gateway(),
            "2026-10-03T00:00:00Z",
        )
        .unwrap();
        assert_eq!(
            crate::market_wallet::wallet_snapshot_tx(&conn, "buyer")
                .unwrap()
                .posted_units,
            500 * crate::market_common::MONEY_UNITS_PER_MINOR
        );
        let evidence: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM market_verified_topup_evidence",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(evidence, 0);
        assert_eq!(
            crate::market_reconcile::audit_finance_tx(&conn, "2026-10-03T00:00:00Z").unwrap(),
            0
        );
        // A second credit, or a chain gateway answer, is refused.
        assert!(
            apply_manual_credit_tx(
                &conn,
                "order",
                "owner",
                &credit_request(false),
                &loaded(),
                &claimed_gateway(),
                "2026-10-03T00:00:00Z",
            )
            .is_err()
        );
        // Manual money is valid financial evidence only while its receipt
        // still matches the fingerprint frozen into the sealed journal.
        conn.execute("UPDATE market_topup_receipts SET receipt_fingerprint = 'corrupt-receipt' WHERE order_id = 'order'", []).unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM market_completed_topup_evidence",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert!(
            crate::market_reconcile::audit_finance_tx(&conn, "2026-10-04T00:00:00Z").unwrap() > 0
        );
    }

    #[test]
    fn manual_credit_uses_frozen_principal_and_cumulative_reversals_restore_exact_fee() {
        let conn = memory();
        seed_terms(&conn, "review_required", 475, 25);
        let view = apply_manual_credit_tx(
            &conn,
            "order",
            "owner",
            &credit_request(false),
            &loaded(),
            &claimed_gateway(),
            "2026-10-03T00:00:00Z",
        )
        .unwrap();
        assert_eq!((view.credit_minor, view.fee_minor), (475, 25));
        // Changing the current fee has no effect on existing credit or reversal.
        conn.execute(
            "UPDATE market_wallet_policy SET maintenance_fee_bps = 10000",
            [],
        )
        .unwrap();
        let mut fee_total = 0;
        for (index, amount) in [1, 99, 400].into_iter().enumerate() {
            conn.execute("INSERT INTO market_finance_reconciliation_cases (id, code, object_kind, object_id, status, created_at)
                VALUES (?1, 'external_refund_recorded', 'topup', 'order', 'open', 't')", params![format!("partial-case-{index}")]).unwrap();
            let request = ReverseRequest {
                amount_minor: amount,
                evidence_reference: format!("partial-{index}"),
                reason_code: "gateway_refund".into(),
                dry_run: true,
                expected_shortfall_minor: None,
            };
            let preview = apply_reversal_tx(
                &conn,
                "order",
                "owner",
                &request.with_confirmation(false),
                "2026-10-04T00:00:00Z",
            )
            .unwrap();
            let commit = ReverseRequest {
                dry_run: false,
                expected_shortfall_minor: Some(preview.shortfall_minor),
                ..request
            };
            fee_total += apply_reversal_tx(
                &conn,
                "order",
                "owner",
                &commit.with_confirmation(false),
                "2026-10-04T00:00:00Z",
            )
            .unwrap()
            .fee_minor;
            assert!(
                apply_reversal_tx(
                    &conn,
                    "order",
                    "owner",
                    &commit.with_confirmation(false),
                    "2026-10-04T00:00:00Z"
                )
                .is_err()
            );
        }
        assert_eq!(fee_total, 25);
        assert_eq!(
            crate::market_wallet::wallet_snapshot_tx(&conn, "buyer")
                .unwrap()
                .posted_units,
            0
        );
        assert_eq!(conn.query_row("SELECT SUM(signed_units) FROM market_journal_postings WHERE account_kind = 'platform_fee_revenue'", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert!(crate::market_wallet::topup_reversal_terms_tx(&conn, "order", 1).is_err());
        crate::market_wallet::reconcile_wallet_tx(&conn, "buyer").unwrap();
    }

    #[test]
    fn external_refund_needs_confirmation_and_two_parts_restore_the_fee() {
        let c = memory();
        seed_terms(&c, "review_required", 475, 25);
        apply_manual_credit_tx(
            &c,
            "order",
            "owner",
            &credit_request(false),
            &loaded(),
            &claimed_gateway(),
            &now(),
        )
        .unwrap();
        let mut request: ExternalRefundRequest = serde_json::from_value(serde_json::json!({
            "amountMinor": 110, "evidenceReference": "refund-001", "reasonCode": "refunded", "dryRun": true
        })).unwrap();
        let apply = |r: &ExternalRefundRequest| apply_reversal_tx(&c, "order", "owner", r, &now());
        assert_eq!(
            apply(&request).err().unwrap().code(),
            Some("topup_refund_unconfirmed")
        );
        request.refund_confirmed = true;
        let preview = apply(&request).unwrap();
        assert_eq!(
            (
                preview.reversed_minor,
                preview.remaining_minor,
                preview.refund_recorded
            ),
            (0, 500, false)
        );
        assert_eq!((preview.from_wallet_minor, preview.fee_minor), (104, 6));
        request.reversal.dry_run = false;
        request.reversal.expected_shortfall_minor = Some(0);
        request.expected_wallet_version = Some(preview.wallet_version + 1);
        assert_eq!(
            apply(&request).err().unwrap().code(),
            Some("MARKET_TOPUP_PREVIEW_CHANGED")
        );
        request.expected_wallet_version = Some(preview.wallet_version);
        apply(&request).unwrap();
        assert!(apply(&request).is_err());
        let order = super::super::read_topup(&c, "order", "buyer").unwrap();
        assert_eq!(
            (order.reversed_minor, order.reversed_credit_minor),
            (110, 104)
        );
        request.reversal.amount_minor = 390;
        request.reversal.evidence_reference = "refund-002".into();
        request.expected_wallet_version = None;
        request.expected_reversed_minor = Some(110);
        let second = apply(&request).unwrap();
        assert_eq!(preview.fee_minor + second.fee_minor, 25);
        assert_eq!(
            crate::market_wallet::wallet_snapshot_tx(&c, "buyer")
                .unwrap()
                .posted_units,
            0
        );
        request.reversal.amount_minor = 1;
        request.reversal.evidence_reference = "refund-003".into();
        assert!(apply(&request).is_err());
        assert_eq!(
            crate::market_reconcile::audit_finance_tx(&c, &now()).unwrap(),
            0
        );
    }

    #[test]
    fn concurrent_partial_refund_submissions_post_once() {
        let dir = crate::test_support::TestDirectory::new().unwrap();
        let path = dir.path().join("refund.sqlite");
        let c = crate::test_support::database_at(&path).unwrap();
        seed(&c, "review_required");
        apply_manual_credit_tx(
            &c,
            "order",
            "owner",
            &credit_request(false),
            &loaded(),
            &claimed_gateway(),
            &now(),
        )
        .unwrap();
        let barrier = std::sync::Barrier::new(2);
        let request = ReverseRequest {
            amount_minor: 100,
            evidence_reference: "refund-race".into(),
            reason_code: "refunded".into(),
            dry_run: false,
            expected_shortfall_minor: Some(0),
        };
        std::thread::scope(|scope| {
            let submit = || {
                let db = Connection::open(&path).unwrap();
                db.pragma_update(None, "busy_timeout", 5000_i64).unwrap();
                barrier.wait();
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .unwrap();
                let result = apply_reversal_tx(
                    &tx,
                    "order",
                    "owner",
                    &request.with_confirmation(true),
                    &now(),
                );
                if result.is_ok() {
                    tx.commit().unwrap();
                }
                result.is_ok()
            };
            let a = scope.spawn(submit);
            let b = scope.spawn(submit);
            assert_ne!(a.join().unwrap(), b.join().unwrap());
        });
        assert_eq!(
            super::super::read_topup(&c, "order", "buyer")
                .unwrap()
                .reversed_credit_minor,
            100
        );
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind='topup_reversed'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn chain_paid_orders_cannot_use_the_manual_path() {
        let conn = memory();
        seed(&conn, "review_required");
        let mut gateway = claimed_gateway();
        gateway.paid_source = Some("chain".into());
        assert!(
            apply_manual_credit_tx(
                &conn,
                "order",
                "owner",
                &credit_request(false),
                &loaded(),
                &gateway,
                "2026-10-03T00:00:00Z",
            )
            .is_err()
        );
    }

    #[test]
    fn reversal_takes_the_available_balance_and_books_the_rest_as_owner_loss() {
        let conn = memory();
        seed(&conn, "credited");
        crate::market_wallet::credit_verified_topup_tx(
            &conn,
            "buyer",
            "order",
            500,
            "receipt",
            "2026-10-01T00:00:00Z",
        )
        .unwrap();
        let request = ReverseRequest {
            amount_minor: 500,
            evidence_reference: "djp-refund-1".into(),
            reason_code: "gateway_refund".into(),
            dry_run: false,
            expected_shortfall_minor: Some(300),
        };
        // No recorded gateway refund: refused.
        assert!(
            apply_reversal_tx(
                &conn,
                "order",
                "owner",
                &request.with_confirmation(false),
                "2026-10-04T00:00:00Z"
            )
            .is_err()
        );
        conn.execute(
            "INSERT INTO market_finance_reconciliation_cases
             (id, code, object_kind, object_id, status, created_at)
             VALUES ('refund-case', 'external_refund_recorded', 'topup', 'order', 'open', 't')",
            [],
        )
        .unwrap();
        // The buyer already spent $3 of the $5.
        crate::market_wallet::reserve_wallet_tx(
            &conn,
            "buyer",
            "test",
            "spent",
            "test",
            300 * crate::market_common::MONEY_UNITS_PER_MINOR,
            None,
            "2026-10-02T00:00:00Z",
        )
        .unwrap();
        // A commit that does not repeat the reviewed shortfall is refused.
        let stale = ReverseRequest {
            expected_shortfall_minor: Some(0),
            ..request.clone()
        };
        assert!(matches!(
            apply_reversal_tx(
                &conn,
                "order",
                "owner",
                &stale.with_confirmation(false),
                "2026-10-04T00:00:00Z"
            ),
            Err(AppError::Conflict(_))
        ));
        let view = apply_reversal_tx(
            &conn,
            "order",
            "owner",
            &request.with_confirmation(false),
            "2026-10-04T00:00:00Z",
        )
        .unwrap();
        assert_eq!((view.from_wallet_minor, view.shortfall_minor), (200, 300));
        let order = super::super::read_topup(&conn, "order", "buyer").unwrap();
        assert_eq!(
            (order.reversed_minor, order.reversed_credit_minor),
            (500, 200)
        );
        let payload: String = conn.query_row("SELECT payload_json FROM market_notification_outbox WHERE event_kind='topup_reversed' AND mandatory=1", [], |r| r.get(0)).unwrap();
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(payload["fromWalletMinor"], 200);
        assert_eq!(payload["remainingCreditMinor"], 0);
        assert_eq!(payload["reference"], "djp-refund-1");
        assert!(payload.get("shortfallMinor").is_none());
        assert_eq!(conn.query_row("SELECT SUM(signed_units) FROM market_journal_postings WHERE account_kind='owner_loss'", [], |r| r.get::<_, i64>(0)).unwrap(), 300 * crate::market_common::MONEY_UNITS_PER_MINOR);
        let wallet = crate::market_wallet::wallet_snapshot_tx(&conn, "buyer").unwrap();
        assert_eq!(wallet.available_units, 0);
        crate::market_wallet::reconcile_wallet_tx(&conn, "buyer").unwrap();
        let open: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM market_finance_reconciliation_cases WHERE status = 'open'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(open, 0);
        assert!(
            apply_reversal_tx(
                &conn,
                "order",
                "owner",
                &request.with_confirmation(false),
                "2026-10-04T00:00:00Z"
            )
            .is_err()
        );
    }
}
