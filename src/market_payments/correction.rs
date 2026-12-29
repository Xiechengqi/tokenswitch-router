//! Owner corrections share the frozen amounts, gateway costs and original order closure.
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn create_tx(
    conn: &Connection,
    order_id: &str,
    chain: &str,
    token: &str,
    amount: &str,
    credit: i64,
    fee: i64,
    time: &str,
) -> Result<String, AppError> {
    let gross = credit + fee;
    let (rate, fixed, estimate): (Option<i64>, Option<i64>, i64) = conn
        .query_row(
            "SELECT COALESCE(b.cost_rate_bps, o.cost_rate_bps),
                COALESCE(b.fixed_cost_minor, o.fixed_cost_minor), o.gateway_cost_minor
         FROM market_topup_orders o LEFT JOIN market_binance_pay_orders b ON b.order_id = o.id
         WHERE o.id = ?1",
            params![order_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(db_error("read original top-up costs"))?;
    let cost = match (rate, fixed) {
        (Some(rate), Some(fixed)) => quotes::gateway_cost(gross, rate, fixed)?,
        _ => estimate,
    };
    let id = Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO market_topup_orders (
            id, user_id, channel_id, channel_revision, merchant_fingerprint,
            merchant_order_id, idempotency_key, request_fingerprint, amount_minor,
            status, created_at, updated_at, order_mode, gateway_token_id, gateway_chain,
            payable_amount, credit_amount_minor, platform_fee_minor, platform_fee_rate_bps,
            wallet_policy_version, gateway_cost_minor, corrects_order_id
         ) SELECT ?2, user_id, channel_id, channel_revision, merchant_fingerprint,
            CASE WHEN ?10 = 'binance_pay' THEN 'binance-' ELSE 'correction-' END || ?2, 'correction:' || ?2, 'correction:' || id, ?3,
            'pending', ?4, ?4, order_mode, ?5, ?10, ?6, ?7, ?8,
            platform_fee_rate_bps, wallet_policy_version, ?9, id
         FROM market_topup_orders WHERE id = ?1",
        params![
            order_id,
            id,
            gross,
            time,
            token,
            amount,
            credit,
            fee,
            cost,
            chain
        ],
    )
    .map_err(db_error("create top-up correction"))?;
    Ok(id)
}

pub(super) fn finish_order_tx(
    conn: &Connection,
    order_id: &str,
    status: &str,
    actor: &str,
    reason: &str,
    time: &str,
) -> Result<(), AppError> {
    owner_actions::resolve_order_cases_tx(conn, order_id, actor, reason, time)?;
    conn.execute(
        "UPDATE market_topup_orders SET status = ?2, updated_at = ?3,
             next_reconcile_at = NULL, reconcile_hint_pending = 0 WHERE id = ?1",
        params![order_id, status, time],
    )
    .map_err(db_error("finish top-up review"))?;
    finish_buyer_recheck_tx(conn, order_id, Some(status))
}
