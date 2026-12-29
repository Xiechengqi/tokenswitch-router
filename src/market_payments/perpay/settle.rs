//! Apply one authenticated observation under the same immediate transaction as
//! receipts, wallet postings and notifications. Never trust browser redirects.
use super::*;

pub(super) fn pause(c: &Connection, cl: &Client, reason: &str) -> Result<(), AppError> {
    let n = c
        .execute(
            "UPDATE market_payment_channels SET rollout_state='off',updated_at=?3,version=version+1
        WHERE id=?1 AND current_revision=?2 AND rollout_state!='off'",
            params![cl.channel, cl.revision, now()],
        )
        .map_err(db_error("stop PerPay sales"))?;
    if n > 0 {
        audit_tx(
            c,
            "system",
            "perpay_paused",
            "payment_channel",
            &cl.channel,
            Some(reason),
            &now(),
        )?;
        enqueue_owner_signal_tx(
            c,
            "topup_reconcile_failing",
            "payment_channel",
            &cl.channel,
            json!({"summary":format!("Alipay paused: {reason}")}),
            &now(),
        )?;
    }
    Ok(())
}
/// Money arrived for an order that was already closed as unpaid.
const LATE_PAYMENT: &str = "topup_perpay_unexpected_order";

pub(super) fn hold(c: &Connection, o: &Local, reason: &str) -> Result<(), AppError> {
    if o.review.as_deref() == Some(reason)
        || o.refunded
        || (o.status == "cancelled"
            && o.resolved > 0
            && !(o.disputed && reason == "perpay_disputed")
            && reason != LATE_PAYMENT)
        || (o.resolved > 0
            && o.credited()
            && !matches!(
                reason,
                "perpay_disputed" | "perpay_external_refund" | "perpay_refund_or_amount_conflict"
            ))
    {
        return Ok(());
    }
    let time = now();
    c.execute(
        "UPDATE market_perpay_orders SET review_reason=?2 WHERE order_id=?1",
        params![o.id, reason],
    )
    .map_err(db_error("hold PerPay payment"))?;
    hold_topup_verification_failure_tx(c, o.target(), reason, &time)?;
    if !o.credited() {
        notify_topup_tx(c, &o.id, "topup_review_required", &time)?;
    }
    enqueue_owner_signal_tx(
        c,
        "topup_reconcile_failing",
        "topup",
        o.target(),
        json!({"summary":format!("PerPay {} requires review ({reason})",o.number)}),
        &time,
    )?;
    Ok(())
}

fn identity(o: &Local, cl: &Client, v: &Order) -> Result<bool, AppError> {
    let req: Value = serde_json::from_str(&o.body).map_err(|_| conflict())?;
    Ok(o.merchant == cl.merchant
        && o.channel == cl.channel
        && o.number == v.merchant_order_no
        && Uuid::parse_str(&v.order_id).is_ok_and(|id| id.to_string() == v.order_id)
        && o.gateway.as_ref().is_none_or(|g| g == &v.order_id)
        && req["idempotency_key"] == format!("topup-{}", o.id)
        && req["merchant_order_no"] == o.number
        && req[client::AMOUNT_FIELD] == o.fen
        && req["notify_url"] == v.notification.notify_url
        && req["return_url"] == v.return_url
        && v.version > 0
        && v.currency == "CNY"
        && v.requested_amount_cents == o.fen)
}

