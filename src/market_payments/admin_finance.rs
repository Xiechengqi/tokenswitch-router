//! Owner console read models: liability overview and a per-user finance view
//! looked up by email. Read-only; amounts are ledger units serialized as
//! strings like every other wallet API.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};

use super::{ServerState, TopupView, db_error, no_store, topups_tx, wallet_ledger};
use crate::db::{Connection, OptionalExtension, params};
use crate::error::AppError;
use crate::market_wallet::serialize_units;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FinanceOverview {
    #[serde(serialize_with = "serialize_units")]
    wallet_posted_units: i64,
    #[serde(serialize_with = "serialize_units")]
    wallet_held_units: i64,
    #[serde(serialize_with = "serialize_units")]
    voucher_outstanding_units: i64,
    #[serde(serialize_with = "serialize_units")]
    unfulfilled_units: i64,
    #[serde(serialize_with = "serialize_units")]
    provider_pending_units: i64,
    #[serde(serialize_with = "serialize_units")]
    provider_available_units: i64,
    #[serde(serialize_with = "serialize_units")]
    provider_held_units: i64,
    #[serde(serialize_with = "serialize_units")]
    buyer_refund_held_units: i64,
    #[serde(serialize_with = "serialize_units")]
    owner_loss_units: i64,
    #[serde(serialize_with = "serialize_units")]
    platform_cover_units: i64,
    /// Fee estimate from channel settings over credited top-ups, in cents.
    estimated_gateway_cost_minor: i64,
    credited_topup_minor: i64,
    gross_topup_minor: i64,
    #[serde(serialize_with = "serialize_units")]
    maintenance_revenue_units: i64,
    #[serde(serialize_with = "serialize_units")]
    commission_pending_units: i64,
    #[serde(serialize_with = "serialize_units")]
    commission_revenue_units: i64,
    #[serde(serialize_with = "serialize_units")]
    commission_reversed_units: i64,
    #[serde(serialize_with = "serialize_units")]
    earning_converted_units: i64,
    open_cases: i64,
    open_critical_cases: i64,
    held_earning_lots: i64,
}

