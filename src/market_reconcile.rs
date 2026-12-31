//! Independent journal/projection checks. A case is never treated as a
//! balancing entry: it stops new financial commitments until an Owner has
//! investigated the underlying immutable evidence.

use crate::db::{Connection, OptionalExtension, params};
use crate::error::AppError;
use crate::market_finance::provider_summary_tx;
use crate::market_platform_contracts::client_cover;
use crate::market_wallet::reconcile_wallet_tx;
use uuid::Uuid;

fn db_error(context: &'static str) -> impl FnOnce(crate::db::Error) -> AppError {
    move |error| AppError::Internal(format!("{context} failed: {error}"))
}

/// A delayed transfer must match its balance reservation and, once released,
/// the immutable transfer it became.
const PENDING_TRANSFER_MISMATCH_SQL: &str = "SELECT p.id FROM market_wallet_pending_transfers p LEFT JOIN market_wallet_holds h ON h.id=p.hold_id
            WHERE h.id IS NULL OR h.user_id!=p.sender_user_id OR h.amount_units!=p.amount_units
               OR h.source_kind!='wallet_transfer_pending' OR h.source_id!=p.id
               OR (p.status='pending' AND (h.status!='active' OR h.remaining_units!=p.amount_units))
               OR (p.status!='pending' AND h.status='active')
               OR (p.status='released' AND NOT EXISTS(SELECT 1 FROM market_wallet_transfers t WHERE t.id=p.id
                    AND t.sender_user_id=p.sender_user_id AND t.recipient_user_id=p.recipient_user_id
                    AND t.amount_units=p.amount_units AND t.quote_id=p.quote_id AND t.authorization_id=p.authorization_id
                    AND t.created_at=p.created_at))
               OR (p.status!='released' AND EXISTS(SELECT 1 FROM market_wallet_transfers t WHERE t.id=p.id))";
const PENDING_TRANSFER_MISMATCH_LIMITED: &str = concat!("SELECT p.id FROM market_wallet_pending_transfers p LEFT JOIN market_wallet_holds h ON h.id=p.hold_id
            WHERE h.id IS NULL OR h.user_id!=p.sender_user_id OR h.amount_units!=p.amount_units
               OR h.source_kind!='wallet_transfer_pending' OR h.source_id!=p.id
               OR (p.status='pending' AND (h.status!='active' OR h.remaining_units!=p.amount_units))
               OR (p.status!='pending' AND h.status='active')
               OR (p.status='released' AND NOT EXISTS(SELECT 1 FROM market_wallet_transfers t WHERE t.id=p.id
                    AND t.sender_user_id=p.sender_user_id AND t.recipient_user_id=p.recipient_user_id
                    AND t.amount_units=p.amount_units AND t.quote_id=p.quote_id AND t.authorization_id=p.authorization_id
                    AND t.created_at=p.created_at))
               OR (p.status!='released' AND EXISTS(SELECT 1 FROM market_wallet_transfers t WHERE t.id=p.id))", " LIMIT 100");

/// Daily quota money names its lot, or its lot and day, as its source.
const SHARE_DAILY_ORPHAN_SQL: &str = "SELECT j.id FROM market_journal_transactions j
    WHERE j.source_kind IN ('share_daily','share_daily_day')
      AND NOT EXISTS(SELECT 1 FROM share_daily_lots l WHERE j.source_kind='share_daily' AND l.id=j.source_id)
      AND NOT EXISTS(SELECT 1 FROM share_daily_pool_members m WHERE j.source_kind='share_daily' AND m.id=j.source_id)
      AND NOT EXISTS(SELECT 1 FROM share_daily_settlements s WHERE j.source_kind='share_daily_day'
        AND s.lot_id || ':' || s.day=j.source_id
        AND (j.action!='platform_cover' OR EXISTS(SELECT 1 FROM share_daily_covers x
            WHERE x.lot_id=s.lot_id AND x.day=s.day)))";

const CLIENT_COVER_ORPHAN_SQL: &str = "SELECT j.id FROM market_journal_transactions j
    WHERE j.source_kind='monthly_segment' AND j.action='platform_cover'
      AND NOT EXISTS(SELECT 1 FROM market_platform_monthly_segments s
          JOIN market_platform_periods p ON p.id=s.period_id
          JOIN market_platform_service_evidence e ON e.id=s.source_id AND e.contract_id=p.contract_id
          WHERE s.id=j.source_id AND e.source_kind='client_host_health' AND e.reason_code='platform_down')";

const CRITICAL_CODES: &[&str] = &[
    "wallet_projection_mismatch",
    "provider_liability_mismatch",
    "period_unfulfilled_mismatch",
    "client_cover_mismatch",
    "client_cover_orphan_journal",
    "token_order_mismatch",
    "token_order_orphan_journal",
    "share_daily_mismatch",
    "share_daily_orphan_journal",
    "share_addon_mismatch",
    "journal_unsealed",
    "credited_topup_missing_evidence",
    "paid_payout_missing_evidence",
    "wallet_transfer_missing_evidence",
    "wallet_transfer_orphan_journal",
    "wallet_pending_transfer_mismatch",
    "wallet_transfer_return_missing_evidence",
    "wallet_transfer_return_orphan_journal",
    "financial_request_proof_invalid",
    "commission_evidence_mismatch",
    "commission_orphan_journal",
    "earning_conversion_missing_evidence",
    "earning_conversion_allocation_mismatch",
    "earning_conversion_orphan_journal",
    "voucher_card_mismatch",
    "voucher_order_mismatch",
    "voucher_batch_mismatch",
    "voucher_export_mismatch",
    "voucher_orphan_journal",
    "client_termination_evidence_mismatch",
    "client_termination_orphan_journal",
    "share_termination_evidence_mismatch",
    "share_termination_orphan_journal",
];

pub(crate) fn case_tx(
    conn: &Connection,
    code: &str,
    object_kind: &str,
    object_id: &str,
    now: &str,
) -> Result<usize, AppError> {
    conn.execute(
        "INSERT OR IGNORE INTO market_finance_reconciliation_cases
            (id, code, object_kind, object_id, status, created_at)
         VALUES (?1, ?2, ?3, ?4, 'open', ?5)",
        params![
            Uuid::new_v4().to_string(),
            code,
            object_kind,
            object_id,
            now
        ],
    )
    .map_err(db_error("open finance reconciliation case"))
}

pub(crate) fn critical_case_count_tx(conn: &Connection) -> Result<i64, AppError> {
    let placeholders = CRITICAL_CODES
        .iter()
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT COUNT(*) FROM market_finance_reconciliation_cases
         WHERE status = 'open' AND code IN ({placeholders})"
    );
    let params = crate::db::params_from_iter(CRITICAL_CODES.iter().copied());
    conn.query_row(&sql, params, |row| row.get(0))
        .map_err(db_error("count critical finance cases"))
}