fn bind(c: &Connection, o: &Local, v: &Order) -> Result<(), AppError> {
    c.execute("UPDATE market_topup_orders SET gateway_order_id=?2,gateway_expires_at=?3,payable_amount=?4,
        create_last_error_code=NULL,local_close_reason=NULL WHERE id=?1 AND (gateway_order_id IS NULL OR gateway_order_id=?2)",
        params![o.id,v.order_id,v.checkout.expires_at,v.payable_amount_cents.to_string()]).map_err(db_error("bind PerPay order"))?;
    Ok(())
}
fn observe(c: &Connection, o: &Local, v: &Order, hash: &str) -> Result<(), AppError> {
    let time = now();
    c.execute("UPDATE market_perpay_orders SET payable_fen=?2,received_fen=?3,checkout_status=?4,payment_status=?5,basis=?6,
        refund_status=?7,verified_version=?8,snapshot_hash=?9,checked_at=?10 WHERE order_id=?1",params![o.id,v.payable_amount_cents,v.received_amount_cents,v.checkout.status,v.payment.status,v.payment.basis,v.refund.status,v.version,hash,time]).map_err(db_error("record PerPay lookup"))?;
    c.execute("INSERT INTO market_topup_gateway_observations(id,order_id,source,gateway_status,evidence_flags_json,evidence_sha256,first_observed_at,last_observed_at)
        VALUES(?1,?2,'reconcile',?3,?4,?5,?6,?6) ON CONFLICT(order_id,source,gateway_status,evidence_sha256)
        DO UPDATE SET last_observed_at=excluded.last_observed_at,observation_count=observation_count+1",
        params![Uuid::new_v4().to_string(),o.id,v.payment.status,json!([v.checkout.status,v.payment.basis]).to_string(),hash,time]).map_err(db_error("save PerPay observation"))?;
    if v.version >= o.notified {
        c.execute("UPDATE market_topup_events SET status='processed',processed_by='reconcile',processed_at=?2 WHERE order_id=?1 AND status='pending'",params![o.id,time]).map_err(db_error("complete PerPay events"))?;
    }
    Ok(())
}

// Only replace the buyer's other payment entry once a new one exists.
// rowid orders locally committed intents even if their responses race.
fn activate(c: &Connection, o: &Local) -> Result<(), AppError> {
    if !matches!(o.status.as_str(), "creating" | "create_unknown") {
        return Ok(());
    }
    let newer:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM market_topup_orders n WHERE user_id=?1 AND n.rowid>(SELECT rowid FROM market_topup_orders WHERE id=?2)
        AND n.local_close_reason IS NULL AND n.status NOT IN ('creating','create_unknown'))",params![o.user,o.id],|r|r.get(0)).map_err(db_error("check latest top-up"))?;
    let time = now();
    if newer || o.stopped {
        c.execute("UPDATE market_topup_orders SET buyer_abandoned_at=COALESCE(buyer_abandoned_at,?2) WHERE id=?1",params![o.id,time]).map_err(db_error("stop superseded PerPay order"))?;
    } else {
        supersede_except_tx(c, &o.user, &time, Some(&o.id))?;
    }
    c.execute(
        "UPDATE market_topup_orders SET status='pending',updated_at=?2 WHERE id=?1",
        params![o.id, time],
    )
    .map_err(db_error("activate PerPay checkout"))?;
    Ok(())
}
pub(super) fn apply(
    c: &Connection,
    o: &Local,
    cl: &Client,
    v: &Order,
    lookup: bool,
) -> Result<bool, AppError> {
    if !identity(o, cl, v)? {
        hold(c, o, "perpay_identity_mismatch")?;
        pause(c, cl, "perpay_identity_mismatch")?;
        return Ok(false);
    }
    if v.version < o.verified.max(o.notified) {
        return Ok(false);
    }
    let event_conflict:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM market_perpay_deliveries WHERE order_id=?1 AND outcome='accepted'
      AND (gateway_id!=?2 OR (order_version=?3 AND (event_type!=?4 OR payment_basis IS NOT ?5 OR received_fen IS NOT ?6))))",
      params![o.id,v.order_id,v.version,format!("PAYMENT_{}",v.payment.status),v.payment.basis,v.received_amount_cents],|r|r.get(0)).map_err(db_error("match signed PerPay assertions"))?;
    if event_conflict {
        hold(c, o, "perpay_event_conflict")?;
        return Ok(false);
    }
    let hash = sha(serde_json::to_vec(v).map_err(|_| conflict())?);
    if o.verified == v.version && o.snapshot.as_deref() != Some(&hash) {
        hold(c, o, "perpay_version_conflict")?;
        return Ok(false);
    }
    if o.expires
        .as_ref()
        .is_some_and(|s| s != &v.checkout.expires_at)
        || chrono::DateTime::parse_from_rfc3339(&v.checkout.expires_at).is_err()
        || !matches!(v.checkout.status.as_str(), "OPEN" | "CLOSED" | "EXPIRED")
    {
        hold(c, o, "perpay_checkout_conflict")?;
        return Ok(false);
    }
    if o.gateway.is_none() {
        let collision:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM market_topup_orders WHERE merchant_fingerprint=?1 AND gateway_order_id=?2 AND id!=?3)",params![o.merchant,v.order_id,o.id],|r|r.get(0)).map_err(db_error("verify PerPay gateway binding"))?;
        if collision {
            hold(c, o, "perpay_identity_mismatch")?;
            pause(c, cl, "perpay_identity_mismatch")?;
            return Ok(false);
        }
    }
    bind(c, o, v)?;
    if lookup {
        observe(c, o, v, &hash)?;
    }
    // Preserve the remote history after a decision. Only a new withdrawal,
    // refund, reconfirmation or late payment can reopen the review.
    if o.refunded || o.resolved >= v.version {
        return Ok(false);
    }
    if o.resolved > 0 && is_final_topup_status(&o.status) {
        if lookup {
            if (o.disputed && v.payment.status == "CONFIRMED")
                || (o.credited() && !o.disputed && v.payment.status == "DISPUTED")
            {
                hold(c, o, "perpay_disputed")?;
            } else if !o.credited() && v.payment.status == "CONFIRMED" {
                hold(c, o, LATE_PAYMENT)?;
            } else if o.credited() && !o.refund_seen && v.refund.status != "NONE" {
                hold(c, o, "perpay_refund_or_amount_conflict")?;
            }
        }
        return Ok(false);
    }
    if o.never_created {
        // A late receipt contradicts a definitive rejection. Keep the actual
        // remote binding, but require an Owner to reconcile the unexpected payment.
        hold(c, o, LATE_PAYMENT)?;
        return Ok(false);
    }
    if v.payable_amount_cents != o.fen {
        hold(c, o, "perpay_price_mismatch")?;
        pause(c, cl, "perpay_price_mismatch")?;
        return Ok(true);
    }
    if v.received_amount_cents != v.payment.received_amount_cents || v.refund.status != "NONE" {
        hold(c, o, "perpay_refund_or_amount_conflict")?;
        return Ok(false);
    }
    if v.payment.status == "UNPAID"
        && v.payment.basis == "NONE"
        && v.received_amount_cents.is_none()
    {
        if o.status == "credited" || o.notified > 0 {
            hold(c, o, "perpay_payment_conflict")?;
            return Ok(false);
        }
        if o.review.is_some() {
            return Ok(false);
        }
        if v.checkout.status == "OPEN" {
            if !client::valid_checkout(&cl.origin, &v.checkout.checkout_url) {
                hold(c, o, "perpay_invalid_checkout")?;
                pause(c, cl, "perpay_invalid_checkout")?;
                return Ok(false);
            }
            activate(c, o)?;
        } else if !is_final_topup_status(&o.status) {
            let terminal = if v.checkout.status == "EXPIRED" {
                "expired"
            } else {
                "cancelled"
            };
            c.execute(
                "UPDATE market_topup_orders SET status=?2,updated_at=?3 WHERE id=?1",
                params![o.id, terminal, now()],
            )
            .map_err(db_error("close PerPay checkout"))?;
            notify_topup_tx(c, &o.id, "topup_closed_unpaid", &now())?;
        }
        if !lookup {
            c.execute("UPDATE market_perpay_orders SET checkout_status=?2,payment_status='UNPAID',payable_fen=?3 WHERE order_id=?1 AND verified_version=0",params![o.id,v.checkout.status,v.payable_amount_cents]).map_err(db_error("store PerPay checkout"))?;
        }
        return Ok(true);
    }
    if !lookup {
        return Ok(false);
    }

    if v.payment.status == "DISPUTED" {
        hold(c, o, "perpay_disputed")?;
        return Ok(true);
    }
    if v.payment.status != "CONFIRMED"
        || v.received_amount_cents.is_none_or(|n| n <= 0)
        || !matches!(v.payment.basis.as_str(), "INFERRED" | "MANUAL")
    {
        hold(c, o, "perpay_unknown_payment")?;
        return Ok(false);
    }
    if o.disputed {
        // A new confirmation following a withdrawal always needs a human
        // check, even if the new amount and basis match the first receipt.
        hold(c, o, "perpay_disputed")?;
        return Ok(true);
    }
    if o.status == "credited" {
        let matches_receipt:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM market_perpay_receipts WHERE order_id=?1 AND basis=?2 AND received_fen=?3)",params![o.id,v.payment.basis,v.received_amount_cents],|r|r.get(0)).map_err(db_error("verify credited PerPay terms"))?;
        if !matches_receipt {
            hold(c, o, "perpay_reassigned")?;
        }
        return Ok(true);
    }
    if v.payment.basis == "INFERRED" && v.received_amount_cents != Some(o.fen) {
        hold(c, o, "perpay_payment_conflict")?;
        return Ok(false);
    }
    if v.payment.basis == "MANUAL" {
        hold(c, o, "perpay_manual")?;
        return Ok(true);
    }
    if o.review.is_none() && !topup_has_manual_hold_tx(c, &o.id)? {
        if admin::credit_paused(c, &o.channel)? {
            hold(c, o, "topup_perpay_paused")?;
        } else {
            credit(c, o, v, None)?;
        }
    }
    Ok(true)
}

