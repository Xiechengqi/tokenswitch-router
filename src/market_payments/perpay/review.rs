//! A manual PerPay match (even exact) can be a reassignment. Require a
//! reviewed reference and bind the decision to the latest remote facts.
use super::*;

#[derive(Deserialize)]
pub(super) struct Filter {
    pub order: Option<String>,
    pub before: Option<i64>,
}
pub(super) fn list(c: &Connection, q: &Filter) -> Result<Value, AppError> {
    let mut stmt=c.prepare("SELECT t.id,t.merchant_order_id,t.gateway_order_id,t.status,t.amount_minor,t.credit_amount_minor,q.cny_fen,
      p.payable_fen,p.received_fen,p.basis,p.payment_status,p.review_reason,p.verified_version,p.checked_at,t.created_at,t.rowid,
      t.credited_journal_id,t.create_last_error_code,q.rate_micros,
      COALESCE((SELECT SUM(a.amount_minor) FROM market_topup_owner_actions a WHERE a.order_id=t.id AND a.action='reverse_external_refund'),0),
      (SELECT event_id FROM market_perpay_deliveries d WHERE d.order_id=t.id ORDER BY d.received_at DESC LIMIT 1),
      (SELECT related_order_id FROM market_perpay_decisions d WHERE d.order_id=t.id AND related_order_id IS NOT NULL LIMIT 1),
      p.failures,t.user_id,r.evidence,r.amount_minor,COALESCE((w.posted_units-w.held_units)/86400,0),
      p.checkout_status,p.refund_status,p.notified_version,
      (SELECT d.actor FROM market_perpay_decisions d WHERE d.order_id=t.id ORDER BY d.rowid DESC LIMIT 1),
      (SELECT d.reason FROM market_perpay_decisions d WHERE d.order_id=t.id ORDER BY d.rowid DESC LIMIT 1),
      t.payment_report_reference,t.payment_reported_at,t.payment_report_count,t.payment_report_result,NULL
      FROM market_topup_orders t JOIN market_perpay_quotes q ON q.quote_id=t.quote_id JOIN market_perpay_orders p ON p.order_id=t.id
      LEFT JOIN market_perpay_pending_refunds r ON r.order_id=t.id
      LEFT JOIN market_wallet_accounts w ON w.user_id=t.user_id AND w.asset_code='USD'
      WHERE (?1 IS NULL OR t.id=?1 OR t.merchant_order_id=?1 OR t.gateway_order_id=?1 OR (?1='review' AND (p.review_reason IS NOT NULL OR (t.payment_reported_at IS NOT NULL AND t.payment_report_ended_at IS NULL))))
      AND (?2 IS NULL OR t.rowid<?2) ORDER BY t.rowid DESC LIMIT 40").map_err(db_error("prepare PerPay finance"))?;
    let rows=stmt.query_map(params![q.order,q.before],|r|Ok(json!({
        "id":r.get::<_,String>(0)?,"merchantNo":r.get::<_,String>(1)?,"gatewayId":r.get::<_,Option<String>>(2)?,
        "status":r.get::<_,String>(3)?,"payMinor":r.get::<_,i64>(4)?,"creditMinor":r.get::<_,i64>(5)?,
        "cnyFen":r.get::<_,i64>(6)?,"payableFen":r.get::<_,Option<i64>>(7)?,"receivedFen":r.get::<_,Option<i64>>(8)?,
        "basis":r.get::<_,Option<String>>(9)?,"payment":r.get::<_,Option<String>>(10)?,"review":r.get::<_,Option<String>>(11)?,
        "version":r.get::<_,i64>(12)?,"checkedAt":r.get::<_,Option<String>>(13)?,"createdAt":r.get::<_,String>(14)?,
        "cursor":r.get::<_,i64>(15)?,"journalId":r.get::<_,Option<String>>(16)?,"error":r.get::<_,Option<String>>(17)?,
        "rateMicros":r.get::<_,i64>(18)?,"reversedMinor":r.get::<_,i64>(19)?,"eventId":r.get::<_,Option<String>>(20)?,
        "relatedOrderId":r.get::<_,Option<String>>(21)?,"failures":r.get::<_,i64>(22)?,"userId":r.get::<_,String>(23)?,
        "refundRef":r.get::<_,Option<String>>(24)?,"refundMinor":r.get::<_,Option<i64>>(25)?,"availableMinor":r.get::<_,i64>(26)?,
        "checkout":r.get::<_,Option<String>>(27)?,"refund":r.get::<_,Option<String>>(28)?,"notifiedVersion":r.get::<_,i64>(29)?,
        "lastActor":r.get::<_,Option<String>>(30)?,"lastReason":r.get::<_,Option<String>>(31)?,
        "paymentReport":payment_report::read(r,32)?
    }))).map_err(db_error("read PerPay finance"))?.collect::<Result<Vec<_>,_>>().map_err(db_error("list PerPay finance"))?;
    Ok(Value::Array(rows))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Decision {
    action: String,
    expected_version: i64,
    expected_received_fen: Option<i64>,
    evidence: Option<String>,
    reason: Option<String>,
    related_order_id: Option<String>,
    unassigned_confirmed: Option<bool>,
    amount_minor: Option<i64>,
    expected_shortfall_minor: Option<i64>,
    dry_run: bool,
}

pub(super) async fn decision(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Decision>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let actor = crate::market_finance_auth::write_owner_session(&state, &headers).await?;
    let (o, cl) = {
        let c = state.store.conn.lock().await;
        orders::bound(&c, &state.market_payments, &id)?
    };
    if input.action == "check" {
        let c = state.store.conn.lock().await;
        crate::market_finance_auth::require_live_session_tx(&c, &actor, &now())?;
        wake_tx(&c, &id)?;
        return Ok((no_store(), Json(json!({"queued":true}))));
    }
    let order = cl.lookup(&o).await.map_err(|_| unavailable())?;
    let c = state.store.conn.lock().await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin PerPay review"))?;
    crate::market_finance_auth::require_live_session_tx(&tx, &actor, &now())?;
    let result = decide(&tx, &actor.user_id, &load(&tx, &id)?, &input, &order)?;
    tx.commit().map_err(db_error("commit PerPay decision"))?;
    Ok((no_store(), Json(result)))
}

pub(super) fn decide(
    c: &Connection,
    actor: &str,
    o: &Local,
    d: &Decision,
    v: &Order,
) -> Result<Value, AppError> {
    let id = &o.id;
    if o.snapshot != Some(sha(serde_json::to_vec(v).map_err(|_| conflict())?))
        || o.verified != d.expected_version
        || v.version != o.verified
        || o.notified > v.version
        || v.received_amount_cents != d.expected_received_fen
        || o.gateway.as_ref() != Some(&v.order_id)
    {
        return Err(conflict());
    }
    let evidence = d
        .evidence
        .as_deref()
        .filter(|s| owner_actions::valid_reference(s))
        .ok_or_else(|| {
            AppError::BadRequest("a verified payment or refund reference is required".into())
        })?;
    let reason = d
        .reason
        .as_deref()
        .filter(|s| valid_reason_code(s))
        .ok_or_else(|| AppError::BadRequest("a reason code is required".into()))?;
    let time = now();
    // Native v1 does not expose a stable bank transaction id. Require an
    // explicit check of the original ledger, even for an exact manual payment.
    if d.action == "credit" && d.related_order_id.is_none() && d.unassigned_confirmed != Some(true)
    {
        return Err(conflict());
    }
    if let Some(other) = &d.related_order_id {
        if d.action != "credit" || d.unassigned_confirmed == Some(true) {
            return Err(conflict());
        }
        let prior = load(c, other)?;
        let reversed:i64=c.query_row("SELECT COALESCE(SUM(amount_minor),0) FROM market_topup_owner_actions WHERE order_id=?1 AND action='reverse_external_refund'",params![other],|r|r.get(0)).map_err(db_error("verify previous PerPay credit"))?;
        let withdrawn:bool=c.query_row("SELECT payment_status='DISPUTED' AND verified_version>0 AND resolved_version>=verified_version FROM market_perpay_orders WHERE order_id=?1",params![other],|r|r.get::<_,Option<bool>>(0)).map_err(db_error("confirm reassigned PerPay withdrawal"))?.unwrap_or(false);
        if !withdrawn
            || other == id
            || prior.merchant != o.merchant
            || prior.review.is_some()
            || prior.notified > prior.verified
            || (prior.status == "credited" && reversed != prior.minor)
            || !is_final_topup_status(&prior.status)
        {
            return Err(conflict());
        }
    }
    let pending: Option<(String, i64)> = c
        .query_row(
            "SELECT evidence,amount_minor FROM market_perpay_pending_refunds WHERE order_id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_error("check PerPay refund registration"))?;
    if let Some((reference, amount)) = &pending
        && (d.action != "reverse" || reference != evidence || d.amount_minor != Some(*amount))
    {
        return Err(conflict());
    }
    if d.action != "reverse" && d.action != "refund" && d.amount_minor.is_some() {
        return Err(conflict());
    }
    let preview = match d.action.as_str() {
        "credit"
            if o.status == "review_required"
                && v.payment.status == "CONFIRMED"
                && (o.review.as_deref() == Some("perpay_manual")
                    || o.review.as_deref() == Some("perpay_disputed")
                    || o.review.as_deref().is_some_and(|s| s.starts_with("topup_"))) =>
        {
            if !matches!(v.payment.basis.as_str(), "MANUAL" | "INFERRED")
                || (v.payment.basis == "INFERRED" && v.received_amount_cents != Some(o.fen))
                || v.refund.status != "NONE"
                || v.payable_amount_cents != o.fen
                || v.payment.received_amount_cents != v.received_amount_cents
            {
                return Err(conflict());
            }
            if !d.dry_run
                && !settle::credit(
                    c,
                    o,
                    v,
                    Some(settle::Approval {
                        actor,
                        evidence,
                        reason,
                    }),
                )?
            {
                return Ok(json!({"blocked":true}));
            }
            json!({"payMinor":o.minor,"receivedFen":v.received_amount_cents})
        }
        "refund" if o.status == "credited" => {
            let amount = d
                .amount_minor
                .filter(|a| *a > 0 && *a <= o.minor)
                .ok_or_else(conflict)?;
            crate::market_wallet::topup_reversal_terms_tx(c, id, amount)?;
            if !d.dry_run {
                open_reconciliation_case_tx(c, "external_refund_recorded", "topup", id, &time)?;
                settle::hold(c, o, "perpay_external_refund")?;
            }
            json!({"walletChange":0,"amountMinor":amount})
        }
        "reverse"
            if o.status == "credited" && (pending.is_some() || v.payment.status == "DISPUTED") =>
        {
            let req = owner_actions::ReverseRequest {
                amount_minor: d.amount_minor.ok_or_else(conflict)?,
                evidence_reference: evidence.into(),
                reason_code: reason.into(),
                dry_run: d.dry_run,
                expected_shortfall_minor: d.expected_shortfall_minor,
            };
            json!(owner_actions::perpay_reversal_tx(
                c, id, actor, &req, &time
            )?)
        }
        "resolve"
            if o.review.is_some()
                && (o.status == "credited"
                    || (v.payment.status == "UNPAID"
                        && v.checkout.status != "OPEN"
                        && o.notified == 0)
                    || v.payment.status == "DISPUTED") =>
        {
            if !d.dry_run && o.status != "credited" {
                c.execute(
                    "UPDATE market_topup_orders SET status='cancelled',updated_at=?2 WHERE id=?1",
                    params![id, time],
                )
                .map_err(db_error("close reviewed PerPay order"))?;
            }
            json!({"walletChange":0})
        }
        _ => return Err(conflict()),
    };
    if d.dry_run {
        return Ok(preview);
    }
    c.execute("INSERT INTO market_perpay_decisions(order_id,action,order_version,actor,evidence,reason,related_order_id,created_at,amount_minor)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![id,d.action,v.version,actor,evidence,reason,d.related_order_id,time,d.amount_minor]).map_err(|_|conflict())?;
    if d.action == "refund" {
        audit_tx(
            c,
            actor,
            "perpay_refund_recorded",
            "topup",
            id,
            Some(reason),
            &time,
        )?;
        return Ok(preview);
    }
    c.execute(
        "UPDATE market_perpay_orders SET review_reason=NULL,resolved_version=?2 WHERE order_id=?1",
        params![id, v.version],
    )
    .map_err(db_error("resolve PerPay review"))?;
    owner_actions::resolve_order_cases_tx(c, id, actor, reason, &time)?;
    if d.action == "reverse" && v.payment.status == "DISPUTED" {
        let reversed: i64 = c
            .query_row(
                "SELECT COALESCE(SUM(amount_minor),0) FROM market_topup_owner_actions
             WHERE order_id=?1 AND action='reverse_external_refund'",
                params![id],
                |r| r.get(0),
            )
            .map_err(db_error("read PerPay remaining dispute"))?;
        if reversed < o.minor {
            settle::hold(c, &load(c, id)?, "perpay_disputed")?;
        }
    }
    audit_tx(
        c,
        actor,
        &format!("perpay_{}", d.action),
        "topup",
        id,
        Some(reason),
        &time,
    )?;
    Ok(preview)
}