pub(crate) fn case_is_critical_tx(conn: &Connection, case_id: &str) -> Result<bool, AppError> {
    let code: Option<String> = conn
        .query_row(
            "SELECT code FROM market_finance_reconciliation_cases WHERE id = ?1",
            params![case_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error("read finance case code"))?;
    Ok(code.is_some_and(|code| CRITICAL_CODES.contains(&code.as_str())))
}

/// A money path touched by a new financial write. A critical case freezes
/// only the scopes whose invariant it protects; a broken journal seal still
/// freezes everything.
#[derive(Debug, Clone, Copy)]
pub(crate) enum FinanceScope<'a> {
    /// A buyer wallet (top-ups, holds, debits, refunds).
    User(&'a str),
    /// A Provider's earnings and historical payout evidence.
    Provider(&'a str),
    /// One platform contract and its periods.
    Contract(&'a str),
    /// External Provider payouts, including historical payout evidence.
    #[cfg(test)]
    Payouts,
}

pub(crate) const FINANCE_HOLD_CODE: &str = "MARKET_FINANCE_HOLD";

pub(crate) fn is_finance_hold(error: &AppError) -> bool {
    error.code() == Some(FINANCE_HOLD_CODE)
}

// Every column identifies a person blocked by this case. Use the same joins
// for the write guard, the wallet and the owner/notification read models.
#[derive(Clone, Copy)]
enum Role {
    User,
    Provider,
    Both,
}

type Rule = (&'static str, &'static str, &'static [(&'static str, Role)]);

const ACCOUNT_RULES: &[Rule] = {
    use Role::*;
    const PARTIES: &[(&str, Role)] = &[("t.buyer_user_id", User), ("t.provider_user_id", Both)];
    const TRANSFERS: &[(&str, Role)] = &[("t.sender_user_id", User), ("t.recipient_user_id", User)];
    #[rustfmt::skip]
    const RULES: &[Rule] = &[
        ("wallet_projection_mismatch", "", &[("c.object_id", User)]),
        ("provider_liability_mismatch", "", &[("c.object_id", Provider)]),
        ("client_cover_mismatch", "JOIN market_platform_service_evidence e ON e.id=c.object_id
            JOIN market_platform_contracts t ON t.id=e.contract_id", &[("t.provider_user_id", Both)]),
        ("credited_topup_missing_evidence", "JOIN market_topup_orders t ON t.id=c.object_id", &[("t.user_id", User)]),
        ("wallet_transfer_missing_evidence", "JOIN market_wallet_transfers t ON t.id=c.object_id", TRANSFERS),
        ("wallet_pending_transfer_mismatch", "JOIN market_wallet_pending_transfers t ON t.id=c.object_id", TRANSFERS),
        ("wallet_transfer_return_missing_evidence", "JOIN market_transfer_returns r ON r.id=c.object_id JOIN market_wallet_transfers t ON t.id=r.transfer_id", TRANSFERS),
        ("financial_request_proof_invalid", "JOIN market_financial_request_proofs t ON t.id=c.object_id", &[("t.user_id", User)]),
        ("voucher_card_mismatch", "JOIN market_voucher_cards v ON v.id=c.object_id JOIN market_voucher_batches b ON b.id=v.batch_id",
            &[("v.holder", User), ("v.redeemed_by", User), ("v.redeemed_from", User), ("b.issuer", User)]),
        ("voucher_order_mismatch", "JOIN market_voucher_orders t ON t.id=c.object_id", &[("t.buyer", User), ("t.seller", User)]),
        ("voucher_batch_mismatch", "JOIN market_voucher_batches t ON t.id=c.object_id", &[("t.issuer", User)]),
        ("voucher_export_mismatch", "JOIN market_voucher_exports t ON t.id=c.object_id", &[("t.holder", User)]),
        ("commission_evidence_mismatch", "JOIN market_provider_earning_lots t ON t.id=c.object_id", &[("t.provider_user_id", Provider)]),
        ("earning_conversion_allocation_mismatch", "JOIN market_provider_earning_lots t ON t.id=c.object_id", &[("t.provider_user_id", Both)]),
        ("earning_conversion_missing_evidence", "JOIN market_earning_wallet_conversions v ON v.id=c.object_id
             LEFT JOIN market_earning_conversion_allocations a ON a.conversion_id=v.id
             LEFT JOIN market_provider_earning_lots l ON l.id=a.earning_lot_id", &[("v.user_id", Both), ("l.provider_user_id", Both)]),
        ("token_order_mismatch", "JOIN token_market_orders t ON t.id=c.object_id", &[("t.buyer", Both), ("t.seller", Both)]),
        ("share_daily_mismatch", "JOIN share_daily_lots t ON t.id=c.object_id", &[("t.buyer_user_id", Both), ("t.provider_user_id", Both)]),
        ("share_daily_mismatch", "JOIN share_daily_pool_members m ON m.id=c.object_id JOIN share_daily_pools p ON p.id=m.pool_id",
            &[("m.buyer_user_id", Both), ("p.provider_user_id", Both)]),
        ("client_termination_evidence_mismatch", "JOIN client_market_terminations t ON t.id=c.object_id", PARTIES),
        ("share_termination_evidence_mismatch", "JOIN share_market_terminations t ON t.id=c.object_id", PARTIES),
        ("share_addon_mismatch", "JOIN share_addon_orders o ON o.id=c.object_id JOIN market_platform_contracts t ON t.id=o.contract_id", PARTIES),
    ];
    RULES
};

impl Role {
    fn includes(self, other: Role) -> bool {
        !matches!(
            (self, other),
            (Role::User, Role::Provider) | (Role::Provider, Role::User)
        )
    }
}

/// One row per held account, for lists and counts.
fn account_cases_sql(source: &str, role: Role) -> String {
    let mut selects = Vec::new();
    for &(code, joins, columns) in ACCOUNT_RULES {
        for &(column, applies) in columns {
            if !role.includes(applies) {
                continue;
            }
            selects.push(format!("SELECT c.id AS case_id, c.code, c.created_at, {column} AS user_id
                FROM {source} c {joins} WHERE c.status='open' AND c.code='{code}' AND {column} IS NOT NULL"));
        }
    }
    selects.join(" UNION ALL ")
}

/// The open cases that hold one account, bound as `?1`. It reads each case
/// once however many people the case names; filtering `account_cases_sql` by
/// user would read it once per person. `payments` is 0 when a case holds only
/// the seller side.
fn person_cases_sql(role: Role) -> String {
    let mut selects = Vec::new();
    for &(code, joins, columns) in ACCOUNT_RULES {
        let columns_for = |role: Role| {
            columns
                .iter()
                .filter(|(_, applies)| role.includes(*applies))
                .map(|(column, _)| *column)
                .collect::<Vec<_>>()
                .join(",")
        };
        let people = columns_for(role);
        if people.is_empty() {
            continue;
        }
        let payers = columns_for(Role::User);
        let payments = if payers.is_empty() {
            "0".to_string()
        } else {
            format!("COALESCE(?1 IN ({payers}),0)")
        };
        selects.push(format!(
            "SELECT c.created_at, {payments} AS payments
                FROM {CASES} c {joins} WHERE c.status='open' AND c.code='{code}' AND ?1 IN ({people})"
        ));
    }
    selects.join(" UNION ALL ")
}

const CASES: &str = "market_finance_reconciliation_cases";
const GLOBAL_CODES: &[&str] = &[
    "journal_unsealed",
    "client_cover_orphan_journal",
    "token_order_orphan_journal",
    "share_daily_orphan_journal",
    "wallet_transfer_return_orphan_journal",
    "wallet_transfer_orphan_journal",
    "commission_orphan_journal",
    "earning_conversion_orphan_journal",
    "voucher_orphan_journal",
    "client_termination_orphan_journal",
    "share_termination_orphan_journal",
];

fn global_cases_sql() -> String {
    format!(
        "SELECT created_at FROM {CASES} WHERE status='open' AND code IN ('{}')",
        GLOBAL_CODES.join("','")
    )
}

fn scope_checks(scope: FinanceScope<'_>) -> (String, Option<&str>) {
    match scope {
        FinanceScope::User(id) | FinanceScope::Provider(id) => {
            let role = if matches!(scope, FinanceScope::User(_)) { Role::User } else { Role::Provider };
            (format!("EXISTS({})", person_cases_sql(role)), Some(id))
        }
        FinanceScope::Contract(id) => (
            "EXISTS(SELECT 1 FROM market_finance_reconciliation_cases c
                JOIN market_platform_service_evidence e ON e.id=c.object_id
                WHERE c.status='open' AND c.code='client_cover_mismatch' AND e.contract_id=?1)
             OR EXISTS(SELECT 1 FROM market_finance_reconciliation_cases c
                JOIN client_market_terminations t ON t.id=c.object_id
                WHERE c.status='open' AND c.code='client_termination_evidence_mismatch' AND t.contract_id=?1)
             OR EXISTS(SELECT 1 FROM market_finance_reconciliation_cases c
                JOIN share_market_terminations t ON t.id=c.object_id
                WHERE c.status='open' AND c.code='share_termination_evidence_mismatch' AND t.contract_id=?1)
             OR EXISTS(SELECT 1 FROM market_finance_reconciliation_cases c
                JOIN share_addon_orders o ON o.id=c.object_id JOIN market_platform_contracts t ON t.id=o.contract_id
                WHERE c.status='open' AND c.code='share_addon_mismatch' AND t.id=?1)
             OR EXISTS(SELECT 1 FROM market_finance_reconciliation_cases c
             WHERE c.status = 'open' AND c.code = 'period_unfulfilled_mismatch'
               AND c.object_id IN (SELECT id FROM market_platform_periods WHERE contract_id = ?1))
             OR EXISTS(SELECT 1 FROM market_finance_reconciliation_cases c
                JOIN market_provider_earning_lots l ON l.id = c.object_id
                JOIN market_delivery_slices d ON d.id = l.delivery_slice_id
                WHERE c.status = 'open' AND c.code IN ('commission_evidence_mismatch','earning_conversion_allocation_mismatch') AND d.contract_id = ?1)
             OR EXISTS (SELECT 1 FROM market_finance_reconciliation_cases c
                JOIN market_earning_conversion_allocations a ON a.conversion_id = c.object_id
                JOIN market_provider_earning_lots l ON l.id = a.earning_lot_id
                JOIN market_delivery_slices d ON d.id = l.delivery_slice_id
                WHERE c.status = 'open' AND c.code = 'earning_conversion_missing_evidence' AND d.contract_id = ?1)".into(),
            Some(id),
        ),
        #[cfg(test)]
        FinanceScope::Payouts => (
            "EXISTS(SELECT 1 FROM market_finance_reconciliation_cases c
             WHERE c.status='open' AND c.code='paid_payout_missing_evidence' AND ?1 IS NULL)".into(),
            None,
        ),
    }
}

fn scope_blocked_tx(conn: &Connection, scope: FinanceScope<'_>) -> Result<bool, AppError> {
    let (sql, subject) = scope_checks(scope);
    conn.query_row(&format!("SELECT {sql}"), params![subject], |r| r.get(0))
        .map_err(db_error("check scoped finance hold"))
}

/// Column expressions here must be static SQL, never an account supplied by a caller.
pub(crate) fn scope_blocked_sql(scope: FinanceScope<'static>) -> String {
    let (sql, column) = scope_checks(scope);
    sql.replace("?1", column.unwrap())
}

/// Reject a new financial write when a critical case freezes one of its
/// scopes. Ledger-integrity cases (`journal_unsealed`) freeze all scopes.
pub(crate) fn ensure_finance_scopes_safe_tx(
    conn: &Connection,
    scopes: &[FinanceScope<'_>],
) -> Result<(), AppError> {
    let global: bool = conn
        .query_row(
            &format!("SELECT EXISTS({})", global_cases_sql()),
            [],
            |row| row.get(0),
        )
        .map_err(db_error("check global finance hold"))?;
    let mut blocked = global;
    for scope in scopes {
        if blocked {
            break;
        }
        blocked = scope_blocked_tx(conn, *scope)?;
    }
    if blocked {
        return Err(finance_hold_error());
    }
    Ok(())
}

pub(crate) fn finance_hold_error() -> AppError {
    AppError::Coded {
            status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
            code: FINANCE_HOLD_CODE,
            message: "This step is paused while we check the records. Your balance is unchanged and API calls keep working.".into(),
            details: serde_json::json!({}),
        }
}

/// Scopes of one platform contract: its buyer, Provider and periods.
pub(crate) fn ensure_contract_finance_safe_tx(
    conn: &Connection,
    contract_id: &str,
) -> Result<(), AppError> {
    let (buyer, provider): (String, String) = conn
        .query_row(
            "SELECT buyer_user_id, provider_user_id FROM market_platform_contracts WHERE id = ?1",
            params![contract_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(db_error("read contract finance scopes"))?;
    ensure_finance_scopes_safe_tx(
        conn,
        &[
            FinanceScope::User(&buyer),
            FinanceScope::Provider(&provider),
            FinanceScope::Contract(contract_id),
        ],
    )
}

#[derive(serde::Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FinanceHold {
    since_at: String,
    site_wide: bool,
    /// Only the seller side is held: earnings and renting out stop, while
    /// top-ups, transfers and purchases still work.
    earnings_only: bool,
}

pub(crate) fn finance_hold_tx(
    conn: &Connection,
    user: &str,
) -> Result<Option<FinanceHold>, AppError> {
    let sql = format!(
        "SELECT MIN(created_at), MAX(site_wide), MAX(payments)=0 FROM (
        SELECT created_at, 1 AS site_wide, 1 AS payments FROM ({})
        UNION ALL SELECT created_at, 0, payments FROM ({})
    ) HAVING COUNT(*)>0",
        global_cases_sql(),
        person_cases_sql(Role::Both)
    );
    conn.query_row(&sql, params![user], |r| {
        Ok(FinanceHold {
            since_at: r.get(0)?,
            site_wide: r.get(1)?,
            earnings_only: r.get(2)?,
        })
    })
    .optional()
    .map_err(db_error("read wallet finance hold"))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CaseGroup {
    code: String,
    critical: bool,
    count: i64,
    held_accounts: i64,
    site_wide: bool,
}

#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CaseSummary {
    pub open_cases: i64,
    pub critical_cases: i64,
    pub held_accounts: i64,
    pub site_wide: bool,
    groups: Vec<CaseGroup>,
}

pub(crate) fn is_critical(code: &str) -> bool {
    CRITICAL_CODES.contains(&code)
}

pub(crate) fn case_summary_tx(conn: &Connection) -> Result<CaseSummary, AppError> {
    let sql = format!("WITH affected AS MATERIALIZED ({}),
        counts AS (SELECT code, COUNT(*) AS n FROM {CASES} WHERE status='open' GROUP BY code),
        people AS (SELECT code, COUNT(DISTINCT user_id) AS n FROM affected GROUP BY code)
        SELECT counts.code, counts.n, COALESCE(people.n,0), (SELECT COUNT(DISTINCT user_id) FROM affected)
        FROM counts LEFT JOIN people USING(code) ORDER BY counts.n DESC, counts.code",
        account_cases_sql(CASES, Role::Both));
    let mut statement = conn.prepare(&sql)?;
    let mut summary = CaseSummary::default();
    for row in statement.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get(2)?,
            r.get(3)?,
        ))
    })? {
        let (code, count, held_accounts, total) = row?;
        let critical = is_critical(&code);
        let site_wide = GLOBAL_CODES.contains(&code.as_str());
        summary.open_cases += count;
        if critical {
            summary.critical_cases += count;
        }
        summary.site_wide |= site_wide;
        summary.held_accounts = total;
        summary.groups.push(CaseGroup {
            code,
            critical,
            count,
            held_accounts,
            site_wide,
        });
    }
    if summary.site_wide {
        summary.held_accounts = conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?;
        for group in &mut summary.groups {
            if group.site_wide {
                group.held_accounts = summary.held_accounts;
            }
        }
    }
    Ok(summary)
}