/// Each liability is the negated sum of its journal postings, so the overview
/// reads the immutable ledger rather than the cached projections.
pub(super) fn overview_tx(conn: &Connection) -> Result<FinanceOverview, AppError> {
    let ledger = |kind: &str| -> Result<i64, AppError> {
        conn.query_row(
            "SELECT -COALESCE(SUM(signed_units), 0) FROM market_journal_postings
             WHERE account_kind = ?1",
            params![kind],
            |row| row.get::<_, i64>(0),
        )
        .map_err(db_error("sum ledger account"))
    };
    let (posted, held): (i64, i64) = conn
        .query_row(
            "SELECT COALESCE(SUM(posted_units), 0), COALESCE(SUM(held_units), 0)
             FROM market_wallet_accounts",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(db_error("sum wallet accounts"))?;
    let (credited, cost, gross): (i64, i64, i64) = conn
        .query_row(
            "SELECT COALESCE(SUM(COALESCE(t.credit_amount_minor, t.amount_minor)), 0),
                    COALESCE(SUM(t.gateway_cost_minor), 0), COALESCE(SUM(t.amount_minor), 0)
             FROM market_topup_orders t
             WHERE t.status = 'credited'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(db_error("sum credited top-ups"))?;
    let (open_cases, held_lots): (i64, i64) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM market_finance_reconciliation_cases WHERE status = 'open'),
                    (SELECT COUNT(*) FROM market_provider_income_view WHERE disputed = 1)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(db_error("count open finance work"))?;
    Ok(FinanceOverview {
        wallet_posted_units: posted,
        wallet_held_units: held,
        voucher_outstanding_units: ledger("voucher_outstanding")?,
        unfulfilled_units: ledger("unfulfilled")?,
        provider_pending_units: ledger("provider_pending")?,
        provider_available_units: ledger("provider_available")?,
        provider_held_units: ledger("provider_held")?,
        buyer_refund_held_units: ledger("buyer_refund_held")?,
        // owner_loss is a debit balance (cost), so it is not negated.
        owner_loss_units: -ledger("owner_loss")?,
        platform_cover_units: conn.query_row(
            "SELECT coalesce(sum(p.signed_units),0) FROM market_journal_postings p
             JOIN market_journal_transactions j ON j.id=p.journal_id
             WHERE p.account_kind='owner_loss' AND j.source_kind IN ('share_daily_day','monthly_segment') AND j.action='platform_cover'",
            [], |r| r.get(0),
        ).map_err(db_error("sum platform covers"))?,
        estimated_gateway_cost_minor: cost,
        credited_topup_minor: credited,
        gross_topup_minor: gross,
        maintenance_revenue_units: ledger("platform_fee_revenue")?,
        commission_pending_units: ledger("platform_commission_pending")?,
        commission_revenue_units: ledger("platform_commission_revenue")?,
        commission_reversed_units: conn
            .query_row(
                "SELECT COALESCE(SUM(fee_units), 0) FROM market_commission_refunds",
                [],
                |r| r.get(0),
            )
            .map_err(db_error("sum reversed service commission"))?,
        // Internal liability reassignment, never a top-up or platform revenue.
        earning_converted_units: conn
            .query_row(
                "SELECT (SELECT COALESCE(SUM(amount_units), 0) FROM market_earning_wallet_conversions)
                    + (SELECT COALESCE(SUM(credited_units), 0) FROM client_termination_compensations)",
                [],
                |r| r.get(0),
            )
            .map_err(db_error("sum earning conversions"))?,
        open_cases,
        open_critical_cases: crate::market_reconcile::critical_case_count_tx(conn)?,
        held_earning_lots: held_lots,
    })
}

pub(super) async fn finance_overview(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    crate::api::require_admin_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    Ok((no_store(), Json(overview_tx(&conn)?)))
}

pub(super) async fn case_summary(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    crate::api::require_admin_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    Ok((
        no_store(),
        Json(crate::market_reconcile::case_summary_tx(&conn)?),
    ))
}

pub(crate) const RECHECK_PATH: &str = "/v1/admin/market-finance/cases/recheck";

// The initial signed request consumes an immediate confirmation for one
// bounded scan. Only its exact next ID can continue it. Check again inside
// the write transaction to fence concurrent requests using the same cursor.
pub(crate) fn recheck_cursor_tx<'a>(
    conn: &Connection,
    actor: &super::AuthSession,
    cursor: &'a str,
    time: &str,
) -> Result<(&'a str, &'a str, String), AppError> {
    let invalid = || AppError::Conflict("Finance recheck expired or changed. Start again.".into());
    let (proof, after) = cursor.split_once(':').ok_or_else(invalid)?;
    let started = conn
        .query_row(
            "SELECT a.updated_at FROM market_financial_audit_cursors a
         JOIN market_financial_request_proofs p ON a.name='case_recheck:'||p.id
         JOIN market_password_confirmations c ON c.id=p.stepup_id AND c.used_proof_id=p.id
         JOIN user_password_credentials u ON u.user_id=c.user_id
         WHERE p.id=?1 AND a.last_id=?2 AND p.user_id=?3 AND c.user_id=?3
           AND p.session_id=?4 AND c.session_id=?4 AND p.device_id=?5
           AND c.risk='immediate' AND c.binding=p.binding AND c.completed_at IS NOT NULL
           AND julianday(c.expires_at)>julianday(?6)",
            params![
                proof,
                after,
                actor.user_id,
                actor.session_id,
                actor.auth_source_id,
                time
            ],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(invalid)?;
    Ok((proof, after, started))
}

pub(super) async fn recheck_cases(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(request): Json<super::PageQuery>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let actor = crate::market_finance_auth::write_admin_session(&state, &headers).await?;
    super::require_case_owner(crate::api::is_finance_owner(&state.config, &actor.email))?;
    let conn = state.store.conn.lock().await;
    let tx = conn.transaction_with_behavior(crate::db::TransactionBehavior::Immediate)?;
    let now = super::now();
    crate::market_finance_auth::require_live_session_tx(&tx, &actor, &now)?;
    let signed = actor
        .financial_proof_id
        .as_deref()
        .ok_or_else(|| AppError::Forbidden("A signed financial request is required".into()))?;
    let (proof, after, started) = if let Some(cursor) = &request.cursor {
        recheck_cursor_tx(&tx, &actor, cursor, &now)?
    } else {
        crate::market_security::require_confirmed_tx(
            &tx,
            &actor,
            crate::market_security::Risk::Immediate,
        )?;
        tx.execute(
            "DELETE FROM market_financial_audit_cursors
            WHERE name GLOB 'case_recheck:*' AND julianday(updated_at)<julianday(?1,'-5 minutes')",
            params![now],
        )?;
        (signed, "", now.clone())
    };
    let mut page =
        crate::market_reconcile::recheck_page_tx(&tx, &actor.user_id, after, &started, &now)?;
    let key = format!("case_recheck:{proof}");
    if let Some(next) = &mut page.next_cursor {
        tx.execute(
            "INSERT INTO market_financial_audit_cursors(name,last_id,updated_at) VALUES(?1,?2,?3)
            ON CONFLICT(name) DO UPDATE SET last_id=excluded.last_id",
            params![key, next.as_str(), started],
        )?;
        *next = format!("{proof}:{next}");
    } else if request.cursor.is_some() {
        tx.execute(
            "DELETE FROM market_financial_audit_cursors WHERE name=?1",
            params![key],
        )?;
    }
    tx.commit()?;
    Ok((no_store(), Json(page)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct UserLookupQuery {
    email: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UserFinanceView {
    user_id: String,
    email: String,
    wallet: crate::market_wallet::WalletSnapshot,
    provider: crate::market_finance::ProviderFinanceSummary,
    transactions: Vec<wallet_ledger::WalletTransactionView>,
    topups: Vec<TopupView>,
    earning_holds: Vec<crate::market_finance::EarningHoldView>,
}

pub(super) async fn user_finance_lookup(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<UserLookupQuery>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    crate::api::require_admin_session(&state, &headers).await?;
    let email = query.email.trim().to_ascii_lowercase();
    if email.is_empty() || email.len() > 320 {
        return Err(AppError::BadRequest("email is required".into()));
    }
    let conn = state.store.conn.lock().await;
    let user_id: String = conn
        .query_row(
            "SELECT id FROM users WHERE email_normalized = ?1",
            params![email],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error("find user by email"))?
        .ok_or_else(|| AppError::NotFound("no user with this email".into()))?;
    let transactions = wallet_ledger::recent_journals_tx(&conn, &user_id)?;
    Ok((
        no_store(),
        Json(UserFinanceView {
            wallet: crate::market_wallet::wallet_snapshot_tx(&conn, &user_id)?,
            provider: crate::market_finance::provider_summary_tx(&conn, &user_id)?,
            transactions,
            topups: topups_tx(&conn, &user_id, None)?.items,
            earning_holds: crate::market_finance::active_earning_holds_tx(&conn, Some(&user_id))?,
            user_id,
            email,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_cost_includes_client_net_without_commission() {
        let c = crate::test_support::database().unwrap();
        let net = crate::market_platform_contracts::client_cover::tests::covered_hour(&c);
        crate::market_wallet::credit_daily_cover_tx(
            &c,
            "seller",
            123,
            "lot:42",
            "2026-01-01T02:00:00Z",
        )
        .unwrap();
        let f = overview_tx(&c).unwrap();
        assert_eq!(f.platform_cover_units, net + 123);
        assert_eq!(f.owner_loss_units, f.platform_cover_units);
        assert_eq!(
            (f.commission_revenue_units, f.commission_pending_units),
            (0, 0)
        );
    }

    #[test]
    fn daily_cover_is_a_subset_of_platform_losses_and_is_counted_once() {
        let c = crate::test_support::database().unwrap();
        for _ in 0..2 {
            crate::market_wallet::credit_daily_cover_tx(
                &c,
                "seller",
                123,
                "lot:42",
                "2026-12-29T00:00:00Z",
            )
            .unwrap();
        }
        let overview = overview_tx(&c).unwrap();
        assert_eq!(overview.platform_cover_units, 123);
        assert_eq!(overview.owner_loss_units, 123);
        assert_eq!(overview.wallet_posted_units, 123);
        assert_eq!(overview.commission_revenue_units, 0);
    }

    #[test]
    fn overview_reads_liabilities_from_the_ledger() {
        let conn = crate::test_support::database().unwrap();
        crate::market_wallet::credit_verified_topup_tx(
            &conn,
            "buyer",
            "order",
            250,
            "receipt",
            "2026-10-01T00:00:00Z",
        )
        .unwrap();
        let overview = overview_tx(&conn).unwrap();
        assert_eq!(
            overview.wallet_posted_units,
            250 * crate::market_common::MONEY_UNITS_PER_MINOR
        );
        assert_eq!(overview.owner_loss_units, 0);
        assert_eq!(overview.open_critical_cases, 0);
        assert_eq!(overview.voucher_outstanding_units, 0);
        let face = crate::market_wallet::units_from_minor(100).unwrap();
        crate::market_wallet::debit_available_tx(
            &conn,
            "buyer",
            face,
            "voucher_outstanding",
            "card",
            "voucher",
            "card",
            "issue",
            "2026-10-01T00:01:00Z",
        )
        .unwrap();
        let after_issue = overview_tx(&conn).unwrap();
        assert_eq!(
            after_issue.wallet_posted_units,
            overview.wallet_posted_units - face
        );
        assert_eq!(after_issue.voucher_outstanding_units, face);
        crate::market_wallet::credit_wallet_from_liability_tx(
            &conn,
            "buyer",
            face,
            "voucher_outstanding",
            "card",
            "voucher",
            "card",
            "redeem",
            "2026-10-01T00:02:00Z",
        )
        .unwrap();
        let after_redemption = overview_tx(&conn).unwrap();
        assert_eq!(
            after_redemption.wallet_posted_units,
            overview.wallet_posted_units
        );
        assert_eq!(after_redemption.voucher_outstanding_units, 0);
    }
}
