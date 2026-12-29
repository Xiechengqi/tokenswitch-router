//! A manual PerPay match (even exact) can be a reassignment. Require a
//! reviewed reference and bind the decision to the latest remote facts.
use super::*;

#[derive(Deserialize)]
pub(super) struct Filter {
    pub order: Option<String>,
    pub before: Option<i64>,
}
// The legacy pending-refunds view joins only directly credited orders.
// A corrected payment still keeps all PerPay decisions on its original order.
const REFUNDS: &str = "SELECT d.order_id,d.evidence,d.amount_minor FROM market_perpay_decisions d
    WHERE d.action='refund' AND NOT EXISTS (SELECT 1 FROM market_perpay_decisions r
    WHERE r.order_id=d.order_id AND r.action='reverse' AND r.evidence=d.evidence)";

pub(super) fn list(c: &Connection, q: &Filter) -> Result<Value, AppError> {
    let mut stmt=c.prepare(&format!("SELECT t.id,t.merchant_order_id,t.gateway_order_id,t.status,COALESCE(x.amount_minor,t.amount_minor),COALESCE(x.credit_amount_minor,t.credit_amount_minor),q.cny_fen,
      p.payable_fen,p.received_fen,p.basis,p.payment_status,p.review_reason,p.verified_version,p.checked_at,t.created_at,t.rowid,
      COALESCE(x.credited_journal_id,t.credited_journal_id),t.create_last_error_code,q.rate_micros,
      COALESCE((SELECT SUM(a.amount_minor) FROM market_topup_owner_actions a WHERE a.order_id=COALESCE(x.id,t.id) AND a.action='reverse_external_refund'),0),
      (SELECT event_id FROM market_perpay_deliveries d WHERE d.order_id=t.id ORDER BY d.received_at DESC LIMIT 1),
      (SELECT related_order_id FROM market_perpay_decisions d WHERE d.order_id=t.id AND related_order_id IS NOT NULL LIMIT 1),
      p.failures,t.user_id,r.evidence,r.amount_minor,COALESCE((w.posted_units-w.held_units)/86400,0),
      p.checkout_status,p.refund_status,p.notified_version,
      (SELECT d.actor FROM market_perpay_decisions d WHERE d.order_id=t.id ORDER BY d.rowid DESC LIMIT 1),
      (SELECT d.reason FROM market_perpay_decisions d WHERE d.order_id=t.id ORDER BY d.rowid DESC LIMIT 1),x.id,
      t.payment_report_reference,t.payment_reported_at,t.payment_report_count,t.payment_report_result,NULL
      FROM market_topup_orders t JOIN market_perpay_quotes q ON q.quote_id=t.quote_id JOIN market_perpay_orders p ON p.order_id=t.id
      LEFT JOIN market_topup_orders x ON x.corrects_order_id=t.id
      LEFT JOIN ({REFUNDS}) r ON r.order_id=t.id
      LEFT JOIN market_wallet_accounts w ON w.user_id=t.user_id AND w.asset_code='USD'
      WHERE (?1 IS NULL OR t.id=?1 OR x.id=?1 OR t.merchant_order_id=?1 OR t.gateway_order_id=?1 OR (?1='review' AND (p.review_reason IS NOT NULL OR (t.payment_reported_at IS NOT NULL AND t.payment_report_ended_at IS NULL))))
      AND (?2 IS NULL OR t.rowid<?2) ORDER BY t.rowid DESC LIMIT 40")).map_err(db_error("prepare PerPay finance"))?;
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
        "correctionOrderId":r.get::<_,Option<String>>(32)?,"paymentReport":payment_report::read(r,33)?
    }))).map_err(db_error("read PerPay finance"))?.collect::<Result<Vec<_>,_>>().map_err(db_error("list PerPay finance"))?;
    Ok(Value::Array(rows))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Decision {
    action: String,
    #[serde(default)]
    credit_received: bool,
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
    if !input.dry_run {
        tx.commit().map_err(db_error("commit PerPay decision"))?;
    }
    Ok((no_store(), Json(result)))
}

pub(super) fn gross_minor(fen: i64, rate_micros: i64, cap: i64) -> i64 {
    // The immutable quote constrains the rate to 1..20 CNY per USD.
    (i128::from(fen) * 1_000_000 / i128::from(rate_micros)).min(i128::from(cap)) as i64
}

fn notify(
    c: &Connection,
    o: &Local,
    target: &str,
    kind: &str,
    mut payload: Value,
    time: &str,
) -> Result<(), AppError> {
    payload["orderId"] = json!(target);
    payload["channel"] = json!(KIND);
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        "buyer",
        &o.user,
        kind,
        "topup",
        target,
        &format!("{kind}:perpay:{}", o.id),
        payload,
        time,
    )
}

fn fully_reversed(c: &Connection, o: &Local) -> Result<bool, AppError> {
    c.query_row("SELECT amount_minor=(SELECT COALESCE(SUM(amount_minor),0) FROM market_topup_owner_actions
        WHERE order_id=t.id AND action='reverse_external_refund') FROM market_topup_orders t WHERE id=?1",
        params![o.target()],|r|r.get(0)).map_err(db_error("verify remaining PerPay credit"))
}