// Only the current page needs addresses. A related party (e.g. the buyer
// on a period-only case) isn't necessarily subject to an account hold.
pub(crate) fn page_people_sql() -> String {
    format!("SELECT case_id,user_id FROM ({})
        UNION SELECT c.id,t.user_id FROM page c JOIN market_topup_orders t ON t.id=c.object_id WHERE c.object_kind='topup'
        UNION SELECT c.id,p.provider_user_id FROM page c JOIN market_payout_requests p ON p.id=c.object_id WHERE c.object_kind='provider_withdrawal'
        UNION SELECT c.id,p.user_id FROM page c JOIN market_buyer_refund_requests p ON p.id=c.object_id WHERE c.object_kind='buyer_refund'
        UNION SELECT c.id,u.value FROM page c LEFT JOIN market_platform_periods p ON c.object_kind='period' AND p.id=c.object_id
          JOIN market_platform_contracts t ON t.id=CASE WHEN c.object_kind='platform_contract' THEN c.object_id ELSE p.contract_id END
          JOIN json_each(json_array(t.buyer_user_id,t.provider_user_id)) u
        UNION SELECT c.id,c.object_id FROM page c WHERE c.object_kind IN ('wallet','provider','user')
        UNION SELECT c.id,l.provider_user_id FROM page c JOIN market_provider_earning_lots l ON l.id=c.object_id WHERE c.object_kind='earning_lot'",
        account_cases_sql("page", Role::Both))
}

// Compare states, not individual cases. Keep the first case as the reference
// through the end of the hold even if that case is resolved before the others.
// `earnings` is a hold on the seller side only. It is followed by `started` if
// payments stop too; easing back to `earnings` isn't worth another message.
pub(crate) fn sync_hold_notices_tx(conn: &Connection, now: &str) -> Result<(), AppError> {
    if conn.query_row(&format!("SELECT EXISTS({})", global_cases_sql()), [], |r| {
        r.get::<_, bool>(0)
    })? {
        return Ok(());
    }
    let sql = format!("WITH held AS (
            SELECT user_id, MIN(case_id) AS case_id, MAX(payments) AS payments FROM (
                SELECT user_id, case_id, 1 AS payments FROM ({})
                UNION ALL SELECT user_id, case_id, 0 FROM ({})
            ) GROUP BY user_id
        ), latest AS (
            SELECT recipient_user_id AS user_id, object_id AS case_id, json_extract(payload_json,'$.state') AS state,
                   ROW_NUMBER() OVER (PARTITION BY recipient_user_id ORDER BY rowid DESC) AS rn
            FROM market_notification_outbox WHERE event_kind='finance_hold'
        ), notified AS (SELECT user_id,case_id,state FROM latest WHERE rn=1 AND state!='ended')
        SELECT h.user_id,h.case_id,CASE WHEN h.payments THEN 'started' ELSE 'earnings' END
        FROM held h LEFT JOIN notified n USING(user_id) WHERE n.user_id IS NULL OR (h.payments AND n.state='earnings')
        UNION ALL
        SELECT n.user_id,n.case_id,'ended' FROM notified n LEFT JOIN held h USING(user_id) WHERE h.user_id IS NULL",
        account_cases_sql(CASES, Role::User), account_cases_sql(CASES, Role::Provider));
    let mut statement = conn.prepare(&sql)?;
    let changes = statement
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<crate::db::Result<Vec<_>>>()?;
    for (user, case_id, state) in changes {
        crate::market_notifications::enqueue_user_notification_tx(
            conn,
            "buyer",
            &user,
            "finance_hold",
            "finance_case",
            &case_id,
            &format!("finance_hold:{user}:{case_id}:{state}"),
            serde_json::json!({"state":state}),
            now,
        )?;
    }
    Ok(())
}

fn critical_case_still_failed_tx(
    conn: &Connection,
    code: &str,
    object_kind: &str,
    object_id: &str,
) -> Result<bool, AppError> {
    // A zero aggregate or an empty mismatch view cannot prove that a missing
    // source was repaired. Other checks below require positive evidence.
    let source = match (code, object_kind) {
        (_, "journal") => Some("SELECT 1 FROM market_journal_transactions WHERE id=?1"),
        ("wallet_projection_mismatch", "wallet") => Some("SELECT 1 FROM market_wallet_accounts WHERE user_id=?1"),
        ("provider_liability_mismatch", "provider") => Some("SELECT 1 FROM market_provider_earning_lots WHERE provider_user_id=?1
            UNION ALL SELECT 1 FROM client_termination_compensations WHERE provider_user_id=?1
            UNION ALL SELECT 1 FROM share_termination_income WHERE provider_user_id=?1
            UNION ALL SELECT 1 FROM market_journal_postings WHERE subject_id=?1 AND account_kind IN ('provider_pending','provider_available','provider_held')"),
        ("wallet_pending_transfer_mismatch", "wallet_transfer") => Some("SELECT 1 FROM market_wallet_pending_transfers WHERE id=?1"),
        _ => None,
    };
    if let Some(sql) = source
        && !conn.query_row(&format!("SELECT EXISTS({sql})"), params![object_id], |r| {
            r.get::<_, bool>(0)
        })?
    {
        return Ok(true);
    }
    match (code, object_kind) {
        (code, kind) if code.starts_with("voucher_") && (code.strip_suffix("_mismatch") == Some(kind) || (code == "voucher_orphan_journal" && kind == "journal")) => crate::market_vouchers::evidence_broken_tx(conn,code,object_id),
        ("client_termination_evidence_mismatch","client_termination") => Ok(!crate::client_market_termination::evidence_valid_tx(conn,object_id)?),
        ("client_termination_orphan_journal","journal") => conn.query_row("SELECT EXISTS(SELECT 1 FROM market_journal_transactions j
            WHERE j.id=?1 AND j.source_kind IN ('client_termination','client_compensation')
            AND NOT EXISTS(SELECT 1 FROM client_termination_events e WHERE e.journal_id=j.id))",params![object_id],|r|r.get(0))
            .map_err(db_error("recheck Client termination orphan journal")),
        ("share_termination_evidence_mismatch","share_termination") => Ok(!crate::share_market_termination::evidence_valid_tx(conn,object_id)?),
        ("share_termination_orphan_journal","journal") => conn.query_row("SELECT EXISTS(SELECT 1 FROM market_journal_transactions j WHERE id=?1 AND source_kind IN('share_termination','share_compensation') AND NOT EXISTS(SELECT 1 FROM share_termination_events e WHERE e.journal_id=j.id))",params![object_id],|r|r.get(0)).map_err(db_error("recheck Share orphan journal")),
        ("earning_conversion_allocation_mismatch", "earning_lot") =>
            Ok(!crate::market_earning_conversions::lot_evidence_valid_tx(conn, object_id)?),
        ("earning_conversion_missing_evidence", "earning_conversion") =>
            conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM market_verified_earning_conversion_evidence WHERE id = ?1)",
                params![object_id], |r| r.get(0)).map_err(db_error("recheck earning conversion evidence")),
        ("earning_conversion_orphan_journal", "journal") =>
            conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM market_earning_wallet_conversions c
                JOIN market_verified_earning_conversion_evidence e ON e.id = c.id WHERE c.journal_id = ?1)",
                params![object_id], |r| r.get(0)).map_err(db_error("recheck orphan earning conversion")),
        ("commission_evidence_mismatch", "earning_lot") => Ok(!crate::market_commission::lot_evidence_valid_tx(conn, object_id)?),
        ("token_order_mismatch","token_order")=>Ok(!crate::token_market::verified_tx(conn,object_id)?),
        ("token_order_orphan_journal","journal")=>Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM market_journal_transactions j WHERE j.id=?1 AND j.source_kind='token_order'
        AND NOT EXISTS(SELECT 1 FROM token_market_orders o WHERE o.id=j.source_id))",params![object_id],|r|r.get(0))?),
        ("share_daily_mismatch","share_daily_lot")=>crate::share_daily::lot_mismatched_tx(conn,object_id),
        ("client_cover_mismatch","service_evidence")=>client_cover::mismatch_tx(conn,object_id),
        ("client_cover_orphan_journal","journal")=>Ok(conn.query_row(&format!("SELECT EXISTS({CLIENT_COVER_ORPHAN_SQL} AND j.id=?1)"),params![object_id],|r|r.get(0))?),
        ("share_daily_orphan_journal","journal")=>Ok(conn.query_row(&format!("SELECT EXISTS({SHARE_DAILY_ORPHAN_SQL} AND j.id=?1)"),params![object_id],|r|r.get(0))?),
        ("commission_orphan_journal", "journal") => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_journal_transactions j
                WHERE j.id = ?1 AND j.source_kind = 'earning_lot' AND j.action = 'commission'
                  AND NOT EXISTS(SELECT 1 FROM market_commission_splits WHERE allocation_journal_id = j.id))
              OR EXISTS(SELECT 1 FROM market_journal_postings p WHERE p.journal_id = ?1
                AND p.account_kind IN ('platform_commission_pending', 'platform_commission_revenue')
                AND NOT EXISTS(SELECT 1 FROM market_provider_earning_lots l WHERE l.id = p.subject_id)
                AND NOT EXISTS(SELECT 1 FROM token_market_commission_evidence e WHERE e.journal_id=p.journal_id AND e.subject_id=p.subject_id)
                AND NOT EXISTS(SELECT 1 FROM share_daily_commission_evidence e WHERE e.journal_id=p.journal_id AND e.subject_id=p.subject_id))",
            params![object_id], |r| r.get(0)).map_err(db_error("recheck orphan commission journal")),
        // A service-reconcile failure is a transient settlement error, not a
        // money mismatch; there is no invariant to recheck, so it is always
        // resolvable (and the worker pages the Owner separately).
        ("wallet_service_reconcile_failed", "platform_contract") => Ok(false),
        ("wallet_projection_mismatch", "wallet") => {
            Ok(reconcile_wallet_tx(conn, object_id).is_err())
        }
        ("provider_liability_mismatch", "provider") => {
            let summary = provider_summary_tx(conn, object_id)?;
            let (pending, available, held): (i64, i64, i64) = conn
                .query_row(
                    "SELECT
                        COALESCE(SUM(CASE WHEN account_kind = 'provider_pending' THEN signed_units ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN account_kind = 'provider_available' THEN signed_units ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN account_kind = 'provider_held' THEN signed_units ELSE 0 END), 0)
                     FROM market_journal_postings WHERE subject_id = ?1
                       AND account_kind IN ('provider_pending', 'provider_available', 'provider_held')",
                    params![object_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .map_err(db_error("recheck Provider liability"))?;
            Ok(pending != -summary.pending_units
                || available != -summary.available_units
                || held != -summary.withdrawal_held_units)
        }
        ("share_addon_mismatch", "addon") => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM share_addon_finance_mismatches WHERE id=?1)
             OR NOT EXISTS(SELECT 1 FROM share_addon_orders WHERE id=?1)",
            params![object_id], |r| r.get(0)).map_err(db_error("recheck Share add-on")),
        ("period_unfulfilled_mismatch", "period") => {
            let projection = conn
                .query_row(
                    "SELECT period.amount_units - period.fulfilled_units - period.refunded_units - period.termination_compensation_units - period.share_quota_units,
                        COALESCE((SELECT SUM(signed_units) FROM market_journal_postings
                                  WHERE account_kind = 'unfulfilled' AND subject_id = period.id), 0)
                     FROM market_platform_periods period WHERE period.id = ?1",
                    params![object_id],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()
                .map_err(db_error("recheck unfulfilled period"))?;
            Ok(projection.is_none_or(|(remaining, ledger)| ledger != -remaining))
        }
        ("journal_unsealed", "journal") => {
            let state = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM market_journal_seals WHERE journal_id = ?1)
                     FROM market_journal_transactions WHERE id = ?1",
                    params![object_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(db_error("recheck journal seal"))?;
            Ok(state != Some(1))
        }
        ("credited_topup_missing_evidence", "topup") => {
            conn.query_row(
                "SELECT NOT EXISTS (SELECT 1 FROM market_completed_topup_evidence WHERE id = ?1)",
                params![object_id], |row| row.get(0),
            ).map_err(db_error("recheck credited top-up"))
        }
        ("wallet_transfer_missing_evidence", "wallet_transfer") => {
            conn.query_row("SELECT NOT EXISTS (SELECT 1 FROM market_verified_wallet_transfer_evidence WHERE id = ?1)",
                params![object_id], |row| row.get(0)).map_err(db_error("recheck wallet transfer"))
        }
        ("wallet_pending_transfer_mismatch", "wallet_transfer") => conn
            .query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM ({PENDING_TRANSFER_MISMATCH_SQL}) WHERE id = ?1)"),
                params![object_id],
                |row| row.get(0),
            )
            .map_err(db_error("recheck pending wallet transfer")),
        ("wallet_transfer_return_missing_evidence","wallet_transfer_return") => conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM market_verified_transfer_return_evidence WHERE id=?1)",params![object_id],|r|r.get(0)).map_err(db_error("recheck transfer return")),
        ("wallet_transfer_return_orphan_journal","journal") => conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM market_transfer_returns r JOIN market_verified_transfer_return_evidence e ON e.id=r.id WHERE r.journal_id=?1)",params![object_id],|r|r.get(0)).map_err(db_error("recheck orphan return")),
        ("financial_request_proof_invalid","financial_request_proof") => {
            let (key,sig,payload):(String,String,String)=conn.query_row("SELECT public_key,signature,canonical FROM market_financial_request_proofs WHERE id=?1",params![object_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(db_error("recheck request signature"))?;
            Ok(crate::market_security::verify_signature(&key,&sig,&payload).is_err())
        }
        ("wallet_transfer_orphan_journal", "journal") => {
            conn.query_row("SELECT NOT EXISTS (SELECT 1 FROM market_wallet_transfers t
                JOIN market_verified_wallet_transfer_evidence e ON e.id = t.id WHERE t.journal_id = ?1)",
                params![object_id], |row| row.get(0)).map_err(db_error("recheck orphan transfer journal"))
        }
        ("paid_payout_missing_evidence", "provider_withdrawal" | "buyer_refund") => {
            let (table, network_join, network_column, journal_kind, held_kind, held_subject) =
                if object_kind == "provider_withdrawal" {
                    (
                        "market_payout_requests",
                        "JOIN market_payout_destinations destination ON destination.id = payout.destination_id",
                        "destination.network",
                        "payout",
                        "provider_held",
                        "payout.provider_user_id",
                    )
                } else {
                    (
                        "market_buyer_refund_requests",
                        "",
                        "payout.network",
                        "buyer_refund",
                        "buyer_refund_held",
                        "payout.id",
                    )
                };
            let sql = format!(
                "SELECT payout.status, payout.external_reference,
                        payout.amount_units / ?2, {network_column},
                        receipt.external_reference, receipt.amount_minor, receipt.network,
                        paid_journal.id, paid_seal.journal_id, payout.amount_units,
                        (SELECT COALESCE(SUM(posting.signed_units), 0)
                           FROM market_journal_postings posting
                          WHERE posting.journal_id = paid_journal.id
                            AND posting.account_kind = '{held_kind}'
                            AND posting.subject_id = {held_subject}),
                        (SELECT COALESCE(SUM(posting.signed_units), 0)
                           FROM market_journal_postings posting
                          WHERE posting.journal_id = paid_journal.id
                            AND posting.account_kind = 'owner_clearing'
                            AND posting.subject_id = 'owner')
                 FROM {table} payout {network_join}
                 LEFT JOIN market_external_payout_receipts receipt
                   ON receipt.object_kind = ?3 AND receipt.object_id = payout.id
                 LEFT JOIN market_journal_transactions paid_journal
                   ON paid_journal.source_kind = '{journal_kind}'
                  AND paid_journal.source_id = payout.id AND paid_journal.action = 'paid'
                 LEFT JOIN market_journal_seals paid_seal
                   ON paid_seal.journal_id = paid_journal.id
                 WHERE payout.id = ?1"
            );
            let state = conn
                .query_row(
                    &sql,
                    params![
                        object_id,
                        crate::market_common::MONEY_UNITS_PER_MINOR,
                        object_kind
                    ],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, i64>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, Option<i64>>(5)?,
                            row.get::<_, Option<String>>(6)?,
                            row.get::<_, Option<String>>(7)?,
                            row.get::<_, Option<String>>(8)?,
                            row.get::<_, i64>(9)?,
                            row.get::<_, i64>(10)?,
                            row.get::<_, i64>(11)?,
                        ))
                    },
                )
                .optional()
                .map_err(db_error("recheck external payout receipt"))?;
            Ok(state.is_none_or(
                |(
                    status,
                    reference,
                    amount,
                    network,
                    receipt_ref,
                    receipt_amount,
                    receipt_network,
                    journal,
                    seal,
                    amount_units,
                    held_posting,
                    clearing_posting,
                )| {
                    status != "paid"
                        || reference != receipt_ref
                        || receipt_amount != Some(amount)
                        || receipt_network.as_deref() != Some(network.as_str())
                        || journal.is_none()
                        || seal.is_none()
                        || held_posting != amount_units
                        || clearing_posting != -amount_units
                },
            ))
        }
        _ => Err(AppError::Conflict(
            "reconciliation case identity is not recognized".into(),
        )),
    }
}

