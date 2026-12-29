//! Owner decisions are serialized with the poller in one immediate transaction.
use super::*;

#[derive(Serialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(super) enum CreditOption {
    Credit,
    CreditReceived { credit_minor: i64, fee_minor: i64 },
    Blocked { reason: &'static str },
}

// Use the same decision for the owner preview and for the write. Never round
// a transfer to cents or infer a USD amount from an unsupported currency.
pub(super) fn credit_option(
    order: &OrderFacts,
    currency: &str,
    amount: &str,
    minor: Option<i64>,
) -> CreditOption {
    use CreditOption::*;
    if Currency::parse(currency).is_none() {
        return Blocked { reason: "currency" };
    }
    let Some(gross) = minor.filter(|n| *n > 0 && parse_decimal_units(amount, 100) == Ok(*n)) else {
        return Blocked {
            reason: "precision",
        };
    };
    if order.corrected {
        return Blocked {
            reason: "corrected",
        };
    }
    if !order.settled() && gross == order.amount_minor {
        return Credit;
    }
    match crate::market_wallet_policy::topup_amounts(gross, order.fee_bps) {
        Ok((fee_minor, credit_minor)) => CreditReceived {
            credit_minor,
            fee_minor,
        },
        Err(_) => Blocked { reason: "fee" },
    }
}

fn notify_payment_tx(
    conn: &Connection,
    order: &OrderFacts,
    transfer: &TransferRow,
    kind: &str,
    mut payload: serde_json::Value,
    time: &str,
) -> Result<(), AppError> {
    let id = payload["orderId"]
        .as_str()
        .unwrap_or(&order.order_id)
        .to_owned();
    payload["orderId"] = serde_json::json!(id);
    if kind != "topup_duplicate_payment" {
        payload["received"] =
            serde_json::json!(format!("{} {}", transfer.amount_text, transfer.currency));
    }
    crate::market_notifications::enqueue_user_notification_tx(
        conn,
        "buyer",
        &order.user_id,
        kind,
        "topup",
        &id,
        &format!("{kind}:{}:{}", transfer.account_id, transfer.key),
        payload,
        time,
    )
}

pub(super) fn notify_duplicate_tx(
    conn: &Connection,
    order: &OrderFacts,
    transfer: &TransferRow,
    time: &str,
) -> Result<(), AppError> {
    notify_payment_tx(
        conn,
        order,
        transfer,
        "topup_duplicate_payment",
        serde_json::json!({}),
        time,
    )
}

/// Transfers ignored before outcomes existed were settled by hand and no longer
/// block the order. A refund or a credit always has an outcome.
fn has_transfer_tx(conn: &Connection, id: &str) -> Result<bool, AppError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_binance_pay_transfers
             WHERE order_id = ?1 AND (status != 'ignored' OR outcome IS NOT NULL))",
        params![id],
        |r| r.get(0),
    )
    .map_err(db_error("check linked Binance Pay transfers"))
}

