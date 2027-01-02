//! Disputes of wallet-funded service are an Owner-reviewed financial hold.
//! Only earnings that have not been allocated to an external payout can be
//! returned to the buyer. Every refund is a new balanced journal entry.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::ServerState;
use crate::db::{Connection, OptionalExtension, TransactionBehavior, params};
use crate::error::AppError;
use crate::market_wallet::{
    credit_wallet_from_liability_tx, now, serialize_units, units_from_minor,
};
use crate::models::AuthSession;

fn db_error(context: &'static str) -> impl FnOnce(crate::db::Error) -> AppError {
    move |error| AppError::Internal(format!("{context} failed: {error}"))
}

fn no_store() -> [(header::HeaderName, &'static str); 1] {
    [(header::CACHE_CONTROL, "private, no-store")]
}

async fn require_session(
    state: &ServerState,
    headers: &HeaderMap,
) -> Result<AuthSession, AppError> {
    crate::api::resolve_router_session(state, headers)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))
}

fn validate_reason_code(value: &str) -> Result<(), AppError> {
    if value.is_empty()
        || value.len() > 80
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(AppError::BadRequest("invalid dispute reason code".into()));
    }
    Ok(())
}

/// Reason codes of the disputes that settle an early Client reclaim. Only the
/// termination opens them: the system pays, or the tenant objects to a claimed
/// violation. Both have a cap of their own.
pub(crate) const RECLAIM_PAY: &str = "seller_reclaim";
pub(crate) const RECLAIM_CONTEST: &str = "seller_reclaim_contested";

fn is_reclaim(reason: &str) -> bool {
    matches!(reason, RECLAIM_PAY | RECLAIM_CONTEST)
}

/// product_ref identifies the rental. service_ref can be the host installation.
pub(crate) fn services_sql() -> &'static str {
    "SELECT c.*, COALESCE(s.share_name,j.host_label,j.alias) AS service_name
     FROM market_platform_contracts c
     LEFT JOIN share_market_subscriptions rental ON c.product_kind='share' AND rental.id=c.product_ref
     LEFT JOIN shares s ON s.share_id=rental.share_id
     LEFT JOIN online_client_leases j ON c.product_kind='client_host' AND j.id=c.product_ref"
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DisputeView {
    pub(crate) id: String,
    contract_id: String,
    #[serde(skip)]
    buyer_user_id: String,
    #[serde(skip)]
    provider_user_id: String,
    service_name: Option<String>,
    buyer_note: String,
    seller_note: String,
    decision_note: String,
    reason_code: String,
    status: String,
    resolution_code: Option<String>,
    #[serde(serialize_with = "serialize_units")]
    refunded_units: i64,
    #[serde(serialize_with = "serialize_units")]
    pub(crate) refundable_units: i64,
    pub(crate) version: i64,
    created_at: String,
    resolved_at: Option<String>,
    /// Set when the seller took the machine back early.
    #[serde(skip_serializing_if = "Option::is_none")]
    reclaim: Option<serde_json::Value>,
    #[serde(flatten)]
    admin: Option<serde_json::Value>,
}

const VIEW_COLUMNS: &str = "d.id,d.contract_id,d.buyer_user_id,d.provider_user_id,d.reason_code,
    d.status,d.resolution_code,d.refunded_units,d.version,d.created_at,d.resolved_at,
    c.service_name,d.buyer_note,d.seller_note,d.decision_note";

fn read_view(row: &crate::db::Row<'_>) -> crate::db::Result<DisputeView> {
    Ok(DisputeView {
        id: row.get(0)?,
        contract_id: row.get(1)?,
        buyer_user_id: row.get(2)?,
        provider_user_id: row.get(3)?,
        reason_code: row.get(4)?,
        status: row.get(5)?,
        resolution_code: row.get(6)?,
        refunded_units: row.get(7)?,
        refundable_units: 0,
        version: row.get(8)?,
        created_at: row.get(9)?,
        resolved_at: row.get(10)?,
        service_name: row.get(11)?,
        buyer_note: row.get(12)?,
        seller_note: row.get(13)?,
        decision_note: row.get(14)?,
        reclaim: None,
        admin: None,
    })
}

fn view_tx(conn: &Connection, id: &str) -> Result<DisputeView, AppError> {
    let mut view = conn
        .query_row(
            &format!(
                "SELECT {VIEW_COLUMNS} FROM market_service_disputes d
                JOIN ({}) c ON c.id=d.contract_id WHERE d.id=?1",
                services_sql()
            ),
            params![id],
            read_view,
        )
        .optional()
        .map_err(db_error("read service dispute"))?
        .ok_or_else(|| AppError::NotFound("service dispute not found".into()))?;
    view.refundable_units = refund_capacity(&refundable_lots_tx(conn, id)?)?;
    if let Some(cap) = crate::client_market_termination::dispute_cap_tx(conn, id)? {
        view.refundable_units = view.refundable_units.min(cap);
    }
    let reclaim: Option<crate::client_market_termination::ReclaimContext> =
        crate::client_market_termination::dispute_context_tx(conn, id, &view.contract_id)?;
    view.reclaim = reclaim.map(|context| json!(context));
    Ok(view)
}