fn verify_assignment(c: &Connection, o: &Local, d: &Decision) -> Result<(), AppError> {
    // Native v1 has no stable bank transaction ID across reassignments.
    let Some(other) = &d.related_order_id else {
        return if d.unassigned_confirmed == Some(true) {
            Ok(())
        } else {
            Err(conflict())
        };
    };
    let prior = load(c, other)?;
    if other == &o.id
        || d.unassigned_confirmed == Some(true)
        || prior.merchant != o.merchant
        || !prior.disputed
        || prior.refunded
        || prior.verified == 0
        || prior.resolved < prior.verified
        || prior.notified > prior.verified
        || prior.review.is_some()
        || !is_final_topup_status(&prior.status)
        || (prior.credited() && !fully_reversed(c, &prior)?)
    {
        return Err(conflict());
    }
    Ok(())
}

fn payment(
    c: &Connection,
    o: &Local,
    v: &Order,
    d: &Decision,
    approval: settle::Approval<'_>,
    time: &str,
) -> Result<Value, AppError> {
    let fen = v.received_amount_cents.ok_or_else(conflict)?;
    let gross = gross_minor(fen, o.rate_micros, o.minor);
    let (fee, credit) =
        crate::market_wallet_policy::topup_amounts(gross, o.fee_bps).unwrap_or_default();
    let valid = v.payment.status == "CONFIRMED"
        && v.refund.status == "NONE"
        && v.payable_amount_cents == o.fen
        && v.payment.received_amount_cents == Some(fen)
        && (v.payment.basis == "MANUAL" || (v.payment.basis == "INFERRED" && fen == o.fen))
        && o.review.as_deref().is_some_and(|r| {
            matches!(r, "perpay_manual" | "perpay_disputed") || r.starts_with("topup_")
        });
    let mut received_block = if !valid {
        Some("terms")
    } else if v.payment.basis != "MANUAL" {
        Some("manual")
    } else if credit == 0 {
        Some("amount")
    } else {
        None
    };
    let mut order_block = if fen < v.payable_amount_cents {
        Some("short")
    } else if !valid {
        Some("terms")
    } else {
        None
    };
    // A comparison needs no private ledger reference. An explicit choice
    // must meet the same assignment and amount rules even during preview.
    if !d.dry_run || d.evidence.is_some() {
        if (d.credit_received && received_block.is_some())
            || (!d.credit_received && order_block.is_some())
        {
            return Err(conflict());
        }
        verify_assignment(c, o, d)?;
    }
    if d.dry_run {
        if received_block.is_none() {
            received_block = settle::credit_block(c, o, v, gross, time, true)?;
        }
        if order_block.is_none() {
            order_block = settle::credit_block(c, o, v, o.minor, time, true)?;
        }
        return Ok(json!({"dueFen":v.payable_amount_cents,"receivedFen":fen,
            "receivedBlock":received_block,"orderBlock":order_block,
            "payMinor":gross,"creditMinor":credit,"feeMinor":fee}));
    }
    if !d.credit_received {
        let posted = settle::credit(c, o, v, Some(approval))?;
        return Ok(json!({"blocked":!posted,"payMinor":o.minor,"receivedFen":fen}));
    }
    if settle::credit_block(c, o, v, gross, time, false)?.is_some() {
        return Ok(json!({"blocked":true}));
    }
    let amount = format!("{}.{:02}", fen / 100, fen % 100);
    let target = correction::create_tx(c, &o.id, KIND, "CNY", &amount, credit, fee, time)?;
    correction::finish_order_tx(c, &o.id, "expired", approval.actor, approval.reason, time)?;
    let fp = sha(format!("perpay:{}", v.order_id));
    owner_actions::post_manual_credit_tx(
        c,
        &target,
        approval.actor,
        Some(&amount),
        0,
        None,
        KIND,
        "CNY",
        &v.order_id,
        &fp,
        approval.evidence,
        approval.reason,
        time,
    )?;
    settle::require_evidence(c, &target)?;
    payment_report::finish_tx(c, &o.id, "credited", time)?;
    notify(
        c,
        o,
        &target,
        "topup_credited_received",
        json!({"receivedFen":fen,"creditMinor":credit,"feeMinor":fee}),
        time,
    )?;
    Ok(json!({"orderId":target,"creditMinor":credit,"feeMinor":fee}))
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
        || o.refunded
        || (d.action != "credit" && (d.related_order_id.is_some() || d.credit_received))
        || (!matches!(d.action.as_str(), "refund" | "reverse") && d.amount_minor.is_some())
    {
        return Err(conflict());
    }
    let reviewing = !o.credited()
        && o.status == "review_required"
        && o.review.is_some()
        && matches!(v.payment.status.as_str(), "CONFIRMED" | "DISPUTED")
        && v.received_amount_cents.is_some_and(|n| n > 0);
    // A read-only comparison precedes the owner's choice and evidence entry.
    let comparing = d.dry_run && d.action == "credit" && d.evidence.is_none();
    let evidence = d.evidence.as_deref().unwrap_or_default();
    let reason = d.reason.as_deref().unwrap_or_default();
    if !comparing && (!owner_actions::valid_reference(evidence) || !valid_reason_code(reason)) {
        return Err(AppError::BadRequest(
            "a verified reference and reason code are required".into(),
        ));
    }
    let time = now();
    let pending: Option<(String,i64)>=c.query_row(
        &format!("SELECT evidence,amount_minor FROM ({REFUNDS}) WHERE order_id=?1 AND amount_minor IS NOT NULL"),
        params![id], |r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(db_error("check PerPay refund registration"))?;
    if let Some((reference, amount)) = &pending
        && (d.action != "reverse" || reference != evidence || d.amount_minor != Some(*amount))
    {
        return Err(conflict());
    }
    let target = o.target();
    let preview = match d.action.as_str() {
        "credit" if reviewing => payment(
            c,
            o,
            v,
            d,
            settle::Approval {
                actor,
                evidence,
                reason,
            },
            &time,
        )?,
        "refund" if reviewing && d.amount_minor.is_none() => {
            if !d.dry_run {
                correction::finish_order_tx(c, id, "expired", actor, reason, &time)?;
                // 0225 permits only letters, digits, '-' and '_'. Preserve the exact
                // PerPay reference in the immutable decision even for '.' and ':'.
                let reference = if evidence.contains(['.', ':']) {
                    format!("perpay-{}", sha(evidence))
                } else {
                    evidence.to_owned()
                };
                c.execute(
                    "UPDATE market_topup_orders SET refund_reference=?2,refunded_at=?3 WHERE id=?1",
                    params![id, reference, time],
                )
                .map_err(db_error("record returned Alipay payment"))?;
                payment_report::finish_tx(c, id, "refunded", &time)?;
                notify(
                    c,
                    o,
                    id,
                    "topup_refunded",
                    json!({"reference":evidence}),
                    &time,
                )?;
            }
            json!({"walletChange":0})
        }
        "refund" if o.credited() => {
            let amount = d.amount_minor.ok_or_else(conflict)?;
            crate::market_wallet::topup_reversal_terms_tx(c, target, amount)?;
            if !d.dry_run {
                open_reconciliation_case_tx(c, "external_refund_recorded", "topup", target, &time)?;
                settle::hold(c, o, "perpay_external_refund")?;
            }
            json!({"walletChange":0,"amountMinor":amount})
        }
        "reverse" if o.credited() && (pending.is_some() || v.payment.status == "DISPUTED") => {
            let req = owner_actions::ReverseRequest {
                amount_minor: d.amount_minor.ok_or_else(conflict)?,
                evidence_reference: evidence.into(),
                reason_code: reason.into(),
                dry_run: d.dry_run,
                expected_shortfall_minor: d.expected_shortfall_minor,
            };
            json!(owner_actions::perpay_reversal_tx(
                c, target, actor, &req, &time
            )?)
        }
        "resolve"
            if o.review.is_some()
                && (o.credited()
                    || (v.payment.status == "UNPAID"
                        && v.checkout.status != "OPEN"
                        && o.notified == 0)
                    || v.payment.status == "DISPUTED") =>
        {
            if !d.dry_run && !o.credited() {
                correction::finish_order_tx(c, id, "cancelled", actor, reason, &time)?;
                payment_report::finish_tx(c, id, "not_found", &time)?;
                notify(c, o, id, "topup_closed_unpaid", json!({}), &time)?;
            }
            json!({"walletChange":0})
        }
        _ => return Err(conflict()),
    };
    if d.dry_run || preview["blocked"] == true {
        return Ok(preview);
    }
    c.execute("INSERT INTO market_perpay_decisions(order_id,action,order_version,actor,evidence,reason,related_order_id,created_at,amount_minor)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![id,d.action,v.version,actor,evidence,reason,d.related_order_id,time,d.amount_minor]).map_err(|_|conflict())?;
    let registered = d.action == "refund" && o.credited();
    if !registered {
        c.execute("UPDATE market_perpay_orders SET review_reason=NULL,resolved_version=?2 WHERE order_id=?1",
            params![id, v.version]).map_err(db_error("resolve PerPay review"))?;
        if d.action == "resolve" && o.credited() || d.action == "credit" && !d.credit_received {
            owner_actions::resolve_order_cases_tx(c, target, actor, reason, &time)?;
        }
        if d.action == "reverse" && v.payment.status == "DISPUTED" && !fully_reversed(c, o)? {
            settle::hold(c, &load(c, id)?, "perpay_disputed")?;
        }
    }
    let action = match d.action.as_str() {
        "refund" if registered => "refund_recorded",
        "refund" => "returned",
        "credit" if d.credit_received => "credit_received",
        action => action,
    };
    audit_tx(
        c,
        actor,
        &format!("perpay_{action}"),
        "topup",
        id,
        Some(reason),
        &time,
    )?;
    Ok(preview)
}