/// Resolution is an audited acknowledgement, never an accounting entry. A
/// critical case can close only after its exact invariant is independently
/// rechecked against immutable evidence and current projections.
pub(crate) fn resolve_case_tx(
    conn: &Connection,
    case_id: &str,
    actor: &str,
    reason: &str,
    now: &str,
) -> Result<(), AppError> {
    if actor.is_empty()
        || !(3..=64).contains(&reason.len())
        || !reason
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(AppError::BadRequest(
            "a short audit reason code is required".into(),
        ));
    }
    let (code, kind, object_id, status): (String, String, String, String) = conn
        .query_row(
            "SELECT code, object_kind, object_id, status
             FROM market_finance_reconciliation_cases WHERE id = ?1",
            params![case_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .map_err(db_error("read market finance case for resolution"))?;
    if status != "open" {
        return Err(AppError::Conflict(
            "market finance case is already resolved".into(),
        ));
    }
    if CRITICAL_CODES.contains(&code.as_str())
        && critical_case_still_failed_tx(conn, &code, &kind, &object_id)?
    {
        return Err(AppError::Conflict(
            "market finance mismatch is still present".into(),
        ));
    }
    let changed = conn
        .execute(
            "UPDATE market_finance_reconciliation_cases
             SET status = 'resolved', resolved_at = ?2 WHERE id = ?1 AND status = 'open'",
            params![case_id, now],
        )
        .map_err(db_error("resolve market finance case"))?;
    if changed != 1 {
        return Err(AppError::Conflict("market finance case changed".into()));
    }
    if code == "token_order_mismatch" && kind == "token_order" {
        conn.execute(
            "UPDATE token_market_reviews SET valid=NULL WHERE order_id=?1",
            params![object_id],
        )?;
    }
    if code == "wallet_service_reconcile_failed" && kind == "platform_contract" {
        // Resolution mirrors the signal raised when the case was opened. The
        // identical fingerprint turns the alert into a single resolved event.
        crate::market_notifications::owner_signal_tx(
            conn,
            "wallet_contract_reconcile_failed",
            "platform_contract",
            &object_id,
            serde_json::json!({
                "summary": format!("rental contract {object_id} review case resolved"),
                "contractId": object_id,
                "caseId": case_id,
            }),
            now,
            true,
        )?;
    }
    conn.execute(
        "INSERT INTO market_finance_audit_events
            (id, actor_user_id, action, object_kind, object_id, reason_code, created_at)
         VALUES (?1, ?2, 'reconciliation_case_resolved', 'finance_case', ?3, ?4, ?5)",
        params![Uuid::new_v4().to_string(), actor, case_id, reason, now],
    )
    .map_err(db_error("audit market finance case resolution"))?;
    // A case that froze contract earnings releases exactly the holds it
    // placed. Holds from other causes on the same lots remain.
    if kind == "platform_contract"
        && let Some(hold_kind) = crate::market_finance::hold_kind_for_case(&code)
    {
        crate::market_finance::release_earning_holds_tx(
            conn, hold_kind, &object_id, actor, reason, now,
        )?;
    }
    if code == "earning_unlock_failed" && kind == "earning_lot" {
        crate::market_finance::release_earning_holds_tx(
            conn, "manual", &object_id, actor, reason, now,
        )?;
    }
    if code == "earning_hold_legacy" && kind == "provider" {
        crate::market_finance::release_earning_holds_tx(
            conn,
            "legacy_unknown",
            &object_id,
            actor,
            reason,
            now,
        )?;
    }
    Ok(())
}

/// Durable keyset pagination over findings, with wraparound. Persistent bad
/// rows in the first page cannot hide a later finding from an audit run.
pub(crate) fn fair_ids_tx(
    conn: &Connection,
    name: &str,
    sql: &str,
    values: Vec<crate::db::types::Value>,
    time: &str,
) -> Result<Vec<String>, AppError> {
    let cursor: String = conn
        .query_row(
            "SELECT last_id FROM market_financial_audit_cursors WHERE name=?1",
            params![name],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_error("read audit cursor"))?
        .unwrap_or_default();
    let base = sql.trim().trim_end_matches("LIMIT 100").trim();
    let query = format!(
        "WITH candidates(id) AS ({base}) SELECT DISTINCT id FROM candidates WHERE id>?{} ORDER BY id LIMIT 100",
        values.len() + 1
    );
    let read = |after: &str| -> Result<Vec<String>, AppError> {
        let mut args = values.clone();
        args.push(crate::db::types::Value::Text(after.into()));
        let mut q = conn
            .prepare(&query)
            .map_err(db_error("prepare fair finance audit"))?;
        q.query_map(args, |r| r.get(0))
            .map_err(db_error("query fair finance audit"))?
            .collect::<crate::db::Result<Vec<_>>>()
            .map_err(db_error("read fair finance audit"))
    };
    let mut ids = read(&cursor)?;
    if ids.is_empty() && !cursor.is_empty() {
        ids = read("")?;
    }
    conn.execute("INSERT INTO market_financial_audit_cursors(name,last_id,updated_at) VALUES(?1,?2,?3) ON CONFLICT(name) DO UPDATE SET last_id=excluded.last_id,updated_at=excluded.updated_at",params![name,ids.last().map(String::as_str).unwrap_or(""),time]).map_err(db_error("advance finance audit cursor"))?;
    Ok(ids)
}

fn recheck_candidates_sql() -> String {
    format!(
        "SELECT id FROM {CASES} WHERE status='open' AND object_kind!='topup'
        AND code!='credited_topup_missing_evidence' AND code IN ('{}')",
        CRITICAL_CODES.join("','")
    )
}

pub(crate) fn recovered_case_count_tx(conn: &Connection, now: &str) -> Result<usize, AppError> {
    let ids = fair_ids_tx(
        conn,
        "finance_recheck",
        &recheck_candidates_sql(),
        vec![],
        now,
    )?;
    let mut recovered = 0;
    for id in ids {
        let result = conn.query_row(
            "SELECT code,object_kind,object_id FROM market_finance_reconciliation_cases WHERE id=?1",
            params![id], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)));
        if let Ok((code, kind, object)) = result
            && matches!(
                critical_case_still_failed_tx(conn, &code, &kind, &object),
                Ok(false)
            )
        {
            recovered += 1;
        }
    }
    Ok(recovered)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecheckPage {
    pub checked: usize,
    pub closed: usize,
    pub next_cursor: Option<String>,
}