pub(crate) fn open_dispute_tx(
    conn: &Connection,
    contract_id: &str,
    buyer: &str,
    reason: &str,
    time: &str,
) -> Result<DisputeView, AppError> {
    validate_reason_code(reason)?;
    let (stored_buyer, provider, status): (String, String, String) = conn
        .query_row(
            "SELECT buyer_user_id, provider_user_id, status
             FROM market_platform_contracts WHERE id = ?1",
            params![contract_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(db_error("read disputed wallet contract"))?;
    if stored_buyer != buyer {
        return Err(AppError::Forbidden(
            "wallet contract belongs to another buyer".into(),
        ));
    }
    if matches!(
        status.as_str(),
        "pending_activation" | "activation_failed" | "trialing"
    ) {
        return Err(AppError::Conflict(
            "wallet contract has no paid service to dispute".into(),
        ));
    }
    let existing: Option<(String, String)> = conn
        .query_row(
            "SELECT id, reason_code FROM market_service_disputes
             WHERE contract_id = ?1 AND status = 'open'",
            params![contract_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(db_error("read open service dispute"))?;
    if let Some((id, stored_reason)) = existing {
        if stored_reason != reason {
            return Err(AppError::Conflict("service dispute is already open".into()));
        }
        return view_tx(conn, &id);
    }
    let previously_resolved: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM market_service_disputes
             WHERE contract_id = ?1 AND status = 'resolved')",
            params![contract_id],
            |row| row.get(0),
        )
        .map_err(db_error("read latest service dispute resolution"))?;
    // A partial refund may be supplemented without inventing new delivery.
    // A reviewed no-refund decision still requires new service evidence.
    // Keep earlier no-refund decisions protected even after a later partial
    // refund, which must not reopen already adjudicated older deliveries.
    // Taking the machine back is a new ground: no earlier review covered it.
    let latest_resolution: Option<String> = if is_reclaim(reason) {
        None
    } else {
        conn.query_row(
            "SELECT resolved_at FROM market_service_disputes
         WHERE contract_id = ?1 AND status = 'resolved' AND refunded_units = 0
         ORDER BY julianday(resolved_at) DESC, id DESC LIMIT 1",
            params![contract_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error("read protected service dispute resolution"))?
    };
    if let Some(resolved_at) = latest_resolution.as_deref() {
        let new_delivery: i64 = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM market_delivery_slices
                 WHERE contract_id = ?1 AND julianday(created_at) > julianday(?2))",
                params![contract_id, resolved_at],
                |row| row.get(0),
            )
            .map_err(db_error("check delivery after service dispute resolution"))?;
        if new_delivery == 0 {
            return Err(AppError::Conflict(
                "service dispute was already reviewed; new delivery is required to reopen it"
                    .into(),
            ));
        }
    }
    if previously_resolved {
        let outstanding: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM market_provider_earning_lots lot
             JOIN market_delivery_slices slice ON slice.id = lot.delivery_slice_id
             WHERE slice.contract_id = ?1
               AND lot.amount_units > lot.reversed_units + lot.commission_reversed_units
               AND (?2 IS NULL OR julianday(slice.created_at) > julianday(?2)))",
                params![contract_id, latest_resolution],
                |row| row.get(0),
            )
            .map_err(db_error("check remaining disputed service"))?;
        if !outstanding {
            return Err(AppError::Conflict(
                "service earnings were fully refunded; new delivery is required to reopen a dispute".into(),
            ));
        }
    }
    let id = Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO market_service_disputes
            (id, contract_id, buyer_user_id, provider_user_id, reason_code,
             status, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6)",
        params![id, contract_id, buyer, provider, reason, time],
    )
    .map_err(db_error("open service dispute"))?;
    conn.execute(
        "INSERT INTO market_service_dispute_lots (dispute_id, earning_lot_id)
         SELECT ?1, lot.id FROM market_provider_earning_lots lot
         JOIN market_delivery_slices slice ON slice.id = lot.delivery_slice_id
         WHERE slice.contract_id = ?2
           AND lot.amount_units - lot.reversed_units - lot.commission_reversed_units > 0
           AND (?3 IS NULL OR julianday(slice.created_at) > julianday(?3))",
        params![id, contract_id, latest_resolution],
    )
    .map_err(db_error("record earnings frozen by service dispute"))?;
    // Holds stack: a lot already held for another cause is registered too,
    // so resolving either cause alone never releases it early.
    // The system resolves its own payment at once, so nobody is told of a hold.
    let automatic = reason == RECLAIM_PAY;
    crate::market_finance::hold_dispute_earnings_tx(conn, &id, !automatic, time)?;
    conn.execute(
        "INSERT INTO market_finance_audit_events
            (id, actor_user_id, action, object_kind, object_id, reason_code, created_at)
         VALUES (?1, ?2, 'open', 'service_dispute', ?3, ?4, ?5)",
        params![
            Uuid::new_v4().to_string(),
            if automatic { "system" } else { buyer },
            id,
            reason,
            time
        ],
    )
    .map_err(db_error("audit service dispute opening"))?;
    view_tx(conn, &id)
}

// The list query reads JSON arrays in REFUNDABLE_COLUMNS order.
#[derive(Debug, Deserialize)]
struct RefundableLot {
    id: String,
    amount: i64,
    reversed: i64,
    unlocked: i64,
    held: i64,
    paid: i64,
    fee: i64,
    fee_reversed: i64,
    fee_unlocked: i64,
    converted: i64,
}

const REFUNDABLE_COLUMNS: &str = "lot.id, lot.amount_units, lot.reversed_units, lot.unlocked_units,
                    lot.held_units, lot.paid_units, lot.commission_units,
                    lot.commission_reversed_units, lot.commission_unlocked_units, lot.converted_units";

