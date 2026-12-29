//! Unverified buyer hints. Only the original gateway order is ever queried.
use super::*;
use serde_json::json;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Report {
    reference: String,
    submitted_at: String,
    count: i64,
    pub result: Option<String>,
    chain: Option<String>,
}

pub(super) fn read(row: &crate::db::Row<'_>, start: usize) -> crate::db::Result<Option<Report>> {
    let Some(reference) = row.get(start)? else {
        return Ok(None);
    };
    Ok(Some(Report {
        reference,
        submitted_at: row.get(start + 1)?,
        count: row.get(start + 2)?,
        result: row.get(start + 3)?,
        chain: row.get(start + 4)?,
    }))
}

pub(super) fn owner_view(row: &crate::db::Row<'_>) -> crate::db::Result<Option<Report>> {
    let mut report = read(row, 18)?;
    if let Some(r) = &mut report
        && r.chain.is_none()
    {
        r.chain = row
            .get::<_, Option<String>>(23)?
            .as_deref()
            .and_then(token_rail)
            .map(|rail| rail.chain.to_owned());
    }
    Ok(report)
}

pub(super) fn eligible(order: &TopupView, unsettled: bool) -> bool {
    unsettled
        && matches!(
            order.status.as_str(),
            "expired" | "cancelled" | "review_required"
        )
        && order.corrects_order_id.is_none()
        && order.correction_order_id.is_none()
        && order.refund_reference.is_none()
        // The gateway already sees this payment. It only needs confirmations.
        && order.review_reason.as_deref() != Some("paid_confirmations_low")
        && order.payment_report.as_ref().is_none_or(|r| r.count < 3)
        && chrono::DateTime::parse_from_rfc3339(&order.created_at)
            .is_ok_and(|created| created >= Utc::now() - chrono::Duration::days(30))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Submission {
    reference: String,
}

pub(super) async fn submit(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Submission>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let buyer = crate::market_finance_auth::write_session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin top-up payment report"))?;
    crate::market_finance_auth::require_live_session_tx(&tx, &buyer, &now())?;
    submit_tx(&tx, &id, &buyer.user_id, input.reference.trim())?;
    let view = read_topup(&tx, &id, &buyer.user_id)?;
    tx.commit()
        .map_err(db_error("commit top-up payment report"))?;
    if view.perpay.is_none() {
        state.market_payments.wake_reconciler();
    }
    Ok((no_store(), Json(view)))
}

pub(super) fn submit_tx(
    c: &Connection,
    id: &str,
    user: &str,
    reference: &str,
) -> Result<(), AppError> {
    let order = read_topup(c, id, user)?;
    if !order.can_report_payment || owner_payment_resolved_tx(c, id)? {
        return Err(AppError::coded_conflict(
            "TOPUP_REPORT_CLOSED",
            "This order cannot accept another payment report.",
            json!({}),
        ));
    }
    let alipay = order.perpay.is_some();
    let valid = if alipay {
        (16..=64).contains(&reference.len()) && reference.bytes().all(|b| b.is_ascii_digit())
    } else {
        (16..=128).contains(&reference.len())
            && reference.bytes().all(|b| b.is_ascii_alphanumeric())
    };
    if !valid {
        return Err(AppError::coded_bad_request(
            "TOPUP_REPORT_INVALID",
            "Invalid payment reference.",
            json!({}),
        ));
    }
    let pending = order.payment_report.as_ref().filter(|r| r.result.is_none());
    if pending.is_some_and(|r| r.reference == reference) {
        return Ok(());
    }
    if pending.is_none() {
        let full: bool = c
            .query_row(
                "SELECT COUNT(*)>=5 FROM market_topup_orders WHERE user_id=?1
            AND payment_reported_at IS NOT NULL AND payment_report_ended_at IS NULL",
                params![user],
                |r| r.get(0),
            )
            .map_err(db_error("count pending payment reports"))?;
        if full {
            return Err(AppError::coded_conflict(
                "TOPUP_REPORT_LIMIT",
                "Five payments are already awaiting review.",
                json!({}),
            ));
        }
    }
    let bare = reference
        .strip_prefix("0x")
        .or_else(|| reference.strip_prefix("0X"))
        .unwrap_or(reference);
    // Never reserve a public hash on submission. Only a posted receipt counts.
    // PerPay Native v1 has no stable Alipay transaction ID to compare.
    if !alipay
        && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_topup_receipts r
        JOIN market_topup_orders o ON o.id=r.order_id
        WHERE o.status='credited' AND o.id<>?1 AND
          CASE WHEN r.chain='solana' THEN r.tx_id=?2
            ELSE lower(r.tx_id) IN (lower(?2),lower(?3),'0x'||lower(?3)) END)",
            params![id, reference, bare],
            |r| r.get::<_, bool>(0),
        )
        .map_err(db_error("check credited transfer"))?
    {
        return Err(AppError::coded_conflict(
            "TOPUP_PAYMENT_ALREADY_CREDITED",
            "This payment has already been credited.",
            json!({}),
        ));
    }
    let time = now();
    c.execute("UPDATE market_topup_orders SET payment_report_reference=?2,payment_reported_at=?3,
        payment_report_count=COALESCE(payment_report_count,0)+1,payment_report_ended_at=NULL,payment_report_result=NULL
        WHERE id=?1",params![id,reference,time]).map_err(db_error("save top-up payment report"))?;
    if alipay {
        perpay::wake_tx(c, id)?;
    } else {
        queue_signed_event_reconcile_tx(c, id, &time)?;
    }
    if pending.is_none() {
        let amount = order.amount_minor;
        let buyer: String = c
            .query_row(
                "SELECT COALESCE((SELECT email_normalized FROM users WHERE id=?1),?1)",
                params![user],
                |r| r.get(0),
            )
            .map_err(db_error("read payment report buyer"))?;
        enqueue_owner_signal_tx(
            c,
            "topup_payment_reported",
            "topup",
            id,
            json!({
                "buyer":buyer,"orderId":id,"amount":format!("${}.{:02}",amount/100,amount%100),
                "channel":if alipay {"PerPay"} else {"DujiaoPay"},
                "gatewayKind":if alipay {"perpay"} else {"dujiaopay"}
            }),
            &time,
        )?;
    }
    audit_tx(c, user, "topup_payment_reported", "topup", id, None, &time)
}