pub(crate) fn recheck_page_tx(
    conn: &Connection,
    actor: &str,
    after: &str,
    started: &str,
    now: &str,
) -> Result<RecheckPage, AppError> {
    let mut stmt = conn.prepare(&format!(
        "{} AND id>?1 AND julianday(created_at)<=julianday(?2) ORDER BY id LIMIT 201",
        recheck_candidates_sql()
    ))?;
    let mut ids = stmt
        .query_map(params![after, started], |r| r.get::<_, String>(0))?
        .collect::<crate::db::Result<Vec<_>>>()?;
    let next_cursor = (ids.len() > 200).then(|| ids[199].clone());
    ids.truncate(200);
    let mut closed = 0;
    for id in &ids {
        // Resolution rechecks the evidence itself. A late failure (including
        // the audit insert) must roll back the whole case, not the page.
        conn.execute_batch("SAVEPOINT finance_case")?;
        match resolve_case_tx(conn, id, actor, "rechecked_ok", now) {
            Ok(()) => {
                conn.execute_batch("RELEASE finance_case")?;
                closed += 1;
            }
            Err(_) => conn.execute_batch("ROLLBACK TO finance_case; RELEASE finance_case")?,
        }
    }
    sync_hold_notices_tx(conn, now)?;
    Ok(RecheckPage {
        checked: ids.len(),
        closed,
        next_cursor,
    })
}