pub(super) struct Approval<'a> {
    pub actor: &'a str,
    pub evidence: &'a str,
    pub reason: &'a str,
}

pub(super) fn credit_block(
    c: &Connection,
    o: &Local,
    v: &Order,
    gross: i64,
    time: &str,
    preview: bool,
) -> Result<Option<&'static str>, AppError> {
    if o.credited() || o.refunded || c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_perpay_receipts WHERE merchant_fingerprint=?1 AND gateway_id=?2)
            OR EXISTS(SELECT 1 FROM market_topup_receipts WHERE chain='perpay' AND tx_id=?2)",
        params![o.merchant,v.order_id], |r|r.get::<_,bool>(0),
    ).map_err(db_error("check PerPay receipt reuse"))? {
        return Err(conflict());
    }
    if let Err(e) = crate::market_reconcile::ensure_finance_scopes_safe_tx(
        c,
        &[crate::market_reconcile::FinanceScope::User(&o.user)],
    ) {
        return if preview && crate::market_reconcile::is_finance_hold(&e) {
            Ok(Some("frozen"))
        } else {
            Err(e)
        };
    }
    if let Some(why) =
        crate::market_risk::assess_settlement_tx(c, &o.id, &o.channel, gross, time, !preview)?
    {
        if !preview {
            hold(c, o, why)?;
        }
        return Ok(Some("risk"));
    }
    Ok(None)
}

