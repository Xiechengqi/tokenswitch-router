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
use crate::market_provider_finance::{Summary, holds_tx, seller_totals_tx};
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
    seller_pending_units: i64,
    #[serde(serialize_with = "serialize_units")]
    seller_frozen_units: i64,
    #[serde(serialize_with = "serialize_units")]
    seller_credited_units: i64,
    #[serde(serialize_with = "serialize_units")]
    unused_units: i64,
    #[serde(serialize_with = "serialize_units")]
    commission_outstanding_units: i64,
    #[serde(serialize_with = "serialize_units")]
    uncredited_cover_units: i64,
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
    /// Count frozen legacy lots, Share lot-days and Token orders. A cover belongs to its day.
    frozen_earning_lots: i64,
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
    let sellers = seller_totals_tx(conn, None)?;
    let (token_fees, token_holds): (i64, i64) = conn.query_row(
        "SELECT coalesce(sum(fee_units),0),count(*) FILTER (WHERE payout='disputed')
         FROM token_market_orders INDEXED BY token_market_orders_credit
         WHERE payout IN ('pending','disputed')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let unfulfilled = ledger("unfulfilled")?;
    let commission_pending = ledger("platform_commission_pending")?;
    let fees_due = sellers.share_fees_due + token_fees;
    Ok(FinanceOverview {
        seller_pending_units: sellers.summary.pending_units,
        seller_frozen_units: sellers.summary.restricted_units,
        seller_credited_units: sellers.summary.credited_units,
        uncredited_cover_units: sellers.uncredited_cover,
        unused_units: unfulfilled - sellers.escrow_net - fees_due,
        commission_outstanding_units: commission_pending + fees_due,
        frozen_earning_lots: sellers.frozen_lots + token_holds,
        wallet_posted_units: posted,
        wallet_held_units: held,
        voucher_outstanding_units: ledger("voucher_outstanding")?,
        unfulfilled_units: unfulfilled,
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
        commission_pending_units: commission_pending,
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

async fn snapshot<T>(
    state: &ServerState,
    headers: &HeaderMap,
    read: impl FnOnce(&Connection) -> Result<T, AppError>,
) -> Result<T, AppError> {
    crate::api::require_admin_session(state, headers).await?;
    let run = |c: &Connection| {
        let tx = c.transaction_with_behavior(crate::db::TransactionBehavior::ReadOnly)?;
        let value = read(&tx)?;
        tx.commit()?;
        Ok(value)
    };
    let main = state.store.conn.lock().await;
    // A second SQLite connection would see a different in-memory database.
    if main.is_local() && main.local_path.is_none() {
        return run(&main);
    }
    let db = main.clone();
    drop(main);
    run(&db.open_reader()?)
}

pub(super) async fn finance_overview(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    Ok((
        no_store(),
        Json(snapshot(&state, &headers, overview_tx).await?),
    ))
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
    provider: Summary,
    transactions: Vec<wallet_ledger::WalletTransactionView>,
    topups: Vec<TopupView>,
    earning_holds: Vec<serde_json::Value>,
}

pub(super) async fn user_finance_lookup(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<UserLookupQuery>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let view = snapshot(&state, &headers, |conn| {
        let email = query.email.trim().to_ascii_lowercase();
        if email.is_empty() || email.len() > 320 {
            return Err(AppError::BadRequest("email is required".into()));
        }
        let user_id: String = conn
            .query_row(
                "SELECT id FROM users WHERE email_normalized = ?1",
                params![email],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error("find user by email"))?
            .ok_or_else(|| AppError::NotFound("no user with this email".into()))?;
        Ok(UserFinanceView {
            wallet: crate::market_wallet::wallet_snapshot_tx(conn, &user_id)?,
            provider: seller_totals_tx(conn, Some(&user_id))?.summary,
            transactions: wallet_ledger::recent_journals_tx(conn, &user_id)?,
            topups: topups_tx(conn, &user_id, None)?.items,
            earning_holds: holds_tx(conn, &user_id)?,
            user_id,
            email,
        })
    })
    .await?;
    Ok((no_store(), Json(view)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market_provider_finance::tests::{seed_daily, seed_token};
    use serde_json::{Value, json};

    fn mixed_income(c: &Connection) {
        use crate::market_platform_contracts::{
            settle_monthly_segment_tx, tests::client_monthly_fixture,
        };
        use crate::market_wallet as wallet;

        let start = "2026-04-01T00:00:00+00:00";
        let mid = "2026-04-16T00:00:00+00:00";
        crate::market_commission::freeze_quote_tx(c, "quote-1", "provider", start).unwrap();
        let contract = client_monthly_fixture(c, start, 0);
        settle_monthly_segment_tx(c, &contract, "served", start, mid, true, mid).unwrap();
        crate::market_finance::hold_contract_earnings_tx(c, &contract, "manual", mid).unwrap();

        // Order transitions populate the seller's daily counters. Only unpaid sales remain in escrow.
        for (i, payout) in ["pending", "disputed", "credited"].into_iter().enumerate() {
            let order = format!("token-{payout}");
            seed_token(c, "seller", &order, "a", 20_000 + i as i64, payout);
            let hold: String = c
                .query_row(
                    "SELECT hold_id FROM token_market_orders WHERE id=?1",
                    params![order],
                    |r| r.get(0),
                )
                .unwrap();
            if payout != "credited" {
                wallet::capture_hold_tx(
                    c,
                    &hold,
                    100_000,
                    "unfulfilled",
                    &order,
                    "token_order",
                    &order,
                    mid,
                )
                .unwrap();
            }
            wallet::release_hold_tx(c, &hold, mid).unwrap();
        }
        for (i, (payout, refund)) in [
            ("pending", 0),
            ("disputed", 216_000),
            ("credited", 43_200),
            ("none", 432_000),
        ]
        .into_iter()
        .enumerate()
        {
            seed_daily(c, "seller", "a", payout, 20_000 + i as i64, payout, refund);
            if matches!(payout, "pending" | "disputed") {
                wallet::debit_available_tx(
                    c,
                    "buyer",
                    432_000 - refund,
                    "unfulfilled",
                    payout,
                    "share_daily_lot",
                    payout,
                    "debit",
                    mid,
                )
                .unwrap();
            }
        }
        c.execute_batch(
            "INSERT INTO share_daily_covers
            SELECT lot_id,day,'seller',refund_units*9/10,refund_units/5,'pending',settled_ms,NULL
            FROM share_daily_settlements WHERE payout IN ('disputed','none');
            INSERT INTO share_daily_claims(id,subscription_id,buyer_user_id,day,reason,opened_ms)
            VALUES('claim','sub-disputed','buyer',20001,'slow',1728172800000);",
        )
        .unwrap();
    }

    #[test]
    fn mixed_income_preserves_ledger_fields_and_balances_escrow() {
        let c = crate::test_support::database().unwrap();
        mixed_income(&c);
        let f = overview_tx(&c).unwrap();
        assert_eq!(
            (
                f.unfulfilled_units,
                f.provider_pending_units,
                f.commission_pending_units
            ),
            (44_048_000, 38_880_000, 4_320_000)
        );
        assert_eq!(
            (
                f.provider_available_units,
                f.provider_held_units,
                f.earning_converted_units
            ),
            (0, 0, 0)
        );
        assert_eq!(
            (
                f.wallet_posted_units,
                f.wallet_held_units,
                f.platform_cover_units
            ),
            (25_072_000, 0, 0)
        );
        assert_eq!((f.held_earning_lots, f.frozen_earning_lots), (1, 3));
        assert_eq!(
            (
                f.unused_units,
                f.commission_outstanding_units,
                f.uncredited_cover_units
            ),
            (43_200_000, 4_404_800, 583_200)
        );
        assert_eq!(
            (
                f.seller_pending_units,
                f.seller_frozen_units,
                f.seller_credited_units
            ),
            (867_600, 39_358_800, 439_920)
        );
        assert_eq!(
            f.unused_units
                + f.seller_pending_units
                + f.seller_frozen_units
                + f.commission_outstanding_units
                - f.uncredited_cover_units,
            f.unfulfilled_units
                + f.provider_pending_units
                + f.provider_available_units
                + f.provider_held_units
                + f.commission_pending_units
        );
    }

    #[test]
    fn missing_escrow_stays_visible() {
        let c = crate::test_support::database().unwrap();
        seed_daily(&c, "seller", "a", "lot", 20_000, "pending", 0);
        assert_eq!(overview_tx(&c).unwrap().unused_units, -432_000);
    }

    #[tokio::test]
    async fn admin_reads_match_each_sellers_summary_and_holds() {
        use crate::proxy::tests::{proxy_test_config, proxy_test_state};
        use axum::body::{Body, to_bytes};
        use base64::Engine;
        use sha2::{Digest, Sha256};
        use tower::ServiceExt;

        let mut config = proxy_test_config("finance-overview");
        config.admin_emails.insert("owner@example.test".into());
        let state = proxy_test_state(&config, Default::default());
        {
            let c = state.store.conn.lock().await;
            for user in ["owner", "seller", "provider"] {
                let session = crate::market_finance_auth::test_session(&c, user);
                let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(user));
                c.execute(
                    "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                    params![hash, session.session_id],
                )
                .unwrap();
            }
        }
        let app = crate::market_payments::router()
            .merge(crate::market_provider_finance::router())
            .with_state(state.clone());
        let get = async |user: &str, path: &str, status: u16| {
            let req = axum::http::Request::builder()
                .uri(path)
                .header("authorization", format!("Bearer {user}"))
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(req).await.unwrap();
            assert_eq!(response.status().as_u16(), status, "{user} {path}");
            if status != 200 {
                return Value::Null;
            }
            assert_eq!(response.headers()["cache-control"], "private, no-store");
            serde_json::from_slice(&to_bytes(response.into_body(), 100_000).await.unwrap()).unwrap()
        };
        let overview = "/v1/admin/market-finance/overview";
        let lookup = "/v1/admin/market-finance/users?email=seller@example.test";
        get("seller", overview, 403).await;
        get("seller", lookup, 403).await;
        let empty = get("owner", overview, 200).await;
        for (key, value) in empty.as_object().unwrap() {
            assert_eq!(
                *value,
                if key.ends_with("Units") {
                    json!("0")
                } else {
                    json!(0)
                },
                "{key}"
            );
        }
        mixed_income(&*state.store.conn.lock().await);
        let all = get("owner", overview, 200).await;
        let mut totals = [0_i64; 3];
        for seller in ["seller", "provider"] {
            let me = get(seller, "/v1/market-provider-finance/me", 200).await;
            let holds = get(seller, "/v1/market-provider-finance/holds", 200).await;
            let view = get(
                "owner",
                &format!("/v1/admin/market-finance/users?email={seller}@example.test"),
                200,
            )
            .await;
            assert_eq!(view["provider"], me["summary"]);
            assert_eq!(view["earningHolds"], holds);
            assert_eq!(
                holds.as_array().unwrap().len(),
                if seller == "seller" { 2 } else { 1 }
            );
            for (i, key) in ["pendingUnits", "restrictedUnits", "creditedUnits"]
                .iter()
                .enumerate()
            {
                totals[i] += me["summary"][*key]
                    .as_str()
                    .unwrap()
                    .parse::<i64>()
                    .unwrap();
            }
        }
        for (key, total) in [
            "sellerPendingUnits",
            "sellerFrozenUnits",
            "sellerCreditedUnits",
        ]
        .into_iter()
        .zip(totals)
        {
            assert_eq!(all[key], total.to_string());
        }
    }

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
        assert_eq!(f.seller_credited_units, net);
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