pub(crate) fn audit_finance_tx(conn: &Connection, now: &str) -> Result<usize, AppError> {
    let mut opened = crate::market_vouchers::audit_tx(conn, now)?;
    for id in fair_ids_tx(
        conn,
        "token_orders",
        "SELECT id FROM token_market_orders",
        vec![],
        now,
    )? {
        if !crate::token_market::verified_tx(conn, &id)? {
            opened += case_tx(conn, "token_order_mismatch", "token_order", &id, now)?;
        }
    }
    let cursor: String = conn
        .query_row(
            "SELECT share_termination_audit_cursor FROM market_finance_control WHERE id=1",
            [],
            |r| r.get(0),
        )
        .map_err(db_error("read Share audit cursor"))?;
    let ids = {
        let mut q = conn
            .prepare("SELECT id FROM share_market_terminations WHERE id>?1 ORDER BY id LIMIT 100")
            .map_err(db_error("scan Share audit"))?;
        q.query_map(params![cursor], |r| r.get::<_, String>(0))
            .map_err(db_error("query Share audit"))?
            .collect::<crate::db::Result<Vec<_>>>()
            .map_err(db_error("read Share audit"))?
    };
    for id in &ids {
        if !crate::share_market_termination::evidence_valid_tx(conn, id).unwrap_or(false) {
            opened += case_tx(
                conn,
                "share_termination_evidence_mismatch",
                "share_termination",
                id,
                now,
            )?;
        }
    }
    conn.execute(
        "UPDATE market_finance_control SET share_termination_audit_cursor=?1 WHERE id=1",
        params![ids.last().map(String::as_str).unwrap_or("")],
    )
    .map_err(db_error("advance Share audit cursor"))?;
    let ids = fair_ids_tx(
        conn,
        "share_orphan_journals",
        "SELECT id FROM market_journal_transactions j WHERE source_kind IN('share_termination','share_compensation') AND NOT EXISTS(SELECT 1 FROM share_termination_events e WHERE e.journal_id=j.id)",
        vec![],
        now,
    )?;
    for id in ids {
        opened += case_tx(
            conn,
            "share_termination_orphan_journal",
            "journal",
            &id,
            now,
        )?;
    }
    let termination_ids = {
        let mut s = conn
            .prepare("SELECT id FROM client_market_terminations")
            .map_err(db_error("prepare Client termination audit"))?;
        s.query_map([], |r| r.get::<_, String>(0))
            .map_err(db_error("query Client termination audit"))?
            .collect::<crate::db::Result<Vec<_>>>()
            .map_err(db_error("read Client termination audit"))?
    };
    for id in termination_ids {
        if !crate::client_market_termination::evidence_valid_tx(conn, &id)? {
            opened += case_tx(
                conn,
                "client_termination_evidence_mismatch",
                "client_termination",
                &id,
                now,
            )?;
        }
    }
    let orphan_ids = fair_ids_tx(
        conn,
        "client_orphan_journals",
        "SELECT id FROM market_journal_transactions j WHERE source_kind IN('client_termination','client_compensation') AND NOT EXISTS(SELECT 1 FROM client_termination_events e WHERE e.journal_id=j.id)",
        vec![],
        now,
    )?;
    for id in orphan_ids {
        opened += case_tx(
            conn,
            "client_termination_orphan_journal",
            "journal",
            &id,
            now,
        )?;
    }
    let unsealed = fair_ids_tx(
        conn,
        "unsealed_journals",
        "SELECT j.id FROM market_journal_transactions j LEFT JOIN market_journal_seals s ON s.journal_id=j.id WHERE s.journal_id IS NULL",
        vec![],
        now,
    )?;
    for id in unsealed {
        opened += case_tx(conn, "journal_unsealed", "journal", &id, now)?;
    }

    let mut statement = conn
        .prepare(
            "SELECT user_id FROM market_wallet_accounts
         UNION SELECT subject_id FROM market_journal_postings
           WHERE account_kind IN ('wallet_available', 'wallet_held')
         UNION SELECT user_id FROM market_wallet_holds",
        )
        .map_err(db_error("prepare wallet projection audit"))?;
    let users = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(db_error("query wallet projection audit"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error("read wallet projection audit"))?;
    for user in users {
        if reconcile_wallet_tx(conn, &user).is_err() {
            opened += case_tx(conn, "wallet_projection_mismatch", "wallet", &user, now)?;
        }
    }

    let mut statement = conn
        .prepare(
            "SELECT provider_user_id FROM market_provider_earning_lots
         UNION SELECT provider_user_id FROM client_termination_compensations
         UNION SELECT provider_user_id FROM share_termination_income
         UNION SELECT subject_id FROM market_journal_postings
           WHERE account_kind IN ('provider_pending', 'provider_available', 'provider_held')",
        )
        .map_err(db_error("prepare Provider liability audit"))?;
    let providers = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(db_error("query Provider liability audit"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error("read Provider liability audit"))?;
    for provider in providers {
        let projection = provider_summary_tx(conn, &provider);
        let ledger: Result<(i64, i64, i64), AppError> = conn.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN account_kind = 'provider_pending' THEN signed_units ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN account_kind = 'provider_available' THEN signed_units ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN account_kind = 'provider_held' THEN signed_units ELSE 0 END), 0)
             FROM market_journal_postings WHERE subject_id = ?1
               AND account_kind IN ('provider_pending', 'provider_available', 'provider_held')",
            params![provider], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).map_err(db_error("read Provider liability journal"));
        let matches = match (projection, ledger) {
            (Ok(projection), Ok((pending, available, held))) => {
                pending == -projection.pending_units
                    && available == -projection.available_units
                    && held == -projection.withdrawal_held_units
            }
            _ => false,
        };
        if !matches {
            opened += case_tx(
                conn,
                "provider_liability_mismatch",
                "provider",
                &provider,
                now,
            )?;
        }
    }

    let mismatched_periods=fair_ids_tx(conn,"unfulfilled","SELECT period.id FROM market_platform_periods period
         LEFT JOIN market_journal_postings posting
           ON posting.account_kind = 'unfulfilled' AND posting.subject_id = period.id
         GROUP BY period.id
         HAVING COALESCE(SUM(posting.signed_units), 0)
             != -(period.amount_units - period.fulfilled_units - period.refunded_units - period.termination_compensation_units - period.share_quota_units)
         LIMIT 100",vec![],now)?;
    for id in mismatched_periods {
        opened += case_tx(conn, "period_unfulfilled_mismatch", "period", &id, now)?;
    }

    // Older Client refunds have no platform attribution. Never infer a debt
    // from missing historical probes, which are subject to retention.
    for id in fair_ids_tx(
        conn,
        "client_covers",
        "SELECT id FROM market_platform_service_evidence
         WHERE source_kind='client_host_health' AND reason_code='platform_down'",
        vec![],
        now,
    )? {
        if client_cover::mismatch_tx(conn, &id)? {
            opened += case_tx(conn, "client_cover_mismatch", "service_evidence", &id, now)?;
        }
    }

    for id in fair_ids_tx(
        conn,
        "share_addons",
        "SELECT id FROM share_addon_finance_mismatches",
        vec![],
        now,
    )? {
        opened += case_tx(conn, "share_addon_mismatch", "addon", &id, now)?;
    }
    for id in fair_ids_tx(
        conn,
        "share_daily",
        crate::share_daily::covers::MISMATCHES,
        vec![],
        now,
    )? {
        opened += case_tx(conn, "share_daily_mismatch", "share_daily_lot", &id, now)?;
    }
    let mismatched_topups = fair_ids_tx(
        conn,
        "credited_topups",
        "SELECT topup.id FROM market_topup_orders topup
         WHERE topup.status = 'credited'
           AND NOT EXISTS (SELECT 1 FROM market_completed_topup_evidence e WHERE e.id = topup.id)
         LIMIT 100",
        vec![],
        now,
    )?;
    for id in mismatched_topups {
        opened += case_tx(conn, "credited_topup_missing_evidence", "topup", &id, now)?;
    }

    let cursor: String = conn
        .query_row(
            "SELECT last_lot_id FROM market_commission_audit_cursor WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .map_err(db_error("read commission audit cursor"))?;
    let mut lots = {
        let mut stmt = conn
            .prepare(
                "SELECT id FROM market_provider_earning_lots WHERE id > ?1 ORDER BY id LIMIT 200",
            )
            .map_err(db_error("prepare commission evidence audit"))?;
        stmt.query_map(params![cursor], |r| r.get::<_, String>(0))
            .map_err(db_error("query commission evidence audit"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error("read commission evidence audit"))?
    };
    if lots.is_empty() && !cursor.is_empty() {
        let mut stmt = conn
            .prepare("SELECT id FROM market_provider_earning_lots ORDER BY id LIMIT 200")
            .map_err(db_error("restart commission audit"))?;
        lots = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_error("query restarted commission audit"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error("read restarted commission audit"))?;
    }
    let mut conversion_evidence = crate::market_earning_conversions::EvidenceBatch::default();
    for lot in &lots {
        if !crate::market_commission::lot_evidence_valid_tx(conn, lot)? {
            opened += case_tx(
                conn,
                "commission_evidence_mismatch",
                "earning_lot",
                lot,
                now,
            )?;
        }
        if !conversion_evidence.lot_valid_tx(conn, lot)? {
            opened += case_tx(
                conn,
                "earning_conversion_allocation_mismatch",
                "earning_lot",
                lot,
                now,
            )?;
        }
    }
    conn.execute(
        "UPDATE market_commission_audit_cursor SET last_lot_id = ?1 WHERE id = 1",
        params![lots.last().map(String::as_str).unwrap_or("")],
    )
    .map_err(db_error("advance commission audit cursor"))?;
    // A persistent cursor ensures old and high-volume conversion records are
    // checked eventually without rescanning the whole history on every pass.
    let cursor: String = conn
        .query_row(
            "SELECT earning_conversion_audit_cursor FROM market_finance_control WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .map_err(db_error("read conversion audit cursor"))?;
    let read_batch = |after: &str| -> Result<Vec<String>, AppError> {
        let mut stmt = conn.prepare("SELECT id FROM market_earning_wallet_conversions WHERE id > ?1 ORDER BY id LIMIT 200")
            .map_err(db_error("prepare conversion evidence audit"))?;
        stmt.query_map(params![after], |r| r.get(0))
            .map_err(db_error("query conversion evidence audit"))?
            .collect::<crate::db::Result<Vec<_>>>()
            .map_err(db_error("read conversion evidence audit"))
    };
    let mut conversions = read_batch(&cursor)?;
    if conversions.is_empty() && !cursor.is_empty() {
        conversions = read_batch("")?;
    }
    for id in &conversions {
        let valid: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM market_verified_earning_conversion_evidence WHERE id = ?1)",params![id],|r| r.get(0))
            .map_err(db_error("verify conversion evidence"))?;
        if !valid {
            opened += case_tx(
                conn,
                "earning_conversion_missing_evidence",
                "earning_conversion",
                id,
                now,
            )?;
        }
    }
    conn.execute(
        "UPDATE market_finance_control SET earning_conversion_audit_cursor = ?1 WHERE id = 1",
        params![conversions.last().map(String::as_str).unwrap_or("")],
    )
    .map_err(db_error("advance conversion audit cursor"))?;
    for (sql, code, kind) in [
        ("SELECT id FROM market_journal_transactions j WHERE source_kind='token_order'
        AND NOT EXISTS(SELECT 1 FROM token_market_orders o WHERE o.id=j.source_id) LIMIT 100","token_order_orphan_journal","journal"),
        (SHARE_DAILY_ORPHAN_SQL, "share_daily_orphan_journal", "journal"),
        (CLIENT_COVER_ORPHAN_SQL, "client_cover_orphan_journal", "journal"),
        ("SELECT id FROM market_journal_transactions j WHERE source_kind = 'earning_conversion'
             AND NOT EXISTS(SELECT 1 FROM market_earning_wallet_conversions c WHERE c.journal_id = j.id) LIMIT 100",
            "earning_conversion_orphan_journal", "journal"),
        ("SELECT id FROM market_journal_transactions j WHERE source_kind = 'earning_lot' AND action = 'commission'
              AND NOT EXISTS(SELECT 1 FROM market_commission_splits s WHERE s.allocation_journal_id = j.id)
            UNION SELECT p.journal_id FROM market_journal_postings p
              WHERE p.account_kind IN ('platform_commission_pending', 'platform_commission_revenue')
                AND NOT EXISTS(SELECT 1 FROM market_provider_earning_lots l WHERE l.id = p.subject_id)
                AND NOT EXISTS(SELECT 1 FROM token_market_commission_evidence e WHERE e.journal_id=p.journal_id AND e.subject_id=p.subject_id)
                AND NOT EXISTS(SELECT 1 FROM share_daily_commission_evidence e WHERE e.journal_id=p.journal_id AND e.subject_id=p.subject_id) LIMIT 100",
            "commission_orphan_journal", "journal"),
        ("SELECT id FROM market_wallet_transfers t WHERE NOT EXISTS
            (SELECT 1 FROM market_verified_wallet_transfer_evidence e WHERE e.id = t.id) LIMIT 100",
            "wallet_transfer_missing_evidence", "wallet_transfer"),
        ("SELECT id FROM market_journal_transactions j WHERE source_kind = 'wallet_transfer'
            AND NOT EXISTS (SELECT 1 FROM market_wallet_transfers t WHERE t.journal_id = j.id) LIMIT 100",
            "wallet_transfer_orphan_journal", "journal"),
        (PENDING_TRANSFER_MISMATCH_LIMITED, "wallet_pending_transfer_mismatch", "wallet_transfer"),
    ] {
        let ids=fair_ids_tx(conn,code,sql,vec![],now)?;
        for id in ids { opened += case_tx(conn, code, kind, &id, now)?; }
    }

    for (table, kind, network_join, expected_network, journal_kind, held_kind, held_subject) in [
        (
            "market_payout_requests",
            "provider_withdrawal",
            "JOIN market_payout_destinations destination ON destination.id = payout.destination_id",
            "destination.network",
            "payout",
            "provider_held",
            "payout.provider_user_id",
        ),
        (
            "market_buyer_refund_requests",
            "buyer_refund",
            "",
            "payout.network",
            "buyer_refund",
            "buyer_refund_held",
            "payout.id",
        ),
    ] {
        let sql = format!(
            "SELECT payout.id FROM {table} payout
             {network_join}
             LEFT JOIN market_external_payout_receipts receipt
               ON receipt.object_kind = ?1 AND receipt.object_id = payout.id
             LEFT JOIN market_journal_transactions paid_journal
               ON paid_journal.source_kind = '{journal_kind}'
              AND paid_journal.source_id = payout.id AND paid_journal.action = 'paid'
             LEFT JOIN market_journal_seals paid_seal
               ON paid_seal.journal_id = paid_journal.id
             WHERE payout.status = 'paid'
               AND (receipt.id IS NULL OR receipt.external_reference IS NOT payout.external_reference
                    OR receipt.amount_minor != payout.amount_units / ?2
                    OR receipt.network != {expected_network}
                    OR paid_journal.id IS NULL OR paid_seal.journal_id IS NULL
                    OR (SELECT COALESCE(SUM(posting.signed_units), 0)
                          FROM market_journal_postings posting
                         WHERE posting.journal_id = paid_journal.id
                           AND posting.account_kind = '{held_kind}'
                           AND posting.subject_id = {held_subject}) != payout.amount_units
                    OR (SELECT COALESCE(SUM(posting.signed_units), 0)
                          FROM market_journal_postings posting
                         WHERE posting.journal_id = paid_journal.id
                           AND posting.account_kind = 'owner_clearing'
                           AND posting.subject_id = 'owner') != -payout.amount_units)
             LIMIT 100"
        );
        let mismatched = fair_ids_tx(
            conn,
            &format!("paid_payout:{kind}"),
            &sql,
            vec![
                crate::db::types::Value::Text(kind.into()),
                crate::db::types::Value::Integer(crate::market_common::MONEY_UNITS_PER_MINOR),
            ],
            now,
        )?;
        for id in mismatched {
            opened += case_tx(conn, "paid_payout_missing_evidence", kind, &id, now)?;
        }
    }
    for (sql, code, kind) in [
        (
            "SELECT r.id FROM market_transfer_returns r WHERE r.status='approved' AND NOT EXISTS(SELECT 1 FROM market_verified_transfer_return_evidence e WHERE e.id=r.id)",
            "wallet_transfer_return_missing_evidence",
            "wallet_transfer_return",
        ),
        (
            "SELECT j.id FROM market_journal_transactions j WHERE j.source_kind='wallet_transfer_return' AND NOT EXISTS(SELECT 1 FROM market_transfer_returns r WHERE r.journal_id=j.id)",
            "wallet_transfer_return_orphan_journal",
            "journal",
        ),
    ] {
        for id in fair_ids_tx(conn, code, sql, vec![], now)? {
            opened += case_tx(conn, code, kind, &id, now)?;
        }
    }
    for id in fair_ids_tx(
        conn,
        "financial_proof_signatures",
        "SELECT id FROM market_financial_request_proofs",
        vec![],
        now,
    )? {
        let (key,signature,canonical):(String,String,String)=conn.query_row("SELECT public_key,signature,canonical FROM market_financial_request_proofs WHERE id=?1",params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(db_error("read financial proof audit"))?;
        if crate::market_security::verify_signature(&key, &signature, &canonical).is_err() {
            opened += case_tx(
                conn,
                "financial_request_proof_invalid",
                "financial_request_proof",
                &id,
                now,
            )?;
        }
    }
    sync_hold_notices_tx(conn, now)?;
    Ok(opened)
}

#[cfg(test)]
pub(crate) fn account_and_global_codes() -> impl Iterator<Item = &'static str> {
    ACCOUNT_RULES
        .iter()
        .map(|rule| rule.0)
        .chain(GLOBAL_CODES.iter().copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::TransactionBehavior;
    use crate::market_wallet::{
        Posting, capture_hold_tx, credit_verified_topup_tx, post_journal_tx, reserve_wallet_tx,
    };

    const AT: &str = "2026-12-29T00:00:00Z";

    #[test]
    fn client_cover_audit_rejects_missing_duplicate_wrong_amount_and_wrong_recipient() {
        let c = crate::test_support::database().unwrap();
        crate::market_platform_contracts::client_cover::tests::covered_hour(&c);
        let evidence: String = c
            .query_row(
                "SELECT id FROM market_platform_service_evidence
            WHERE reason_code='platform_down'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let failed = |db: &Connection| {
            critical_case_still_failed_tx(
                db,
                "client_cover_mismatch",
                "service_evidence",
                &evidence,
            )
            .unwrap()
        };
        assert!(!failed(&c));
        for damage in [
            "DROP TRIGGER trg_market_journal_seals_no_delete;
             DROP TRIGGER trg_market_journal_postings_no_delete;
             DROP TRIGGER trg_market_journal_transactions_no_delete;
             DELETE FROM market_journal_seals WHERE journal_id IN (SELECT id FROM market_journal_transactions WHERE action='platform_cover');
             DELETE FROM market_journal_postings WHERE journal_id IN (SELECT id FROM market_journal_transactions WHERE action='platform_cover');
             DELETE FROM market_journal_transactions WHERE action='platform_cover';",
            "DROP TRIGGER trg_market_journal_postings_no_update;
             UPDATE market_journal_postings SET signed_units=2*signed_units
             WHERE journal_id IN (SELECT id FROM market_journal_transactions WHERE action='platform_cover');",
            "DROP TRIGGER trg_market_journal_postings_no_update;
             UPDATE market_journal_postings SET subject_id='other' WHERE subject_id='provider' AND account_kind='wallet_available';",
            // Simulate a broken unique index without changing the real schema.
            "CREATE TEMP VIEW market_journal_transactions AS SELECT * FROM main.market_journal_transactions
             UNION ALL SELECT * FROM main.market_journal_transactions WHERE action='platform_cover';",
        ] {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
            tx.execute_batch(damage).unwrap();
            audit_finance_tx(&tx,AT).unwrap();
            assert!(failed(&tx));
            let case: String = tx.query_row("SELECT id FROM market_finance_reconciliation_cases
                WHERE code='client_cover_mismatch' AND object_id=?1 AND status='open'",params![evidence],|r|r.get(0)).unwrap();
            assert!(resolve_case_tx(&tx,&case,"owner","checked",AT).is_err());
        }
    }

    #[test]
    fn old_client_refunds_need_no_cover_but_an_unearned_cover_is_an_orphan() {
        let c = crate::test_support::database().unwrap();
        let id = crate::market_platform_contracts::tests::client_monthly_fixture(
            &c,
            "2026-01-01T00:00:00+00:00",
            0,
        );
        crate::market_platform_contracts::settle_client_termination_tail_tx(
            &c,
            &id,
            "2026-01-01T01:00:00+00:00",
        )
        .unwrap();
        audit_finance_tx(&c, AT).unwrap();
        assert_eq!(c.query_row("SELECT count(*) FROM market_finance_reconciliation_cases WHERE code LIKE 'client_cover_%'",
            [],|r|r.get::<_,i64>(0)).unwrap(),0);
        let segment: String = c
            .query_row("SELECT id FROM market_platform_monthly_segments", [], |r| {
                r.get(0)
            })
            .unwrap();
        let j = crate::market_wallet::credit_client_cover_tx(&c, "provider", 123, &segment, AT)
            .unwrap();
        audit_finance_tx(&c, AT).unwrap();
        assert!(
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM market_finance_reconciliation_cases
            WHERE code='client_cover_orphan_journal' AND object_id=?1)",
                params![j.id],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        assert!(
            critical_case_still_failed_tx(&c, "client_cover_orphan_journal", "journal", &j.id)
                .unwrap()
        );
    }

    #[test]
    fn review_error_keeps_its_code_and_explains_api_availability() {
        let AppError::Coded {
            status,
            code,
            message,
            ..
        } = finance_hold_error()
        else {
            panic!("missing review code")
        };
        assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(code, "MARKET_FINANCE_HOLD");
        assert_eq!(
            message,
            "This step is paused while we check the records. Your balance is unchanged and API calls keep working."
        );
    }

    #[test]
    fn case_people_match_the_two_write_scopes_for_every_critical_code() {
        let c = crate::test_support::database().unwrap();
        // Isolate the join keys from the unrelated payment evidence and
        // immutability constraints of each market. No real money operations.
        c.execute_batch("
            CREATE TEMP VIEW market_topup_orders AS SELECT 'b' id,'b' user_id;
            CREATE TEMP VIEW market_wallet_transfers AS SELECT 'b' id,'b' sender_user_id,'s' recipient_user_id;
            CREATE TEMP VIEW market_wallet_pending_transfers AS SELECT * FROM market_wallet_transfers;
            CREATE TEMP VIEW market_transfer_returns AS SELECT 'b' id,'b' transfer_id;
            CREATE TEMP VIEW market_financial_request_proofs AS SELECT 'b' id,'b' user_id;
            CREATE TEMP VIEW market_voucher_batches AS SELECT 'b' id,'s' issuer;
            CREATE TEMP VIEW market_voucher_cards AS SELECT 'b' id,'b' batch_id,'b' holder,'r' redeemed_by,'a' redeemed_from;
            CREATE TEMP VIEW market_voucher_orders AS SELECT 'b' id,'b' buyer,'s' seller;
            CREATE TEMP VIEW market_voucher_exports AS SELECT 'b' id,'b' holder;
            CREATE TEMP VIEW market_provider_earning_lots AS SELECT 'b' id,'s' provider_user_id,'d' delivery_slice_id;
            CREATE TEMP VIEW market_earning_wallet_conversions AS SELECT 'b' id,'b' user_id;
            CREATE TEMP VIEW market_earning_conversion_allocations AS SELECT 'b' conversion_id,'b' earning_lot_id;
            CREATE TEMP VIEW token_market_orders AS SELECT 'b' id,'b' buyer,'s' seller;
            CREATE TEMP VIEW share_daily_lots AS SELECT 'b' id,'b' buyer_user_id,'s' provider_user_id;
            CREATE TEMP VIEW share_daily_pool_members AS SELECT 'pool' id,'pool' pool_id,'a' buyer_user_id;
            CREATE TEMP VIEW share_daily_pools AS SELECT 'pool' id,'r' provider_user_id;
            CREATE TEMP VIEW market_platform_contracts AS SELECT * FROM share_daily_lots;
            CREATE TEMP VIEW market_platform_service_evidence AS SELECT 'b' id,'b' contract_id;
            CREATE TEMP VIEW share_addon_orders AS SELECT 'b' id,'b' contract_id;
            CREATE TEMP VIEW client_market_terminations AS SELECT *, 'c' contract_id FROM share_daily_lots;
            CREATE TEMP VIEW share_market_terminations AS SELECT *, 'c' contract_id FROM share_daily_lots;
            CREATE TEMP VIEW market_platform_periods AS SELECT 'b' id,'contract' contract_id;").unwrap();
        for (code, object) in CRITICAL_CODES
            .iter()
            .map(|&code| (code, "b"))
            .chain([("share_daily_mismatch", "pool")])
        {
            let (buyers, providers) = match code {
                "wallet_projection_mismatch"
                | "credited_topup_missing_evidence"
                | "financial_request_proof_invalid"
                | "voucher_export_mismatch" => ("b", ""),
                "wallet_transfer_missing_evidence"
                | "wallet_transfer_return_missing_evidence"
                | "wallet_pending_transfer_mismatch"
                | "voucher_order_mismatch" => ("bs", ""),
                "voucher_card_mismatch" => ("bras", ""),
                "voucher_batch_mismatch" => ("s", ""),
                "provider_liability_mismatch" => ("", "b"),
                "commission_evidence_mismatch" => ("", "s"),
                "client_cover_mismatch" | "earning_conversion_allocation_mismatch" => ("s", "s"),
                "share_daily_mismatch" if object == "pool" => ("ar", "ar"),
                "share_daily_mismatch"
                | "token_order_mismatch"
                | "earning_conversion_missing_evidence" => ("bs", "bs"),
                "share_addon_mismatch"
                | "client_termination_evidence_mismatch"
                | "share_termination_evidence_mismatch" => ("bs", "s"),
                "paid_payout_missing_evidence" | "period_unfulfilled_mismatch" => ("", ""),
                "journal_unsealed" => ("", ""),
                _ if code.ends_with("_orphan_journal") => ("", ""),
                _ => panic!("missing finance scope fixture for {code}"),
            };
            case_tx(&c, code, "fixture", object, AT).unwrap();
            let global = code == "journal_unsealed" || code.ends_with("_orphan_journal");
            let mut q = c
                .prepare(&format!(
                    "SELECT DISTINCT user_id FROM ({})",
                    account_cases_sql(CASES, Role::Both)
                ))
                .unwrap();
            let people = q
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<crate::db::Result<Vec<_>>>()
                .unwrap();
            for id in ["b", "a", "s", "r", "other"] {
                let blocked = |scope| match ensure_finance_scopes_safe_tx(&c, &[scope]) {
                    Ok(()) => false,
                    Err(err) => {
                        assert!(is_finance_hold(&err), "{code}: {err}");
                        true
                    }
                };
                let user = blocked(FinanceScope::User(id));
                let provider = blocked(FinanceScope::Provider(id));
                assert_eq!(
                    (user, provider),
                    (
                        global || buyers.contains(id),
                        global || providers.contains(id)
                    ),
                    "{code} {id}"
                );
                assert_eq!(
                    people.iter().any(|p| p == id),
                    !global && (user || provider),
                    "{code} {id}"
                );
                let hold = finance_hold_tx(&c, id).unwrap();
                assert_eq!(hold.is_some(), user || provider);
                if let Some(hold) = hold {
                    assert_eq!(hold.site_wide, global);
                    assert_eq!(hold.earnings_only, provider && !user, "{code} {id}");
                    assert_eq!(hold.since_at, AT);
                }
            }
            if code == "period_unfulfilled_mismatch" {
                assert!(is_finance_hold(
                    &ensure_finance_scopes_safe_tx(&c, &[FinanceScope::Contract("contract")])
                        .unwrap_err()
                ));
            }
            c.execute("UPDATE market_finance_reconciliation_cases SET status='resolved' WHERE status='open'",[]).unwrap();
        }
    }

    #[test]
    fn hold_notices_follow_transitions_and_wait_for_site_recovery() {
        let c = crate::test_support::database().unwrap();
        let open = |code| {
            case_tx(&c, code, "fixture", "buyer", AT).unwrap();
        };
        let close = |code| {
            c.execute(
                "UPDATE market_finance_reconciliation_cases SET status='resolved' WHERE code=?1",
                params![code],
            )
            .unwrap();
        };
        let states = || {
            sync_hold_notices_tx(&c, AT).unwrap();
            sync_hold_notices_tx(&c, AT).unwrap();
            c.query_row("SELECT COALESCE(group_concat(state,','),'') FROM (
                SELECT json_extract(payload_json,'$.state') state FROM market_notification_outbox
                WHERE event_kind='finance_hold' AND mandatory=1 AND recipient_user_id='buyer' ORDER BY rowid)",[], |r| r.get::<_,String>(0)).unwrap()
        };
        open("journal_unsealed");
        assert_eq!(states(), "");
        close("journal_unsealed");
        open("wallet_projection_mismatch");
        assert_eq!(states(), "started");
        open("provider_liability_mismatch");
        assert_eq!(states(), "started");
        close("wallet_projection_mismatch");
        assert_eq!(states(), "started");
        close("provider_liability_mismatch");
        assert_eq!(states(), "started,ended");
        open("wallet_projection_mismatch");
        assert_eq!(states(), "started,ended,started");
        open("token_order_orphan_journal");
        close("wallet_projection_mismatch");
        assert_eq!(states(), "started,ended,started");
        close("token_order_orphan_journal");
        assert_eq!(states(), "started,ended,started,ended");
        // A seller-side case leaves payments open, so it reads differently.
        open("provider_liability_mismatch");
        assert_eq!(states(), "started,ended,started,ended,earnings");
        open("wallet_projection_mismatch");
        assert_eq!(states(), "started,ended,started,ended,earnings,started");
        close("wallet_projection_mismatch");
        assert_eq!(states(), "started,ended,started,ended,earnings,started");
        close("provider_liability_mismatch");
        assert_eq!(
            states(),
            "started,ended,started,ended,earnings,started,ended"
        );
    }

    #[test]
    fn hourly_scan_only_counts_and_owner_pages_isolate_failed_cases() {
        let c = crate::test_support::database().unwrap();
        c.execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<201)
            INSERT INTO market_wallet_accounts(user_id,created_at,updated_at) SELECT printf('w%03d',i),'2026-12-01','2026-12-01' FROM n;
            INSERT INTO market_finance_reconciliation_cases(id,code,object_kind,object_id,status,created_at)
            SELECT user_id,'wallet_projection_mismatch','wallet',user_id,'open',created_at FROM market_wallet_accounts;
            CREATE TEMP TRIGGER refuse_one_audit BEFORE INSERT ON market_finance_audit_events WHEN NEW.object_id='w150'
            BEGIN SELECT RAISE(ABORT,'test audit failure'); END;").unwrap();
        assert_eq!(recovered_case_count_tx(&c, AT).unwrap(), 100);
        assert_eq!(recovered_case_count_tx(&c, AT).unwrap(), 100);
        assert_eq!(recovered_case_count_tx(&c, AT).unwrap(), 1);
        assert_eq!(critical_case_count_tx(&c).unwrap(), 201);
        c.execute(
            "UPDATE market_wallet_accounts SET posted_units=1 WHERE user_id='w002'",
            [],
        )
        .unwrap();
        for (code, kind) in [
            ("journal_unsealed", "journal"),
            ("wallet_projection_mismatch", "wallet"),
            ("wallet_pending_transfer_mismatch", "wallet_transfer"),
            ("financial_request_proof_invalid", "financial_request_proof"),
            ("token_order_orphan_journal", "journal"),
            ("credited_topup_missing_evidence", "topup"),
            ("unrelated", "wallet"),
        ] {
            case_tx(&c, code, kind, "missing", AT).unwrap();
        }
        let first = recheck_page_tx(&c, "owner", "", AT, AT).unwrap();
        assert_eq!(first.checked, 200);
        let second =
            recheck_page_tx(&c, "owner", first.next_cursor.as_deref().unwrap(), AT, AT).unwrap();
        assert_eq!(second.checked, 6);
        assert!(second.next_cursor.is_none());
        assert_eq!(first.closed + second.closed, 199);
        assert_eq!(critical_case_count_tx(&c).unwrap(), 8);
        assert_eq!(c.query_row("SELECT COUNT(*) FROM market_finance_reconciliation_cases WHERE status='open' AND (id IN ('w002','w150') OR object_id='missing')",[],|r| r.get::<_,i64>(0)).unwrap(),9);
        assert_eq!(c.query_row("SELECT COUNT(DISTINCT object_id) FROM market_finance_audit_events WHERE action='reconciliation_case_resolved'
            AND actor_user_id='owner' AND reason_code='rechecked_ok'",[], |r| r.get::<_,i64>(0)).unwrap(),199);
    }

    #[test]
    fn ten_thousand_cases_use_set_queries_and_one_notice() {
        let mut c = crate::test_support::database().unwrap();
        c.execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<10005)
            INSERT INTO market_financial_request_proofs(id,user_id,session_id,device_id,nonce,binding,canonical,signature,public_key,created_at,expires_at)
            SELECT 'p'||i,'buyer','s','d','n'||i,'','','','','2026-12-01','2027-01-01' FROM n;
            INSERT INTO market_finance_reconciliation_cases(id,code,object_kind,object_id,status,created_at)
            SELECT id,'financial_request_proof_invalid','financial_request_proof',id,'open',created_at FROM market_financial_request_proofs;").unwrap();
        c.query_log = Some(Default::default());
        let summary = case_summary_tx(&c).unwrap();
        assert_eq!(
            (
                summary.open_cases,
                summary.critical_cases,
                summary.held_accounts
            ),
            (10005, 10005, 1)
        );
        assert_eq!(
            (summary.groups[0].count, summary.groups[0].held_accounts),
            (10005, 1)
        );
        assert!(finance_hold_tx(&c, "buyer").unwrap().is_some());
        assert!(finance_hold_tx(&c, "other").unwrap().is_none());
        sync_hold_notices_tx(&c, AT).unwrap();
        assert!(c.query_log.as_ref().unwrap().lock().unwrap().len() <= 5);
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind='finance_hold'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn financial_audit_cursor_reaches_findings_beyond_a_persistent_first_page() {
        let c = crate::test_support::database().unwrap();
        for n in 0..155 {
            c.execute("INSERT INTO market_journal_transactions(id,source_kind,source_id,action,asset_code,fingerprint,created_at) VALUES(?1,'audit_test',?1,'bad','USD','f','2026-11-17T00:00:00Z')",params![format!("fair-{n:04}")]).unwrap();
        }
        audit_finance_tx(&c, "2026-11-17T00:00:01Z").unwrap();
        assert_eq!(c.query_row("SELECT COUNT(*) FROM market_finance_reconciliation_cases WHERE code='journal_unsealed'",[],|r|r.get::<_,i64>(0)).unwrap(),100);
        audit_finance_tx(&c, "2026-11-17T00:00:02Z").unwrap();
        assert_eq!(c.query_row("SELECT COUNT(*) FROM market_finance_reconciliation_cases WHERE code='journal_unsealed'",[],|r|r.get::<_,i64>(0)).unwrap(),155);
        audit_finance_tx(&c, "2026-11-17T00:00:03Z").unwrap();
        assert_eq!(c.query_row("SELECT COUNT(*) FROM market_finance_reconciliation_cases WHERE code='journal_unsealed'",[],|r|r.get::<_,i64>(0)).unwrap(),155);
    }

    #[test]
    fn resolving_a_service_reconcile_case_clears_the_owner_alert() {
        let conn = crate::test_support::database().unwrap();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let at = "2026-01-01T00:00:00+00:00";
        case_tx(
            &tx,
            "wallet_service_reconcile_failed",
            "platform_contract",
            "c",
            at,
        )
        .unwrap();
        let case_id: String = tx
            .query_row(
                "SELECT id FROM market_finance_reconciliation_cases
                 WHERE code = 'wallet_service_reconcile_failed'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        resolve_case_tx(&tx, &case_id, "owner", "cursor_repaired", at).unwrap();
        assert_eq!(
            tx.query_row(
                "SELECT status FROM market_finance_reconciliation_cases WHERE id = ?1",
                params![case_id],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
            "resolved"
        );
        let resolved: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM operator_alert_signal_outbox
                 WHERE kind = 'market_wallet_contract_reconcile_failed'
                   AND transition = 'resolved'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(resolved, 1, "closing the case clears the Owner alert");
        tx.commit().unwrap();
    }

    #[test]
    fn internal_audit_finds_projection_drift_and_blocks_new_money() {
        let conn = crate::test_support::database().unwrap();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let at = "2026-01-01T00:00:00+00:00";
        credit_verified_topup_tx(&tx, "buyer", "topup", 100, "receipt", at).unwrap();
        assert_eq!(audit_finance_tx(&tx, at).unwrap(), 0);
        tx.execute(
            "UPDATE market_wallet_accounts SET posted_units = posted_units - 1 WHERE user_id = 'buyer'",
            [],
        ).unwrap();
        assert_eq!(audit_finance_tx(&tx, at).unwrap(), 1);
        assert_eq!(critical_case_count_tx(&tx).unwrap(), 1);
        let buyer = [FinanceScope::User("buyer")];
        assert!(is_finance_hold(
            &ensure_finance_scopes_safe_tx(&tx, &buyer).unwrap_err()
        ));
        // The hold is scoped: another buyer and an unrelated Provider proceed.
        ensure_finance_scopes_safe_tx(&tx, &[FinanceScope::User("other")]).unwrap();
        ensure_finance_scopes_safe_tx(&tx, &[FinanceScope::Provider("provider")]).unwrap();
        let case_id: String = tx
            .query_row(
                "SELECT id FROM market_finance_reconciliation_cases
                 WHERE code = 'wallet_projection_mismatch' AND object_id = 'buyer'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(resolve_case_tx(&tx, &case_id, "owner", "projection_checked", at).is_err());
        tx.execute(
            "UPDATE market_wallet_accounts SET posted_units = posted_units + 1 WHERE user_id = 'buyer'",
            [],
        )
        .unwrap();
        resolve_case_tx(&tx, &case_id, "owner", "projection_checked", at).unwrap();
        assert_eq!(critical_case_count_tx(&tx).unwrap(), 0);
        ensure_finance_scopes_safe_tx(&tx, &buyer).unwrap();
        assert!(resolve_case_tx(&tx, &case_id, "owner", "projection_checked", at).is_err());
        tx.commit().unwrap();
    }

    #[test]
    fn broken_journal_seal_still_freezes_every_scope() {
        let conn = crate::test_support::database().unwrap();
        case_tx(&conn, "journal_unsealed", "journal", "j1", "2026-01-01").unwrap();
        for scope in [
            FinanceScope::User("u"),
            FinanceScope::Provider("p"),
            FinanceScope::Contract("c"),
            FinanceScope::Payouts,
        ] {
            assert!(ensure_finance_scopes_safe_tx(&conn, &[scope]).is_err());
        }
        case_tx(
            &conn,
            "paid_payout_missing_evidence",
            "buyer_refund",
            "r1",
            "2026-01-01",
        )
        .unwrap();
        conn.execute(
            "UPDATE market_finance_reconciliation_cases SET status = 'resolved'
             WHERE code = 'journal_unsealed'",
            [],
        )
        .unwrap();
        ensure_finance_scopes_safe_tx(&conn, &[FinanceScope::User("u")]).unwrap();
        assert!(ensure_finance_scopes_safe_tx(&conn, &[FinanceScope::Payouts]).is_err());
    }

    #[test]
    fn payout_receipt_case_requires_matching_reference_amount_and_network() {
        let conn = crate::test_support::database().unwrap();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let at = "2026-01-01T00:00:00+00:00";
        credit_verified_topup_tx(&tx, "buyer", "topup", 100, "receipt", at).unwrap();
        let hold_id = reserve_wallet_tx(
            &tx,
            "buyer",
            "buyer_refund",
            "refund",
            "requested",
            8_640_000,
            None,
            at,
        )
        .unwrap();
        tx.execute(
            "INSERT INTO market_buyer_refund_requests
                (id, user_id, hold_id, idempotency_key, request_fingerprint,
                 amount_units, asset_code, network, address, status, external_reference,
                 created_at, updated_at)
             VALUES ('refund', 'buyer', ?1, 'idem', 'fp', 8640000,
                     'USDT', 'TRON', 'address', 'paid', 'transfer', ?2, ?2)",
            params![hold_id, at],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO market_external_payout_receipts
                (id, network, external_reference, object_kind, object_id,
                 amount_minor, recorded_at)
             VALUES ('receipt', 'ETHEREUM', 'transfer', 'buyer_refund', 'refund', 100, ?1)",
            params![at],
        )
        .unwrap();
        assert_eq!(audit_finance_tx(&tx, at).unwrap(), 1);
        let case_id: String = tx
            .query_row(
                "SELECT id FROM market_finance_reconciliation_cases WHERE object_id = 'refund'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(resolve_case_tx(&tx, &case_id, "owner", "receipt_checked", at).is_err());
        tx.execute(
            "UPDATE market_external_payout_receipts SET network = 'TRON' WHERE id = 'receipt'",
            [],
        )
        .unwrap();
        assert!(resolve_case_tx(&tx, &case_id, "owner", "receipt_checked", at).is_err());
        capture_hold_tx(
            &tx,
            &hold_id,
            8_640_000,
            "buyer_refund_held",
            "refund",
            "buyer_refund",
            "refund",
            at,
        )
        .unwrap();
        post_journal_tx(
            &tx,
            "buyer_refund",
            "refund",
            "paid",
            "buyer:8640000:transfer",
            &[
                Posting {
                    kind: "buyer_refund_held",
                    subject_id: "refund",
                    signed_units: 8_640_000,
                },
                Posting {
                    kind: "owner_clearing",
                    subject_id: "owner",
                    signed_units: -8_640_000,
                },
            ],
            at,
        )
        .unwrap();
        resolve_case_tx(&tx, &case_id, "owner", "receipt_checked", at).unwrap();
    }
}