pub(super) fn credit(
    c: &Connection,
    o: &Local,
    v: &Order,
    approval: Option<Approval<'_>>,
) -> Result<bool, AppError> {
    if o.status == "credited"
        || (approval.is_none()
            && (v.payment.basis != "INFERRED"
                || v.received_amount_cents != Some(o.fen)
                || o.review.is_some()))
        || v.requested_amount_cents != o.fen
        || v.payable_amount_cents != o.fen
        || v.payment.status != "CONFIRMED"
        || v.refund.status != "NONE"
        || v.received_amount_cents.is_none_or(|n| n < o.fen)
        || v.received_amount_cents != v.payment.received_amount_cents
        || o.notified > v.version
        || o.verified > v.version
    {
        return Err(conflict());
    }
    let time = now();
    if credit_block(c, o, v, o.minor, &time, false)?.is_some() {
        return Ok(false);
    }
    let fp = sha(json!([
        "perpay:v1",
        o.merchant,
        v.order_id,
        o.number,
        o.fen,
        v.received_amount_cents,
        v.version,
        v.payment.basis
    ])
    .to_string());
    c.execute("INSERT INTO market_perpay_receipts(order_id,merchant_fingerprint,gateway_id,cny_fen,received_fen,basis,manual,order_version,receipt_fingerprint,observed_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![o.id,o.merchant,v.order_id,o.fen,v.received_amount_cents,v.payment.basis,approval.is_some(),v.version,fp,time]).map_err(db_error("save PerPay receipt"))?;
    let journal = if let Some(a) = approval {
        let j =
            crate::market_wallet::credit_manual_topup_tx(c, &o.user, &o.id, o.minor, &fp, &time)?;
        owner_actions::record_action_tx(
            c,
            &o.id,
            "credit_manual_claim",
            a.actor,
            o.minor,
            0,
            a.evidence,
            a.reason,
            &j.id,
            &time,
        )?;
        j
    } else {
        credit_verified_topup_tx(c, &o.user, &o.id, o.minor, &fp, &time)?
    };
    if !journal.inserted
        || c.execute(
            "UPDATE market_topup_orders SET status='credited',credited_journal_id=?2,updated_at=?3
        WHERE id=?1 AND credited_journal_id IS NULL AND status!='credited' AND gateway_order_id=?4",
            params![o.id, journal.id, time, v.order_id],
        )
        .map_err(db_error("credit PerPay order"))?
            != 1
    {
        return Err(conflict());
    }
    require_evidence(c, &o.id)?;
    finish_buyer_recheck_tx(c, &o.id, Some("credited"))?;
    notify_topup_tx(c, &o.id, "topup_credited", &time)?;
    Ok(true)
}

pub(super) fn require_evidence(c: &Connection, id: &str) -> Result<(), AppError> {
    let proven: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM market_completed_topup_evidence WHERE id=?1)",
            params![id],
            |r| r.get(0),
        )
        .map_err(db_error("check PerPay evidence"))?;
    if !proven {
        return Err(conflict());
    }
    Ok(())
}