impl RefundableLot {
    fn read(row: &crate::db::Row<'_>) -> crate::db::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            amount: row.get(1)?,
            reversed: row.get(2)?,
            unlocked: row.get(3)?,
            held: row.get(4)?,
            paid: row.get(5)?,
            converted: row.get(9)?,
            fee: row.get(6)?,
            fee_reversed: row.get(7)?,
            fee_unlocked: row.get(8)?,
        })
    }
    fn net(&self) -> i64 {
        self.amount - self.fee
    }
    fn refunded_gross(&self) -> i64 {
        self.reversed + self.fee_reversed
    }
    fn split_refund(&self, gross: i64) -> (i64, i64) {
        let cumulative = self.refunded_gross() + gross;
        let total_fee = ((i128::from(cumulative) * i128::from(self.fee)
            + i128::from(self.amount / 2))
            / i128::from(self.amount)) as i64;
        let fee = total_fee - self.fee_reversed;
        (gross - fee, fee)
    }
    // Allocated/paid Provider net cannot be clawed back. Find the exact gross
    // capacity at the original split (including 0/100% and tiny rounding).
    fn refundable_gross(&self) -> i64 {
        let capacity = self.net() - self.reversed - self.held - self.paid - self.converted;
        let mut low = 0;
        let mut high = self.amount - self.refunded_gross();
        while low < high {
            let mid = low + (high - low) / 2 + (high - low) % 2;
            if self.split_refund(mid).0 <= capacity {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        low
    }
}

fn refund_capacity(lots: &[RefundableLot]) -> Result<i64, AppError> {
    lots.iter().try_fold(0_i64, |sum, lot| {
        sum.checked_add(lot.refundable_gross())
            .ok_or_else(|| AppError::Internal("service refund capacity overflow".into()))
    })
}

fn refundable_lots_tx(conn: &Connection, dispute_id: &str) -> Result<Vec<RefundableLot>, AppError> {
    let mut statement = conn
        .prepare(&format!(
            "SELECT {REFUNDABLE_COLUMNS}
             FROM market_service_dispute_lots scope
             JOIN market_provider_earning_lots lot ON lot.id = scope.earning_lot_id
             JOIN market_delivery_slices slice ON slice.id = lot.delivery_slice_id
             WHERE scope.dispute_id = ?1
             ORDER BY slice.ended_at DESC, lot.id DESC"
        ))
        .map_err(db_error("prepare service refund lots"))?;
    statement
        .query_map(params![dispute_id], RefundableLot::read)
        .map_err(db_error("query service refund lots"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error("read service refund lots"))
}

/// What each contract's earnings could still return to its buyer, platform fee
/// included. One read for all of them.
pub(crate) fn refundable_by_contract_tx(
    conn: &Connection,
    contracts: &[&str],
) -> Result<std::collections::HashMap<String, i64>, AppError> {
    let mut totals = std::collections::HashMap::new();
    if contracts.is_empty() {
        return Ok(totals);
    }
    let mut statement = conn
        .prepare(&format!(
            "SELECT {REFUNDABLE_COLUMNS}, slice.contract_id
             FROM json_each(?1) ids
             CROSS JOIN market_delivery_slices slice ON slice.contract_id = ids.value
             JOIN market_provider_earning_lots lot ON lot.delivery_slice_id = slice.id"
        ))
        .map_err(db_error("prepare contract refund capacity"))?;
    let rows = statement
        .query_map(params![serde_json::json!(contracts).to_string()], |row| {
            Ok((row.get::<_, String>(10)?, RefundableLot::read(row)?))
        })
        .map_err(db_error("query contract refund capacity"))?;
    for row in rows {
        let (contract, lot) = row.map_err(db_error("read contract refund capacity"))?;
        let total: &mut i64 = totals.entry(contract).or_default();
        *total = total
            .checked_add(lot.refundable_gross())
            .ok_or_else(|| AppError::Internal("contract refund capacity overflow".into()))?;
    }
    Ok(totals)
}

pub(crate) fn resolve_dispute_tx(
    conn: &Connection,
    dispute_id: &str,
    owner: &str,
    expected_version: i64,
    resolution: &str,
    refund_units: i64,
    time: &str,
) -> Result<DisputeView, AppError> {
    validate_reason_code(resolution)?;
    if refund_units < 0
        || (refund_units > 0 && refund_units % crate::market_common::MONEY_UNITS_PER_MINOR != 0)
    {
        return Err(AppError::BadRequest(
            "service refund must use exact USD cents".into(),
        ));
    }
    let dispute = view_tx(conn, dispute_id)?;
    if dispute.status != "open" || dispute.version != expected_version {
        return Err(AppError::Conflict("service dispute version changed".into()));
    }
    crate::market_reconcile::ensure_contract_finance_safe_tx(conn, &dispute.contract_id)?;
    let cap = crate::client_market_termination::dispute_cap_tx(conn, dispute_id)?;
    if cap.is_some_and(|cap| refund_units > cap) {
        return Err(AppError::coded_conflict(
            "SERVICE_DISPUTE_ABOVE_RECLAIM_CAP",
            "the award is above the agreed compensation for an early reclaim",
            serde_json::json!({}),
        ));
    }
    let lots = refundable_lots_tx(conn, dispute_id)?;
    let refundable = lots.iter().try_fold(0_i64, |sum, lot| {
        let amount = lot.refundable_gross();
        sum.checked_add(amount)
            .ok_or_else(|| AppError::Internal("service refundable balance overflow".into()))
    })?;
    if refund_units > refundable {
        return Err(AppError::Conflict(
            "service adjustment requires Owner review: original Provider net is allocated, paid, or converted; cancel a pending payout or arrange recovery first".into(),
        ));
    }
    let mut left = refund_units;
    for lot in lots {
        if left == 0 {
            break;
        }
        if !crate::market_commission::lot_evidence_valid_tx(conn, &lot.id)? {
            return Err(AppError::Conflict(
                "service commission evidence requires Owner review".into(),
            ));
        }
        let taken = left.min(lot.refundable_gross());
        let (net_taken, fee_taken) = lot.split_refund(taken);
        let pending = lot.net() - lot.reversed - lot.unlocked;
        let available = lot.unlocked - lot.held - lot.paid - lot.converted;
        let from_pending = net_taken.min(pending);
        let from_available = (net_taken - from_pending).min(available);
        let fee_pending = lot.fee - lot.fee_reversed - lot.fee_unlocked;
        let fee_from_pending = fee_taken.min(fee_pending);
        let fee_from_revenue = fee_taken - fee_from_pending;
        if taken == 0 {
            continue;
        }
        if from_pending > 0 {
            let journal = credit_wallet_from_liability_tx(
                conn,
                &dispute.buyer_user_id,
                from_pending,
                "provider_pending",
                &dispute.provider_user_id,
                "service_dispute",
                dispute_id,
                &format!("refund_pending:{}", lot.id),
                time,
            )?;
            if !journal.inserted {
                return Err(AppError::Internal(
                    "service refund journal already exists".into(),
                ));
            }
        }
        if from_available > 0 {
            let journal = credit_wallet_from_liability_tx(
                conn,
                &dispute.buyer_user_id,
                from_available,
                "provider_available",
                &dispute.provider_user_id,
                "service_dispute",
                dispute_id,
                &format!("refund_available:{}", lot.id),
                time,
            )?;
            if !journal.inserted {
                return Err(AppError::Internal(
                    "service refund journal already exists".into(),
                ));
            }
        }
        for (fee, kind, action) in [
            (
                fee_from_pending,
                "platform_commission_pending",
                "refund_commission_pending",
            ),
            (
                fee_from_revenue,
                "platform_commission_revenue",
                "refund_commission_revenue",
            ),
        ] {
            if fee == 0 {
                continue;
            }
            let journal = credit_wallet_from_liability_tx(
                conn,
                &dispute.buyer_user_id,
                fee,
                kind,
                &lot.id,
                "service_dispute",
                dispute_id,
                &format!("{action}:{}", lot.id),
                time,
            )?;
            if !journal.inserted {
                return Err(AppError::Internal(
                    "commission refund journal already exists".into(),
                ));
            }
        }
        let changed = conn
            .execute(
                "UPDATE market_provider_earning_lots
                 SET reversed_units = reversed_units + ?2,
                     unlocked_units = unlocked_units - ?3,
                     commission_reversed_units = commission_reversed_units + ?9,
                     commission_unlocked_units = commission_unlocked_units - ?10
                 WHERE id = ?1 AND amount_units = ?4 AND reversed_units = ?5
                   AND unlocked_units = ?6 AND held_units = ?7 AND paid_units = ?8
                   AND disputed = 1 AND converted_units = ?11",
                params![
                    lot.id,
                    net_taken,
                    from_available,
                    lot.amount,
                    lot.reversed,
                    lot.unlocked,
                    lot.held,
                    lot.paid,
                    fee_taken,
                    fee_from_revenue,
                    lot.converted
                ],
            )
            .map_err(db_error("reverse disputed Provider earning"))?;
        if changed != 1 {
            return Err(AppError::Conflict(
                "service earning changed during refund".into(),
            ));
        }
        conn.execute(
            "INSERT INTO market_commission_refunds VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![dispute_id, lot.id, taken, net_taken, fee_taken, time],
        )
        .map_err(db_error("record service refund allocation"))?;
        left -= taken;
    }
    if left != 0 {
        return Err(AppError::Internal("service refund allocation drift".into()));
    }
    let changed = conn
        .execute(
            "UPDATE market_service_disputes
             SET status = 'resolved', resolution_code = ?2, refunded_units = ?3,
                 resolved_at = ?4, version = version + 1
             WHERE id = ?1 AND status = 'open' AND version = ?5",
            params![dispute_id, resolution, refund_units, time, expected_version],
        )
        .map_err(db_error("resolve service dispute"))?;
    if changed != 1 {
        return Err(AppError::Conflict("service dispute version changed".into()));
    }
    crate::client_market_termination::resolved_tx(conn, dispute_id, refund_units, time)?;
    let released = crate::market_finance::release_holds_tx(
        conn, "dispute", dispute_id, owner, resolution, time,
    )?;
    if dispute.reason_code != RECLAIM_PAY {
        crate::market_finance::notify_released_tx(conn, "dispute", dispute_id, &released, time)?;
    }
    conn.execute(
        "INSERT INTO market_finance_audit_events
            (id, actor_user_id, action, object_kind, object_id, reason_code, created_at)
         VALUES (?1, ?2, 'resolve', 'service_dispute', ?3, ?4, ?5)",
        params![
            Uuid::new_v4().to_string(),
            owner,
            dispute_id,
            resolution,
            time
        ],
    )
    .map_err(db_error("audit service dispute resolution"))?;
    view_tx(conn, dispute_id)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpenRequest {
    reason_code: String,
    note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteRequest {
    note: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Side {
    Buyer,
    Seller,
}

#[derive(Deserialize)]
struct ListQuery {
    side: Option<Side>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResolveRequest {
    expected_version: i64,
    resolution_code: String,
    refund_amount_minor: i64,
    note: Option<String>,
}

fn checked_note(raw: &str) -> Result<&str, AppError> {
    let note = raw.trim();
    if !(5..=1000).contains(&note.chars().count()) {
        return Err(AppError::BadRequest(
            "a statement must be 5–1000 characters".into(),
        ));
    }
    Ok(note)
}

fn open_request_tx(
    conn: &Connection,
    id: &str,
    buyer: &str,
    request: &OpenRequest,
    time: &str,
) -> Result<DisputeView, AppError> {
    if is_reclaim(&request.reason_code) {
        return Err(AppError::BadRequest(
            "this dispute is opened from the rental's end record".into(),
        ));
    }
    let note = request.note.as_deref().map(checked_note).transpose()?;
    let mut result = open_dispute_tx(conn, id, buyer, &request.reason_code, time)?;
    if let Some(note) = note.filter(|_| result.buyer_note.is_empty()) {
        conn.execute(
            "UPDATE market_service_disputes SET buyer_note=?2 WHERE id=?1 AND buyer_note=''",
            params![result.id, note],
        )?;
        result.buyer_note = note.to_owned();
    }
    Ok(result)
}

fn write_note_tx(
    conn: &Connection,
    id: &str,
    user: &str,
    note: &str,
) -> Result<DisputeView, AppError> {
    let mut d = view_tx(conn, id)?;
    let (column, field) = if user == d.buyer_user_id {
        ("buyer_note", &mut d.buyer_note)
    } else if user == d.provider_user_id {
        ("seller_note", &mut d.seller_note)
    } else {
        return Err(AppError::NotFound("service dispute not found".into()));
    };
    if d.status != "open" || d.reason_code == RECLAIM_PAY {
        return Err(AppError::coded_conflict(
            "SERVICE_DISPUTE_NOTE_CLOSED",
            "this dispute is closed to statements",
            json!({}),
        ));
    }
    let note = checked_note(note)?;
    if conn.execute(
        &format!(
            "UPDATE market_service_disputes SET {column}=?2
        WHERE id=?1 AND status='open' AND {column}=''"
        ),
        params![id, note],
    )? != 1
    {
        return Err(AppError::coded_conflict(
            "SERVICE_DISPUTE_NOTE_EXISTS",
            "you have already submitted a statement",
            json!({}),
        ));
    }
    *field = note.to_owned();
    Ok(d)
}

fn decide_tx(
    conn: &Connection,
    id: &str,
    owner: &str,
    request: &ResolveRequest,
    time: &str,
) -> Result<DisputeView, AppError> {
    let note = request.note.as_deref().map(checked_note).transpose()?;
    let units = if request.refund_amount_minor == 0 {
        0
    } else {
        units_from_minor(request.refund_amount_minor)?
    };
    if (request.resolution_code == "refund" && units == 0)
        || (request.resolution_code == "no_refund" && units > 0)
    {
        return Err(AppError::BadRequest(
            "refund amount does not match the decision".into(),
        ));
    }
    let mut result = resolve_dispute_tx(
        conn,
        id,
        owner,
        request.expected_version,
        &request.resolution_code,
        units,
        time,
    )?;
    if let Some(note) = note {
        conn.execute(
            "UPDATE market_service_disputes SET decision_note=?2 WHERE id=?1",
            params![id, note],
        )?;
        result.decision_note = note.to_owned();
    }
    Ok(result)
}

pub fn router() -> Router<ServerState> {
    Router::new()
        .route(
            "/v1/market-wallet/contracts/:id/disputes",
            post(open_dispute),
        )
        .route("/v1/market-wallet/service-disputes", get(list_disputes))
        .route(
            "/v1/market-wallet/service-disputes/:id/note",
            post(write_note),
        )
        .route(
            "/v1/admin/market-finance/service-disputes",
            get(list_owner_disputes),
        )
        .route(
            "/v1/admin/market-finance/service-disputes/:id/resolve",
            post(resolve_dispute),
        )
}

const OWNER_DISPUTE_REFUND_MINOR: i64 = 5_000;

async fn open_dispute(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<OpenRequest>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = require_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin service dispute"))?;
    let time = now();
    let result = open_request_tx(&tx, &id, &session.user_id, &request, &time)?;
    crate::market_notifications::owner_signal_tx(
        &tx,
        "dispute_opened",
        "service_dispute",
        &result.id,
        serde_json::json!({ "contractId": result.contract_id, "reason": result.reason_code }),
        &time,
        false,
    )?;
    tx.commit().map_err(db_error("commit service dispute"))?;
    Ok((no_store(), Json(result)))
}

async fn write_note(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<NoteRequest>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = require_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    let result = crate::market_common::atomic(&conn, |tx| {
        write_note_tx(tx, &id, &session.user_id, &request.note)
    })?;
    Ok((no_store(), Json(result)))
}

enum Scope<'a> {
    Buyer(&'a str),
    Seller(&'a str),
    Owner,
}

fn disputes_tx(conn: &Connection, scope: Scope<'_>) -> Result<Vec<DisputeView>, AppError> {
    let (filter, args) = match scope {
        Scope::Buyer(id) => (
            "d.buyer_user_id=?1 ORDER BY d.created_at DESC,d.id DESC LIMIT 50",
            params![id],
        ),
        // Every active hold must have a destination, even for a busy seller.
        Scope::Seller(id) => (
            "d.provider_user_id=?1 AND (d.status='open' OR d.id IN (
            SELECT id FROM market_service_disputes WHERE provider_user_id=?1 AND status='resolved'
            ORDER BY created_at DESC,id DESC LIMIT 50))
            ORDER BY d.status,d.created_at DESC,d.id DESC",
            params![id],
        ),
        Scope::Owner => (
            "d.status='open' ORDER BY d.created_at,d.id LIMIT 200",
            params![],
        ),
    };
    // Sum independent sources separately so each period and refund counts once.
    let owner = matches!(scope, Scope::Owner);
    let (users, facts) = if owner {
        ("LEFT JOIN users buyer ON buyer.id=d.buyer_user_id
          LEFT JOIN users seller ON seller.id=d.provider_user_id",
         ",buyer.email_normalized,seller.email_normalized,
          COALESCE(c.activated_at,c.paid_started_at,c.created_at),
          COALESCE((SELECT sum(amount_units) FROM market_platform_periods WHERE contract_id=c.id),0)
            + COALESCE((SELECT sum(amount_units) FROM market_usage_posting_batches WHERE contract_id=c.id),0),
          COALESCE((SELECT sum(refunded_units) FROM market_platform_periods WHERE contract_id=c.id),0)
            + COALESCE((SELECT sum(refunded_units) FROM market_service_disputes
                        WHERE buyer_user_id=d.buyer_user_id AND contract_id=c.id),0)")
    } else {
        ("", "")
    };
    // One snapshot. Keep each lot's exact split and avoid repeating the notes for every hour.
    let mut statement = conn.prepare(&format!(
        "SELECT {VIEW_COLUMNS},
          (SELECT json_group_array(json_array({REFUNDABLE_COLUMNS}))
           FROM market_service_dispute_lots scope
           JOIN market_provider_earning_lots lot ON lot.id=scope.earning_lot_id
           JOIN market_delivery_slices slice ON slice.id=lot.delivery_slice_id
           WHERE scope.dispute_id=d.id),
          w.termination_id,w.dispute_id IS d.id,w.cap_units,w.contest_until IS NOT NULL,t.claim
          {facts}
         FROM market_service_disputes d JOIN ({}) c ON c.id=d.contract_id
         {users}
         LEFT JOIN client_reclaim_compensations w ON w.contract_id=d.contract_id AND
          (w.dispute_id=d.id OR (w.dispute_id IS NULL AND w.state IN ('pending','contested') AND d.status='open'))
         LEFT JOIN client_market_terminations t ON t.id=w.termination_id
         WHERE {filter}",
        services_sql()
    ))?;
    let rows = statement.query_map(args, |r| {
        let mut d = read_view(r)?;
        if owner {
            d.admin = Some(json!({
                "buyerUserId": d.buyer_user_id,
                "providerUserId": d.provider_user_id,
                "buyerEmail": r.get::<_, Option<String>>(21)?,
                "sellerEmail": r.get::<_, Option<String>>(22)?,
                "startedAt": r.get::<_, String>(23)?,
                "paidUnits": r.get::<_, i64>(24)?.to_string(),
                "totalRefundedUnits": r.get::<_, i64>(25)?.to_string(),
            }));
        }
        let reclaim = match r.get::<_, Option<String>>(16)? {
            Some(id) => Some((
                id,
                r.get::<_, bool>(17)?,
                r.get::<_, i64>(18)?,
                r.get::<_, bool>(19)?,
                r.get::<_, String>(20)?,
            )),
            None => None,
        };
        Ok((d, r.get::<_, String>(15)?, reclaim))
    })?;
    rows.map(|row| {
        let (mut d, lots, reclaim) = row?;
        let lots: Vec<RefundableLot> = serde_json::from_str(&lots)
            .map_err(|e| AppError::Internal(format!("read dispute lots: {e}")))?;
        d.refundable_units = refund_capacity(&lots)?;
        if let Some((id, deciding, mut cap, violation, note)) = reclaim {
            if deciding {
                d.refundable_units = d.refundable_units.min(cap);
                cap = crate::market_common::floor_minor_units(d.refundable_units)
                    * crate::market_common::MONEY_UNITS_PER_MINOR;
            }
            d.reclaim = Some(json!({
                "terminationId": id, "state": if deciding { "deciding" } else { "waiting" },
                "capUnits": cap.to_string(), "violation": violation, "sellerNote": note,
            }));
        }
        Ok(d)
    })
    .collect()
}

async fn list_disputes(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = require_session(&state, &headers).await?;
    let scope = match query.side.unwrap_or(Side::Buyer) {
        Side::Buyer => Scope::Buyer(&session.user_id),
        Side::Seller => Scope::Seller(&session.user_id),
    };
    let conn = state.store.conn.lock().await;
    Ok((no_store(), Json(disputes_tx(&conn, scope)?)))
}

async fn list_owner_disputes(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    crate::api::require_admin_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    Ok((no_store(), Json(disputes_tx(&conn, Scope::Owner)?)))
}

async fn resolve_dispute(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<ResolveRequest>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = crate::market_finance_auth::write_admin_session(&state, &headers).await?;
    // Admins handle routine disputes; larger refunds move Owner money.
    if request.refund_amount_minor > OWNER_DISPUTE_REFUND_MINOR
        && !crate::api::is_finance_owner(&state.config, &session.email)
    {
        return Err(AppError::Forbidden(
            "refunds above $50 require the Router owner".into(),
        ));
    }
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin service dispute resolution"))?;
    crate::market_finance_auth::require_live_session_tx(
        &tx,
        &session,
        &crate::market_wallet::now(),
    )?;
    let result = decide_tx(&tx, &id, &session.user_id, &request, &now())?;
    crate::market_notifications::enqueue_user_notification_tx(
        &tx,
        "buyer",
        &result.buyer_user_id,
        "dispute_resolved",
        "service_dispute",
        &result.id,
        &format!("dispute_resolved:{}", result.id),
        serde_json::json!({
            "contractId": result.contract_id,
            "status": result.resolution_code,
            "amountMinor": request.refund_amount_minor,
        }),
        &now(),
    )?;
    tx.commit()
        .map_err(db_error("commit service dispute resolution"))?;
    Ok((no_store(), Json(result)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market_finance::{
        provider_summary_tx, record_monthly_delivery_tx, unlock_due_earnings_tx,
    };
    use crate::market_platform_contracts::{
        BillingModel, PrepareContract, activate_contract_tx, prepare_contract_tx,
    };
    use crate::market_wallet::{credit_verified_topup_tx, reconcile_wallet_tx, wallet_snapshot_tx};
    use serde_json::json;

    const AT: &str = "2026-10-02T00:00:00+00:00";

    fn setup() -> (Connection, String) {
        let conn = crate::test_support::database().unwrap();
        let id = seed(&conn);
        (conn, id)
    }

    fn seed(conn: &Connection) -> String {
        let time = "2026-10-01T00:00:00+00:00";
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        credit_verified_topup_tx(&tx, "buyer", "topup", 1000, "receipt", time).unwrap();
        let contract_id = prepare_contract_tx(
            &tx,
            &PrepareContract {
                trial_only: false,
                product_kind: "share",
                product_ref: "share-subscription",
                trial_scope_ref: "share",
                quote_id: "quote",
                buyer_user_id: "buyer",
                provider_user_id: "provider",
                offer_revision: 1,
                billing_model: BillingModel::CalendarMonth,
                price_minor: 500,
                auto_renew: false,
                trial_seconds: 0,
                trial_allowance_seconds: 0,
            },
            time,
        )
        .unwrap();
        activate_contract_tx(&tx, &contract_id, time, time).unwrap();
        let (period_id, debit_id, debited_at): (String, String, String) = tx.query_row(
            "SELECT id, debit_journal_id, debited_at FROM market_platform_periods WHERE contract_id = ?1",
            params![contract_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap();
        record_monthly_delivery_tx(
            &tx,
            "share",
            &contract_id,
            &period_id,
            "delivered",
            "buyer",
            "provider",
            time,
            "2026-10-01T00:00:01+00:00",
            100 * 86_400,
            &debit_id,
            &debited_at,
            time,
        )
        .unwrap();
        tx.commit().unwrap();
        contract_id
    }

    fn open(
        conn: &Connection,
        contract: &str,
        note: Option<&str>,
    ) -> Result<DisputeView, AppError> {
        let mut body = json!({"reasonCode": "service_quality"});
        if let Some(note) = note {
            body["note"] = json!(note);
        }
        open_request_tx(
            conn,
            contract,
            "buyer",
            &serde_json::from_value(body).unwrap(),
            AT,
        )
    }

    fn conflict(result: Result<DisputeView, AppError>, expected: &str) {
        let error = result.unwrap_err();
        assert_eq!(error.code(), Some(expected));
        assert!(matches!(
            error,
            AppError::Coded {
                status: axum::http::StatusCode::CONFLICT,
                ..
            }
        ));
    }

    #[test]
    fn statements_are_once_per_party_and_retries_keep_the_first() {
        let (c, contract) = setup();
        let d = open(&c, &contract, Some("  连不上\n超时  ")).unwrap();
        assert_eq!(d.buyer_note, "连不上\n超时");
        let replay = open(&c, &contract, Some("不能覆盖原说明")).unwrap();
        assert_eq!((replay.id, replay.buyer_note), (d.id.clone(), d.buyer_note));
        assert!(matches!(
            write_note_tx(&c, &d.id, "other", "我不是当事人"),
            Err(AppError::NotFound(_))
        ));
        let reply = write_note_tx(&c, &d.id, "provider", "已检查过网络").unwrap();
        assert_eq!(reply.seller_note, "已检查过网络");
        for actor in ["buyer", "provider"] {
            conflict(
                write_note_tx(&c, &d.id, actor, "尝试再写一次"),
                "SERVICE_DISPUTE_NOTE_EXISTS",
            );
        }
        assert_eq!(view_tx(&c, &d.id).unwrap().seller_note, reply.seller_note);
    }

    #[test]
    fn legacy_requests_can_add_a_statement_once_by_retry_or_by_note() {
        for retry in [false, true] {
            let (c, contract) = setup();
            let d = open(&c, &contract, None).unwrap();
            assert!(d.buyer_note.is_empty());
            let note = "中".repeat(1000);
            let added = if retry {
                open(&c, &contract, Some(&note))
            } else {
                write_note_tx(&c, &d.id, "buyer", &note)
            }
            .unwrap();
            assert_eq!(added.id, d.id);
            assert_eq!(added.buyer_note, note);
            conflict(
                write_note_tx(&c, &d.id, "buyer", "第二次不能写"),
                "SERVICE_DISPUTE_NOTE_EXISTS",
            );
        }
    }

    #[test]
    fn validate_trimmed_character_count_for_all_three_notes() {
        let (c, contract) = setup();
        let invalid = [" 四个汉字 ".to_string(), "字".repeat(1001), String::new()];
        for note in &invalid {
            assert!(matches!(
                open(&c, &contract, Some(note)),
                Err(AppError::BadRequest(_))
            ));
        }
        let d = open(&c, &contract, Some("五个汉字呀")).unwrap();
        for note in &invalid {
            assert!(matches!(
                write_note_tx(&c, &d.id, "provider", note),
                Err(AppError::BadRequest(_))
            ));
            assert!(matches!(
                decide_tx(&c, &d.id, "owner", &decision(0, Some(note)), AT),
                Err(AppError::BadRequest(_))
            ));
        }
        assert_eq!(
            write_note_tx(&c, &d.id, "provider", "五个汉字呀")
                .unwrap()
                .seller_note,
            "五个汉字呀"
        );
    }

    #[test]
    fn explicit_decisions_must_match_the_amount() {
        let (c, contract) = setup();
        let d = open(&c, &contract, None).unwrap();
        for (minor, code) in [(0, "refund"), (1, "no_refund")] {
            let mut request = decision(minor, Some("处理金额和选项应一致"));
            request.resolution_code = code.into();
            assert!(matches!(
                decide_tx(&c, &d.id, "owner", &request, AT),
                Err(AppError::BadRequest(_))
            ));
        }
        assert_eq!(view_tx(&c, &d.id).unwrap().status, "open");
    }

    #[test]
    fn only_contested_reclaims_allow_statements_and_only_while_open() {
        for reason in [RECLAIM_PAY, RECLAIM_CONTEST] {
            let (c, contract) = setup();
            let d = open_dispute_tx(&c, &contract, "buyer", reason, AT).unwrap();
            if reason == RECLAIM_PAY {
                for actor in ["buyer", "provider"] {
                    conflict(
                        write_note_tx(&c, &d.id, actor, "这是自动补偿"),
                        "SERVICE_DISPUTE_NOTE_CLOSED",
                    );
                }
            } else {
                let added = write_note_tx(&c, &d.id, "buyer", "没有违规操作").unwrap();
                assert_eq!(added.buyer_note, "没有违规操作");
                conflict(
                    write_note_tx(&c, &d.id, "buyer", "第二次不能写"),
                    "SERVICE_DISPUTE_NOTE_EXISTS",
                );
            }
        }
        let (c, contract) = setup();
        let d = open(&c, &contract, None).unwrap();
        decide_tx(&c, &d.id, "owner", &decision(0, Some("服务记录正常")), AT).unwrap();
        for actor in ["buyer", "provider"] {
            conflict(
                write_note_tx(&c, &d.id, actor, "已经裁定了呀"),
                "SERVICE_DISPUTE_NOTE_CLOSED",
            );
        }
    }

    fn decision(minor: i64, note: Option<&str>) -> ResolveRequest {
        let mut body = json!({"expectedVersion":1, "refundAmountMinor":minor,
            "resolutionCode": if minor == 0 { "no_refund" } else { "refund" }});
        if let Some(note) = note {
            body["note"] = json!(note);
        }
        serde_json::from_value(body).unwrap()
    }

    #[test]
    fn a_failed_decision_or_note_write_leaves_no_refund_or_reason() {
        let (c, contract) = setup();
        let d = open(&c, &contract, None).unwrap();
        let before = wallet_snapshot_tx(&c, "buyer").unwrap().posted_units;
        c.execute_batch(
            "CREATE TRIGGER reject_reason BEFORE UPDATE OF decision_note
            ON market_service_disputes BEGIN SELECT RAISE(ABORT, 'fail note'); END;",
        )
        .unwrap();
        for minor in [101, 50] {
            {
                let tx = c.transaction().unwrap();
                assert!(
                    decide_tx(
                        &tx,
                        &d.id,
                        "owner",
                        &decision(minor, Some("只退故障时段")),
                        AT
                    )
                    .is_err()
                );
            }
            let unchanged = view_tx(&c, &d.id).unwrap();
            assert_eq!(unchanged.status, "open");
            assert!(unchanged.decision_note.is_empty());
            assert_eq!(unchanged.refunded_units, 0);
            assert_eq!(
                wallet_snapshot_tx(&c, "buyer").unwrap().posted_units,
                before
            );
            assert_eq!(
                crate::market_provider_finance::checked_holds(&c, "provider").len(),
                1
            );
        }
    }

    #[test]
    fn a_reason_changes_no_money_and_both_parties_see_it() {
        let run = |note: Option<&str>| {
            let (c, contract) = setup();
            let d = open(&c, &contract, None).unwrap();
            let tx = c.transaction().unwrap();
            let mut request = decision(50, note);
            if note.is_none() {
                request.resolution_code = "partial_refund".into();
            }
            let result = decide_tx(&tx, &d.id, "owner", &request, AT).unwrap();
            tx.commit().unwrap();
            for scope in [Scope::Buyer("buyer"), Scope::Seller("provider")] {
                let items = disputes_tx(&c, scope).unwrap();
                assert_eq!(items[0].decision_note, note.unwrap_or_default());
            }
            let holds = crate::market_provider_finance::checked_holds(&c, "provider");
            assert!(holds.is_empty());
            reconcile_wallet_tx(&c, "buyer").unwrap();
            (
                result.refunded_units,
                wallet_snapshot_tx(&c, "buyer").unwrap().posted_units,
                json!(provider_summary_tx(&c, "provider").unwrap()),
                holds,
            )
        };
        let original = run(None);
        assert_eq!(original.0, 50 * 86_400);
        assert_eq!(run(Some("只退故障时段")), original);
    }

    #[test]
    fn client_lists_keep_identities_private_and_count_rent_and_reclaim_refunds_once() {
        let c = crate::client_market_termination::paid_reclaim();
        c.execute("UPDATE online_client_leases SET host_label='北区主机'", [])
            .unwrap();
        let auto = disputes_tx(&c, Scope::Buyer("buyer")).unwrap().remove(0);
        assert_eq!(auto.reason_code, RECLAIM_PAY);
        let original = view_tx(&c, &auto.id).unwrap();
        assert_eq!(auto.reclaim, original.reclaim);
        assert_eq!(auto.refundable_units, original.refundable_units);
        let d = open(&c, &auto.contract_id, Some("经常无法登录")).unwrap();
        let reply = write_note_tx(&c, &d.id, "provider", "故障已经修复").unwrap();
        let private = |view: &DisputeView| {
            let wire = json!(view);
            assert_eq!(wire["serviceName"], "北区主机");
            for key in [
                "buyerUserId",
                "providerUserId",
                "sellerUserId",
                "buyerEmail",
                "sellerEmail",
                "providerEmail",
            ] {
                assert!(wire.get(key).is_none());
            }
            assert!(!wire.to_string().contains("\"provider\""));
            assert!(!wire.to_string().contains("\"buyer\""));
            assert!(!wire.to_string().contains("@example.test"));
        };
        private(&d);
        private(&reply);
        for scope in [Scope::Buyer("buyer"), Scope::Seller("provider")] {
            let items = disputes_tx(&c, scope).unwrap();
            assert_eq!(items.len(), 2);
            for item in &items {
                private(item);
            }
            assert_eq!(items[0].buyer_note, d.buyer_note);
            assert_eq!(items[0].seller_note, reply.seller_note);
        }
        for user in ["buyer", "another-seller"] {
            assert!(disputes_tx(&c, Scope::Seller(user)).unwrap().is_empty());
        }
        let admin = json!(disputes_tx(&c, Scope::Owner).unwrap());
        assert_eq!(admin.as_array().unwrap().len(), 1);
        let item = &admin[0];
        assert_eq!(item["serviceName"], "北区主机");
        assert_eq!(item["buyerEmail"], "buyer@example.test");
        assert_eq!(item["sellerEmail"], "provider@example.test");
        assert_eq!(item["buyerNote"], d.buyer_note);
        assert_eq!(item["sellerNote"], reply.seller_note);
        assert_eq!(item["startedAt"], "2026-01-01T00:00:00+00:00");
        assert_eq!(item["paidUnits"], (10000_i64 * 86_400).to_string());
        assert_eq!(item["totalRefundedUnits"], (6000_i64 * 86_400).to_string());
        assert_eq!(item["refundableUnits"], (4000_i64 * 86_400).to_string());
        let holds = crate::market_provider_finance::checked_holds(&c, "provider");
        assert_eq!(holds.len(), 1);
        assert_eq!(holds[0]["label"], "北区主机");
        assert_eq!(holds[0]["reasonRef"], d.id);
        assert_eq!(holds[0]["heldUnits"], (3600_i64 * 86_400).to_string());
    }

    #[test]
    fn upgrading_an_old_dispute_leaves_all_notes_empty() {
        let c = Connection::open_in_memory().unwrap();
        crate::schema::install_previous_for_test(&c);
        let contract = seed(&c);
        c.execute(
            "INSERT INTO market_service_disputes
            (id,contract_id,buyer_user_id,provider_user_id,reason_code,status,created_at)
            VALUES ('old',?1,'buyer','provider','service_quality','open',?2)",
            params![contract, AT],
        )
        .unwrap();
        crate::schema::apply(&c).unwrap();
        let d = view_tx(&c, "old").unwrap();
        assert!(d.buyer_note.is_empty() && d.seller_note.is_empty() && d.decision_note.is_empty());
        for column in ["buyer_note", "seller_note", "decision_note"] {
            assert!(
                c.execute(
                    &format!("UPDATE market_service_disputes SET {column}=?1"),
                    params!["字".repeat(1001)]
                )
                .is_err()
            );
        }
    }

    #[test]
    fn dispute_refunds_only_unpaid_earning_and_is_idempotent() {
        let (conn, contract_id) = setup();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let time = "2026-10-02T00:00:00+00:00";
        assert!(open_dispute_tx(&tx, &contract_id, "other", "service_unavailable", time).is_err());
        let dispute =
            open_dispute_tx(&tx, &contract_id, "buyer", "service_unavailable", time).unwrap();
        assert_eq!(dispute.refundable_units, 100 * 86_400);
        let replay =
            open_dispute_tx(&tx, &contract_id, "buyer", "service_unavailable", time).unwrap();
        assert_eq!(dispute.id, replay.id);
        assert!(open_dispute_tx(&tx, &contract_id, "buyer", "other_reason", time).is_err());
        assert_eq!(
            provider_summary_tx(&tx, "provider").unwrap().pending_units,
            100 * 86_400
        );
        let resolved = resolve_dispute_tx(
            &tx,
            &dispute.id,
            "owner",
            1,
            "partial_refund",
            50 * 86_400,
            time,
        )
        .unwrap();
        assert_eq!(resolved.refunded_units, 50 * 86_400);
        assert_eq!(resolved.refundable_units, 50 * 86_400);
        assert!(
            resolve_dispute_tx(
                &tx,
                &dispute.id,
                "owner",
                1,
                "partial_refund",
                50 * 86_400,
                time
            )
            .is_err()
        );
        assert_eq!(
            provider_summary_tx(&tx, "provider").unwrap().pending_units,
            50 * 86_400
        );
        assert_eq!(
            wallet_snapshot_tx(&tx, "buyer").unwrap().posted_units,
            550 * 86_400
        );
        reconcile_wallet_tx(&tx, "buyer").unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn matured_service_can_refund_available_earnings_but_not_payout_allocations() {
        let (conn, contract_id) = setup();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let time = "2026-10-09T00:00:00+00:00";
        unlock_due_earnings_tx(&tx, time, 10).unwrap();
        let dispute = open_dispute_tx(&tx, &contract_id, "buyer", "service_quality", time).unwrap();
        assert_eq!(dispute.refundable_units, 100 * 86_400);
        let lot_id: String = tx
            .query_row("SELECT id FROM market_provider_earning_lots", [], |row| {
                row.get(0)
            })
            .unwrap();
        // Simulate an already-reserved withdrawal with a balanced journal.
        crate::market_wallet::post_journal_tx(
            &tx,
            "test_payout",
            "reserved",
            "hold",
            "hold",
            &[
                crate::market_wallet::Posting {
                    kind: "provider_available",
                    subject_id: "provider",
                    signed_units: 40 * 86_400,
                },
                crate::market_wallet::Posting {
                    kind: "provider_held",
                    subject_id: "provider",
                    signed_units: -40 * 86_400,
                },
            ],
            time,
        )
        .unwrap();
        tx.execute(
            "UPDATE market_provider_earning_lots SET held_units = ?2 WHERE id = ?1",
            params![lot_id, 40 * 86_400],
        )
        .unwrap();
        assert_eq!(
            view_tx(&tx, &dispute.id).unwrap().refundable_units,
            60 * 86_400
        );
        assert!(
            resolve_dispute_tx(
                &tx,
                &dispute.id,
                "owner",
                1,
                "over_limit",
                61 * 86_400,
                time
            )
            .is_err()
        );
        let resolved = resolve_dispute_tx(
            &tx,
            &dispute.id,
            "owner",
            1,
            "partial_refund",
            60 * 86_400,
            time,
        )
        .unwrap();
        assert_eq!(resolved.refunded_units, 60 * 86_400);
        let summary = provider_summary_tx(&tx, "provider").unwrap();
        assert_eq!(summary.withdrawal_held_units, 40 * 86_400);
        assert_eq!(summary.available_units, 0);
        reconcile_wallet_tx(&tx, "buyer").unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn new_delivery_during_dispute_stays_frozen_until_resolution() {
        let (conn, contract_id) = setup();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let time = "2026-10-02T00:00:00+00:00";
        let dispute = open_dispute_tx(&tx, &contract_id, "buyer", "service_quality", time).unwrap();
        let (period_id, debit_id, debited_at): (String, String, String) = tx
            .query_row(
                "SELECT id, debit_journal_id, debited_at FROM market_platform_periods
                 WHERE contract_id = ?1",
                params![contract_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        let slice = record_monthly_delivery_tx(
            &tx,
            "share",
            &contract_id,
            &period_id,
            "delivered_during_dispute",
            "buyer",
            "provider",
            "2026-10-01T00:00:01+00:00",
            "2026-10-01T00:00:02+00:00",
            86_400,
            &debit_id,
            &debited_at,
            time,
        )
        .unwrap();
        let frozen: i64 = tx
            .query_row(
                "SELECT lot.disputed FROM market_provider_earning_lots lot
                 WHERE lot.delivery_slice_id = ?1",
                params![slice],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(frozen, 1);
        resolve_dispute_tx(&tx, &dispute.id, "owner", 1, "no_refund", 0, time).unwrap();
        let remaining: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM market_provider_earning_lots lot
                 JOIN market_delivery_slices slice ON slice.id = lot.delivery_slice_id
                 WHERE slice.contract_id = ?1 AND lot.disputed = 1",
                params![contract_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);
        tx.commit().unwrap();
    }

    #[test]
    fn resolved_dispute_cannot_repeatedly_freeze_the_same_delivery() {
        let (conn, contract_id) = setup();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let resolved_at = "2026-10-02T00:00:00+00:00";
        let dispute =
            open_dispute_tx(&tx, &contract_id, "buyer", "service_quality", resolved_at).unwrap();
        resolve_dispute_tx(&tx, &dispute.id, "owner", 1, "no_refund", 0, resolved_at).unwrap();
        assert!(matches!(
            open_dispute_tx(&tx, &contract_id, "buyer", "service_quality", resolved_at),
            Err(AppError::Conflict(_))
        ));
        let (period_id, debit_id, debited_at): (String, String, String) = tx
            .query_row(
                "SELECT id, debit_journal_id, debited_at FROM market_platform_periods
                 WHERE contract_id = ?1",
                params![contract_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        record_monthly_delivery_tx(
            &tx,
            "share",
            &contract_id,
            &period_id,
            "new_delivery_after_resolution",
            "buyer",
            "provider",
            "2026-10-01T00:00:01+00:00",
            "2026-10-01T00:00:02+00:00",
            86_400,
            &debit_id,
            &debited_at,
            "2026-10-03T00:00:00+00:00",
        )
        .unwrap();
        let reopened = open_dispute_tx(
            &tx,
            &contract_id,
            "buyer",
            "new_service_issue",
            "2026-10-03T00:00:01+00:00",
        )
        .unwrap();
        assert_ne!(reopened.id, dispute.id);
        assert_eq!(reopened.refundable_units, 86_400);
        let old_lot_frozen: i64 = tx
            .query_row(
                "SELECT lot.disputed FROM market_provider_earning_lots lot
                 JOIN market_delivery_slices slice ON slice.id = lot.delivery_slice_id
                 WHERE slice.contract_id = ?1 AND slice.source_id = 'delivered'",
                params![contract_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_lot_frozen, 0);
        tx.commit().unwrap();
    }

    #[test]
    fn resolving_dispute_does_not_release_an_existing_finance_case_hold() {
        let (conn, contract_id) = setup();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        crate::market_finance::hold_contract_earnings_tx(
            &tx,
            &contract_id,
            "cleanup_uncertain",
            "2026-10-02T00:00:00+00:00",
        )
        .unwrap();
        tx.execute(
            "INSERT INTO market_finance_reconciliation_cases
                (id, code, object_kind, object_id, status, created_at)
             VALUES ('case', 'wallet_cleanup_uncertain', 'platform_contract', ?1,
                     'open', '2026-10-02T00:00:00+00:00')",
            params![contract_id],
        )
        .unwrap();
        let dispute = open_dispute_tx(
            &tx,
            &contract_id,
            "buyer",
            "service_quality",
            "2026-10-02T00:00:00+00:00",
        )
        .unwrap();
        // The already-held lot is registered too: holds stack.
        let owned_lots: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM market_service_dispute_lots WHERE dispute_id = ?1",
                params![dispute.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(owned_lots, 1);
        resolve_dispute_tx(
            &tx,
            &dispute.id,
            "owner",
            1,
            "no_refund",
            0,
            "2026-10-02T01:00:00+00:00",
        )
        .unwrap();
        let held: i64 = tx
            .query_row(
                "SELECT disputed FROM market_provider_earning_lots",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(held, 1, "the cleanup hold outlives the dispute");
        // Closing the cleanup case releases the last hold.
        crate::market_reconcile::resolve_case_tx(
            &tx,
            "case",
            "owner",
            "cleanup_verified",
            "2026-10-03T00:00:00+00:00",
        )
        .unwrap();
        let held: i64 = tx
            .query_row(
                "SELECT disputed FROM market_provider_earning_lots",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(held, 0, "earnings are no longer frozen forever");
        tx.commit().unwrap();
    }
}