pub(super) fn resolve_order_tx(
    conn: &Connection,
    id: &str,
    actor: &str,
    input: &ResolveRequest,
    time: &str,
) -> Result<(), AppError> {
    let order = order_facts_tx(conn, id)?;
    if order.updated_at != input.expected_updated_at {
        return Err(AppError::Conflict(
            "top-up changed; reload before resolving".into(),
        ));
    }
    let action = input.action.as_str();
    if action == "dismiss" {
        if order.settled() || has_transfer_tx(conn, id)? {
            return Err(AppError::Conflict(
                "a received payment cannot be closed unpaid".into(),
            ));
        }
        let reason = reason_or(input.reason_code.as_deref(), "owner_dismissed")?;
        correction::finish_order_tx(conn, id, "expired", actor, &reason, time)?;
        audit_tx(
            conn,
            actor,
            "topup_binance_dismissed",
            "topup",
            id,
            Some(&reason),
            time,
        )?;
        return notify_topup_tx(conn, id, "topup_closed_unpaid", time);
    }
    // Lookup by the exact stored key. Some transfers only have a transaction ID.
    let key = input
        .transfer_id
        .as_deref()
        .filter(|k| !k.is_empty())
        .ok_or_else(|| AppError::BadRequest("choose a transfer".into()))?;
    let transfer = read_transfer_tx(conn, &order.account_id, key)?;
    if !matches!(transfer.status.as_str(), "review" | "unmatched")
        || transfer.order_id.as_deref() != Some(id)
    {
        return Err(AppError::Conflict(
            "transfer is no longer pending on this order".into(),
        ));
    }
    let reason = reason_or(
        input.reason_code.as_deref(),
        match action {
            "refund" => "owner_refunded",
            "detach" => "owner_detached",
            _ => "owner_verified_payment",
        },
    )?;
    let audit_action = match action {
        "detach" if !order.settled() => {
            conn.execute(
                "UPDATE market_binance_pay_transfers SET status = 'unmatched', order_id = NULL,
                    review_reason = NULL, updated_at = ?3 WHERE account_id = ?1 AND binance_order_id = ?2",
                params![order.account_id, key, time],
            ).map_err(db_error("detach Binance Pay transfer"))?;
            conn.execute(
                "UPDATE market_binance_pay_orders SET claimed_transfer_id = NULL, claimed_at = NULL
                 WHERE order_id = ?1 AND claimed_transfer_id = ?2",
                params![id, key],
            )
            .map_err(db_error("release Binance Pay claim"))?;
            if !has_transfer_tx(conn, id)? {
                correction::finish_order_tx(conn, id, "pending", actor, &reason, time)?;
            }
            "topup_binance_detached"
        }
        "refund" => {
            let reference = input
                .outcome_reference
                .as_deref()
                .filter(|r| {
                    (1..=64).contains(&r.len())
                        && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                .ok_or_else(|| {
                    invalid(
                        "MARKET_BINANCE_PAY_REFUND_REFERENCE_INVALID",
                        "invalid Binance refund reference",
                    )
                })?;
            conn.execute(
                "UPDATE market_binance_pay_transfers SET status = 'ignored', outcome = 'refunded',
                    outcome_reference = ?3, outcome_at = ?4, updated_at = ?4
                 WHERE account_id = ?1 AND binance_order_id = ?2",
                params![order.account_id, key, reference, time],
            )
            .map_err(db_error("record Binance Pay refund"))?;
            if !order.settled() {
                correction::finish_order_tx(conn, id, "expired", actor, &reason, time)?;
            }
            notify_payment_tx(
                conn,
                &order,
                &transfer,
                "topup_refunded",
                serde_json::json!({"reference": reference}),
                time,
            )?;
            "topup_binance_refunded"
        }
        "credit" | "credit_received" => {
            let option = credit_option(
                &order,
                &transfer.currency,
                &transfer.amount_text,
                transfer.amount_minor,
            );
            let (target, notice) = match (action, option) {
                ("credit", CreditOption::Credit) => (id.to_owned(), None),
                (
                    "credit_received",
                    CreditOption::CreditReceived {
                        credit_minor,
                        fee_minor,
                    },
                ) => {
                    let target = correction::create_tx(
                        conn,
                        id,
                        CHAIN,
                        token_for(&transfer.currency)?,
                        &transfer.amount_text,
                        credit_minor,
                        fee_minor,
                        time,
                    )?;
                    let notice = serde_json::json!({
                        "orderId": target, "creditMinor": credit_minor, "feeMinor": fee_minor,
                        "ordered": format!("{} {}", whole_amount(order.amount_minor), order.currency),
                        "duplicate": order.settled(),
                    });
                    (target, Some(notice))
                }
                _ => {
                    return Err(AppError::Conflict(
                        "this credit does not match the received payment".into(),
                    ));
                }
            };
            let journal = post_credit_tx(conn, &order, &transfer, &target, true, time)?;
            owner_actions::record_action_tx(
                conn,
                &target,
                "credit_manual_claim",
                actor,
                transfer.amount_minor.unwrap(),
                0,
                &format!("binance:{key}"),
                &reason,
                &journal,
                time,
            )?;
            audit_tx(
                conn,
                actor,
                "topup_binance_manual_credited",
                "topup",
                &target,
                Some(&reason),
                time,
            )?;
            if let Some(payload) = notice {
                if !order.settled() {
                    correction::finish_order_tx(conn, id, "expired", actor, &reason, time)?;
                }
                notify_payment_tx(
                    conn,
                    &order,
                    &transfer,
                    "topup_credited_received",
                    payload,
                    time,
                )?;
            } else {
                owner_actions::resolve_order_cases_tx(conn, id, actor, &reason, time)?;
                notify_topup_tx(conn, id, "topup_credited", time)?;
            }
            "binance_pay_transfer_credited"
        }
        _ => {
            return Err(AppError::BadRequest(
                "invalid Binance Pay resolution".into(),
            ));
        }
    };
    // Another payment can already be in review when the first one settles.
    if !order.settled() && action != "detach" {
        let mut stmt = conn.prepare(
            "SELECT binance_order_id FROM market_binance_pay_transfers
             WHERE order_id = ?1 AND status = 'review' AND review_reason IS NOT 'binance_duplicate_payment'",
        ).map_err(db_error("prepare additional Binance Pay transfers"))?;
        let keys = stmt
            .query_map(params![id], |r| r.get::<_, String>(0))
            .map_err(db_error("query additional Binance Pay transfers"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error("read additional Binance Pay transfers"))?;
        for other in keys {
            let extra = read_transfer_tx(conn, &order.account_id, &other)?;
            duplicate_tx(conn, &order, &extra, time)?;
        }
    }
    let transfer_id = format!("{}:{key}", order.account_id);
    audit_tx(
        conn,
        actor,
        audit_action,
        "binance_pay_transfer",
        &transfer_id,
        Some(&reason),
        time,
    )?;
    if transfer.review_reason.as_deref() == Some("binance_duplicate_payment") {
        crate::market_notifications::owner_signal_tx(
            conn,
            "gateway_orphan_paid_order",
            "binance_pay_transfer",
            &transfer_id,
            serde_json::json!({}),
            time,
            true,
        )?;
    }
    Ok(())
}