pub(super) fn finish_tx(
    c: &Connection,
    id: &str,
    result: &str,
    time: &str,
) -> Result<(), AppError> {
    c.execute(
        "UPDATE market_topup_orders SET payment_report_ended_at=?2,payment_report_result=?3
        WHERE id=?1 AND payment_reported_at IS NOT NULL AND payment_report_ended_at IS NULL",
        params![id, time, result],
    )
    .map_err(db_error("finish payment report"))?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Dismiss {
    expected_count: i64,
}

pub(super) async fn dismiss(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Dismiss>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let actor = crate::market_finance_auth::write_owner_session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin payment report decision"))?;
    crate::market_finance_auth::require_live_session_tx(&tx, &actor, &now())?;
    crate::market_security::require_confirmed_tx(
        &tx,
        &actor,
        crate::market_security::Risk::Immediate,
    )?;
    dismiss_tx(&tx, &id, &actor.user_id, input.expected_count)?;
    tx.commit()
        .map_err(db_error("commit payment report decision"))?;
    Ok((no_store(), Json(json!({"closed":true}))))
}

pub(super) fn dismiss_tx(
    c: &Connection,
    id: &str,
    actor: &str,
    count: i64,
) -> Result<(), AppError> {
    let time = now();
    let (user,amount):(String,i64)=c.query_row(
        "UPDATE market_topup_orders SET payment_report_ended_at=?3,payment_report_result='not_found'
         WHERE id=?1 AND payment_report_count=?2 AND payment_reported_at IS NOT NULL
          AND payment_report_ended_at IS NULL AND status!='credited' AND refunded_at IS NULL
          AND NOT EXISTS(SELECT 1 FROM market_topup_orders WHERE corrects_order_id=?1)
         RETURNING user_id,amount_minor",params![id,count,time],|r|Ok((r.get(0)?,r.get(1)?)))
        .optional().map_err(db_error("dismiss payment report"))?
        .ok_or_else(||AppError::Conflict("Payment report changed. Refresh the order.".into()))?;
    let kind = "topup_payment_not_found";
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        "buyer",
        &user,
        kind,
        "topup",
        id,
        &format!("{kind}:{id}:{count}"),
        json!({"orderId":id,"amountMinor":amount,"reportCount":count}),
        &time,
    )?;
    // Close this alert before a buyer can start another one on the same order.
    crate::market_notifications::owner_signal_tx(
        c,
        "topup_payment_reported",
        "topup",
        id,
        json!({"orderId":id}),
        &time,
        true,
    )?;
    audit_tx(c, actor, kind, "topup", id, None, &time)
}
