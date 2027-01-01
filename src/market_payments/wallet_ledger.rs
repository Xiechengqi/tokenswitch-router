//! Read-only projection of wallet postings. Settlement and the balance card
//! continue to use the journal, including reservations that cancel out here.

use chrono::NaiveDate;
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

use super::{AppError, Connection, Page, db_error, params};
use crate::db::{self, OptionalExtension, Row};

pub(crate) mod statement;
#[cfg(test)]
mod tests;

const PAGE_SIZE: usize = 50;
const MAX_DAYS: usize = 31;
const AFTER_HISTORY: &str = "9999-12-31T24";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Market {
    Token,
    Share,
    Client,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    TokenUsage,
    TokenRefund,
    TokenIncome,
    SharePayment,
    ShareRenewal,
    ShareExpand,
    ShareWhole,
    ShareWholeRenewal,
    ShareGroup,
    ShareGroupRenewal,
    ShareIncome,
    ShareRefund,
    ShareDownRefund,
    ShareUnusedRefund,
    ShareClaimRefund,
    ShareSeat,
    ShareSeatRenewal,
    ShareUsage,
    ShareAddon,
    ShareAddonRefund,
    ShareSeatRefund,
    ShareCompensation,
    ClientPayment,
    ClientRenewal,
    ClientUsage,
    ClientRefund,
    ClientCompensation,
    ClientReclaimPay,
    ServicePayment,
    ServiceRenewal,
    ServiceUsage,
    ServiceRefund,
    ServiceDispute,
    EarningConversion,
    Topup,
    TopupReversal,
    ExternalRefund,
    TransferIn,
    TransferOut,
    TransferReturnIn,
    TransferReturnOut,
    VoucherIssue,
    VoucherRedeem,
    LegacyTrade,
    Reserved,
    Released,
    Other,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Detail {
    #[serde(skip_serializing_if = "Option::is_none")]
    requests: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    daily_usd: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    day: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    service_day: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shares: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    days: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    down_seconds: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WalletTransactionView {
    id: String,
    source_kind: String,
    action: String,
    #[serde(serialize_with = "crate::market_wallet::serialize_units")]
    delta_units: i64,
    #[serde(serialize_with = "crate::market_wallet::serialize_units")]
    held_delta_units: i64,
    created_at: String,
    transfer_id: Option<String>,
    counterparty_email: Option<String>,
    legacy_trade: bool,
    kind: Kind,
    market: Option<Market>,
    title: Option<String>,
    /// A buyer's subscription or rental, never an order, key or counterparty.
    target_id: Option<String>,
    detail: Detail,
}

// Each MAX can seek straight to the last matching index entry. Keep functions
// off created_at in both range predicates, including for the very first page.
const PREVIOUS_DAY: &str = "
    SELECT substr(max(stamp), 1, 10) FROM (
        SELECT max(created_at) AS stamp FROM market_journal_postings
        INDEXED BY idx_market_journal_postings_subject
        WHERE account_kind='wallet_available' AND subject_id=?1 AND created_at<?2
        UNION ALL
        SELECT max(created_at) FROM market_journal_postings
        INDEXED BY idx_market_journal_postings_subject
        WHERE account_kind='wallet_held' AND subject_id=?1 AND created_at<?2
    )";

// Bills and individual exports use the same reason. A missing settlement
// leaves it NULL, including for a historical claim.
const DAILY_SETTLEMENT: &str = "
    LEFT JOIN share_daily_settlements d ON d.lot_id=l.id AND d.day=CASE
        WHEN j.source_kind='share_daily_day' AND s.buyer_user_id=?1
        THEN CAST(substr(j.source_id,instr(j.source_id,':')+1) AS INTEGER) END";
const REFUND_REASON: &str = "CASE WHEN d.day IS NOT NULL THEN CASE j.action
    WHEN 'claim' THEN 'claim'
    WHEN 'refund' THEN CASE WHEN d.service_seconds=0 THEN 'unused' ELSE 'down' END
    END END";

// Net the two accounts *before* grouping orders. CROSS JOIN keeps this bounded
// set on the outside of the journal primary-key lookup. A single MAX selects
// the latest contributing journal's compatibility fields in SQLite. Find the
// longest downtime in a separate SELECT so bills has only one MIN/MAX. Only the
// grouped rows cross the libSQL boundary, even on a high-volume Token day.
// ?4 requests individual journals, including zero movements, for admin lookup.
static DAY_ENTRIES: LazyLock<String> = LazyLock::new(|| {
    format!("
    WITH movement AS (
        SELECT journal_id, -sum(signed_units) AS delta,
               -sum(CASE WHEN account_kind='wallet_held' THEN signed_units ELSE 0 END) AS held
        FROM market_journal_postings INDEXED BY idx_market_journal_postings_subject
        WHERE account_kind IN ('wallet_available','wallet_held') AND subject_id=?1
          AND created_at>=?2 AND created_at<?3
        GROUP BY journal_id
        HAVING ?4 OR sum(signed_units)<>0
    ), bills AS (
        SELECT j.id, j.source_kind, j.source_id, j.action, max(j.created_at) AS stamp,
               sum(m.delta) AS delta, sum(m.held) AS held, count(DISTINCT j.source_id) AS requests,
               l.kind AS part, l.period_seq, l.daily_usd, s.whole, s.share_id,
               CASE WHEN s.buyer_user_id=?1 THEN s.id END AS subscription_id,
               {REFUND_REASON} AS refund_reason, d.day AS service_day,
               count(DISTINCT s.share_id) FILTER (WHERE d.day IS NOT NULL) AS shares,
               count(DISTINCT d.day) FILTER (WHERE d.day IS NOT NULL) AS days,
               json_group_array(d.down_seconds) FILTER (WHERE d.day IS NOT NULL) AS downtimes
        FROM movement m
        CROSS JOIN market_journal_transactions j ON j.id=m.journal_id
        LEFT JOIN share_daily_lots l ON l.id=CASE j.source_kind
            WHEN 'share_daily' THEN j.source_id
            WHEN 'share_daily_day' THEN substr(j.source_id,1,instr(j.source_id,':')-1) END
        LEFT JOIN share_daily_subscriptions s ON s.id=l.subscription_id
            AND (s.buyer_user_id=?1 OR s.provider_user_id=?1)
        {DAILY_SETTLEMENT}
        GROUP BY CASE
            WHEN ?4 THEN j.id
            WHEN j.source_kind IN ('token_order','token_market') THEN
                CASE WHEN m.delta<0 THEN 'token:usage'
                     WHEN j.action='refund' THEN 'token:refund' ELSE 'token:income' END
            WHEN j.source_kind='share_daily_day' AND s.share_id IS NOT NULL THEN CASE refund_reason
                WHEN 'down' THEN 'down:'||d.day
                WHEN 'unused' THEN 'unused:'||s.share_id
                WHEN 'claim' THEN 'claim:'||s.share_id||':'||d.day
                ELSE CASE WHEN j.action IN ('credit','platform_cover') THEN 'income:' ELSE 'refund:' END || s.share_id END
            ELSE j.id END
    )
    SELECT b.id,b.source_kind,b.source_id,b.action,b.stamp,b.delta,b.held,b.requests,
           b.part,b.period_seq,b.daily_usd,b.whole,b.subscription_id,sh.subdomain,
           EXISTS(SELECT 1 FROM share_daily_pool_members pm
                  WHERE pm.subscription_id=b.subscription_id),
           t.id,CASE WHEN t.sender_user_id=?1 THEN t.recipient_email ELSE t.sender_email END,
           b.source_kind='c2c_order' OR (b.source_kind='hold' AND EXISTS(
               SELECT 1 FROM market_wallet_holds h WHERE h.id=b.source_id AND h.purpose='c2c')),
           b.refund_reason,date(b.service_day*86400,'unixepoch'),b.shares,b.days,
           CASE WHEN b.refund_reason='down' AND b.shares=1 THEN
               (SELECT max(value) FROM json_each(b.downtimes)) END
    FROM bills b
    LEFT JOIN shares sh ON sh.share_id=b.share_id
    LEFT JOIN market_wallet_transfers t ON b.source_kind='wallet_transfer' AND t.journal_id=b.id
        AND (t.sender_user_id=?1 OR t.recipient_user_id=?1)
    ORDER BY b.stamp DESC,b.id DESC")
});

fn previous_day(conn: &Connection, user: &str, before: &str) -> db::Result<Option<String>> {
    conn.query_row(PREVIOUS_DAY, params![user, before], |r| r.get(0))
}

fn read_history(
    conn: &Connection,
    user: &str,
    before: &str,
    raw: bool,
) -> db::Result<Page<WalletTransactionView>> {
    let mut items = Vec::new();
    let mut day = previous_day(conn, user, before)?;
    let mut statement = conn.prepare(&DAY_ENTRIES)?;
    let mut cursor = None;
    // Raw history has at least one result per day and stops at 50 journals.
    let max_days = if raw { PAGE_SIZE } else { MAX_DAYS };
    for _ in 0..max_days {
        let Some(date) = day else { break };
        // A date prefix excludes every timestamp on the cursor day. The
        // upper bound includes both Z and +00:00, with or without fractions.
        let end = format!("{date}T24");
        for row in statement.query_map(params![user, &date, end, raw], |row| {
            entry(conn, user, row, &date, raw)
        })? {
            items.push(row?);
            if raw && items.len() == PAGE_SIZE {
                return Ok(Page {
                    items,
                    next_cursor: None,
                });
            }
        }
        day = previous_day(conn, user, &date)?;
        cursor = day.as_ref().map(|_| date);
        if items.len() >= PAGE_SIZE {
            break;
        }
    }
    Ok(Page {
        items,
        next_cursor: cursor,
    })
}

pub(super) fn wallet_transactions_tx(
    conn: &Connection,
    user: &str,
    cursor: Option<&str>,
) -> Result<Page<WalletTransactionView>, AppError> {
    if let Some(value) = cursor
        && (value.len() != 10
            || !NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .is_ok_and(|date| date.to_string() == value))
    {
        return Err(AppError::BadRequest(
            "wallet cursor must be a UTC date (YYYY-MM-DD), not a journal ID".into(),
        ));
    }
    read_history(conn, user, cursor.unwrap_or(AFTER_HISTORY), false)
        .map_err(db_error("read wallet bills"))
}

pub(super) fn recent_journals_tx(
    conn: &Connection,
    user: &str,
) -> Result<Vec<WalletTransactionView>, AppError> {
    read_history(conn, user, AFTER_HISTORY, true)
        .map(|page| page.items)
        .map_err(db_error("read recent wallet journals"))
}

#[derive(Default)]
struct Subject {
    market: Option<Market>,
    title: Option<String>,
    target_id: Option<String>,
    /// A service dispute that settled an early Client reclaim.
    reclaim: bool,
}

impl Subject {
    fn source<'a>(&self, source: &'a str) -> &'a str {
        if self.reclaim {
            "client_reclaim"
        } else {
            source
        }
    }
}

fn product_market(product: &str) -> Option<Market> {
    match product {
        "share" => Some(Market::Share),
        "client_host" | "client_reclaim" => Some(Market::Client),
        _ => None,
    }
}

/// Resolve names only for the buyer's detail view, using the same destinations as bills.
pub(super) fn upcoming_tx(conn: &Connection, user: &str, now: i64) -> Result<Value, AppError> {
    use crate::share_daily::renewal_plan::{self, Source};

    let plan = renewal_plan::next_month(conn, user, now)?;
    if plan.charges.is_empty() {
        return Ok(Value::Null);
    }
    let mut items = Vec::with_capacity(plan.charges.len());
    for d in &plan.charges {
        let (kind, title, target) = match &d.source {
            Source::Daily(i) => {
                let (id, subdomain) = plan.daily_target(*i);
                (
                    Kind::ShareRenewal,
                    subdomain.map(str::to_owned),
                    Some(id.to_owned()),
                )
            }
            Source::Monthly { contract, client } => {
                let subject =
                    lookup_service_subject(conn, user, "platform_contract", contract, "renew")?;
                let kind = if *client {
                    Kind::ClientRenewal
                } else {
                    Kind::ShareSeatRenewal
                };
                (kind, subject.title, subject.target_id)
            }
        };
        items.push(json!({
            "atMs": d.at.timestamp_millis(), "kind": kind, "title": title, "targetId": target,
            "amountUnits": d.amount.to_string(), "remainingUnits": d.remaining.to_string(),
        }));
    }
    let mut view = plan.totals();
    view["items"] = items.into();
    view["recentTokenSpend"] =
        (crate::token_market::spend::balance_tx(conn, user, now)?.per_day > 0).into();
    Ok(view)
}

// One indexed projection for individual bills, upcoming charges and bulk reads.
// ?1 is the viewer. Return a single nullable tuple so a missing historical
// contract never drops or multiplies a journal in the outer query.
const SERVICE_SUBJECT: &str = "
    CASE j.source_kind
    WHEN 'client_termination' THEN (
        SELECT json_array('client_host',coalesce(l.host_label,r.client_subdomain,l.alias),coalesce(r.id,l.id))
        FROM client_market_terminations t
        LEFT JOIN client_market_rental_identities r ON r.installation_id=t.installation_id AND r.buyer_user_id=?1
        LEFT JOIN online_client_leases l ON l.id=t.installation_id AND l.buyer_id=?1
        WHERE t.id=j.source_id AND t.buyer_user_id=?1)
    WHEN 'client_compensation' THEN (
        SELECT json_array('client_host',coalesce(l.host_label,r.client_subdomain,l.alias),NULL)
        FROM client_market_terminations t
        LEFT JOIN client_market_rental_identities r ON r.installation_id=t.installation_id
        LEFT JOIN online_client_leases l ON l.id=t.installation_id
        WHERE t.id=j.source_id AND t.provider_user_id=?1)
    WHEN 'share_addon' THEN (
        SELECT json_array('share',sh.subdomain,a.subscription_id) FROM share_addon_orders a
        LEFT JOIN shares sh ON sh.share_id=a.share_id WHERE a.id=j.source_id AND a.buyer_id=?1)
    WHEN 'share_compensation' THEN (
        SELECT json_array('share',sh.subdomain,NULL) FROM share_termination_income i
        JOIN share_market_terminations t ON t.id=i.termination_id
        LEFT JOIN shares sh ON sh.share_id=t.share_id WHERE i.id=j.source_id AND i.provider_user_id=?1)
    WHEN 'share_termination' THEN (
        SELECT json_array('share',sh.subdomain,t.subscription_id) FROM share_market_terminations t
        LEFT JOIN shares sh ON sh.share_id=t.share_id WHERE t.id=j.source_id AND t.buyer_user_id=?1)
    WHEN 'earning_conversion' THEN (
        SELECT json_array(CASE WHEN min(s.contract_kind)=max(s.contract_kind)
                    THEN min(s.contract_kind) END,NULL,NULL)
        FROM market_earning_conversion_allocations a
        JOIN market_provider_earning_lots l ON l.id=a.earning_lot_id
        JOIN market_delivery_slices s ON s.id=l.delivery_slice_id
        WHERE a.conversion_id=j.source_id AND l.provider_user_id=?1)
    ELSE CASE WHEN j.source_kind='monthly_segment' AND j.action='platform_cover' THEN (
        SELECT json_array('client_host',l.host_label,NULL)
        FROM market_platform_monthly_segments ms
        JOIN market_platform_periods p ON p.id=ms.period_id
        JOIN market_platform_contracts c ON c.id=p.contract_id
        LEFT JOIN online_client_leases l ON l.id=c.product_ref AND l.seller_id=?1
        WHERE ms.id=j.source_id AND c.provider_user_id=?1 AND c.product_kind='client_host')
    ELSE (
        SELECT json_array(CASE WHEN j.source_kind='service_dispute' AND EXISTS(SELECT 1 FROM client_reclaim_compensations
                WHERE dispute_id=j.source_id) THEN 'client_reclaim' ELSE c.product_kind END,
            CASE c.product_kind WHEN 'share' THEN sh.subdomain
                 ELSE coalesce(l.host_label,r.client_subdomain,l.alias) END,
            CASE c.product_kind WHEN 'share' THEN s.id ELSE coalesce(r.id,l.id) END)
        FROM market_platform_contracts c
        LEFT JOIN share_market_subscriptions s ON c.product_kind='share'
            AND s.id=c.product_ref AND s.renter_user_id=?1
        LEFT JOIN shares sh ON sh.share_id=s.share_id
        LEFT JOIN client_market_rental_identities r ON c.product_kind='client_host'
            AND r.installation_id=c.product_ref AND r.buyer_user_id=?1
        LEFT JOIN online_client_leases l ON c.product_kind='client_host'
            AND l.id=c.product_ref AND l.buyer_id=?1
        WHERE c.buyer_user_id=?1 AND c.id=CASE j.source_kind
            WHEN 'platform_period' THEN (SELECT contract_id FROM market_platform_periods WHERE id=j.source_id)
            WHEN 'platform_termination' THEN j.source_id
            WHEN 'platform_contract' THEN j.source_id
            WHEN 'monthly_segment' THEN (SELECT p.contract_id FROM market_platform_monthly_segments ms
                JOIN market_platform_periods p ON p.id=ms.period_id WHERE ms.id=j.source_id)
            WHEN 'metered_batch' THEN (SELECT contract_id FROM market_usage_posting_batches WHERE id=j.source_id)
            WHEN 'metered_accrual' THEN (SELECT contract_id FROM market_delivery_slices
                WHERE source_kind='metered_accrual' AND source_id=j.source_id)
            WHEN 'service_dispute' THEN (SELECT contract_id FROM market_service_disputes WHERE id=j.source_id)
        END) END
    END";

fn service_subject(source: &str, data: Option<String>) -> db::Result<Subject> {
    let (product, title, target_id): (Option<String>, Option<String>, Option<String>) = data
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|e| db::Error::Runtime(format!("invalid wallet subject: {e}")))?
        .unwrap_or_default();
    let market = match source {
        "client_termination" | "client_compensation" => Some(Market::Client),
        "share_termination" | "share_compensation" | "share_addon" => Some(Market::Share),
        _ => product.as_deref().and_then(product_market),
    };
    Ok(Subject {
        reclaim: product.as_deref() == Some("client_reclaim"),
        market,
        title,
        target_id,
    })
}

fn lookup_service_subject(
    conn: &Connection,
    user: &str,
    source: &str,
    id: &str,
    action: &str,
) -> db::Result<Subject> {
    conn.query_row(
        &format!("SELECT {SERVICE_SUBJECT} FROM (SELECT ?2 AS source_kind, ?3 AS source_id, ?4 AS action) j"),
        params![user, source, id, action],
        |r| service_subject(source, r.get(0)?),
    )
}

#[derive(Default)]
struct Daily {
    expand: bool,
    renewal: bool,
    whole: bool,
    group: bool,
    refund: Option<String>,
}

impl Daily {
    fn from_lot(
        part: Option<String>,
        period: Option<i64>,
        whole: Option<bool>,
        group: bool,
        refund: Option<String>,
    ) -> Self {
        Self {
            expand: part.as_deref() == Some("expand"),
            renewal: period.is_some_and(|seq| seq > 1),
            whole: whole.unwrap_or_default(),
            group,
            refund,
        }
    }
}

fn classify(source: &str, action: &str, delta: i64, market: Option<Market>, daily: &Daily) -> Kind {
    use Kind::*;
    if source == "c2c_order" {
        return LegacyTrade;
    }
    if action.starts_with("reserve:") {
        return Reserved;
    }
    match source {
        "token_order" | "token_market" => match (delta < 0, action) {
            (true, _) => TokenUsage,
            (_, "refund") => TokenRefund,
            _ => TokenIncome,
        },
        "share_daily" if daily.expand => ShareExpand,
        "share_daily" => match (daily.whole, daily.group, daily.renewal) {
            (true, _, false) => ShareWhole,
            (true, _, true) => ShareWholeRenewal,
            (_, true, false) => ShareGroup,
            (_, true, true) => ShareGroupRenewal,
            (_, _, true) => ShareRenewal,
            _ => SharePayment,
        },
        "share_daily_day" if matches!(action, "credit" | "platform_cover") => ShareIncome,
        "share_daily_day" => match daily.refund.as_deref() {
            Some("down") => ShareDownRefund,
            Some("unused") => ShareUnusedRefund,
            Some("claim") => ShareClaimRefund,
            _ => ShareRefund,
        },
        "share_addon" if action == "refund" => ShareAddonRefund,
        "share_addon" => ShareAddon,
        "share_termination" => ShareSeatRefund,
        "share_compensation" => ShareCompensation,
        "client_termination" => ClientRefund,
        "client_compensation" => ClientCompensation,
        "monthly_segment" if action == "platform_cover" => EarningConversion,
        "client_reclaim" => ClientReclaimPay,
        "service_dispute" => ServiceDispute,
        "earning_conversion" => EarningConversion,
        "buyer_refund" => ExternalRefund,
        "platform_termination" | "monthly_segment" => match market {
            Some(Market::Client) => ClientRefund,
            Some(Market::Share) => ShareSeatRefund,
            _ => ServiceRefund,
        },
        "platform_period" | "platform_contract" => match (market, action == "renew") {
            (Some(Market::Client), false) => ClientPayment,
            (Some(Market::Client), true) => ClientRenewal,
            (Some(Market::Share), false) => ShareSeat,
            (Some(Market::Share), true) => ShareSeatRenewal,
            (_, true) => ServiceRenewal,
            _ => ServicePayment,
        },
        "metered_accrual" | "metered_batch" | "platform_metered_budget" => match market {
            Some(Market::Client) => ClientUsage,
            Some(Market::Share) => ShareUsage,
            _ => ServiceUsage,
        },
        "topup" if action.starts_with("reverse:") => TopupReversal,
        "topup" => Topup,
        "wallet_transfer" if delta > 0 => TransferIn,
        "wallet_transfer" => TransferOut,
        "wallet_transfer_return" if delta > 0 => TransferReturnIn,
        "wallet_transfer_return" => TransferReturnOut,
        "voucher" if action == "issue" => VoucherIssue,
        "voucher" => VoucherRedeem,
        "hold" => Released,
        _ => Other,
    }
}

fn entry(
    conn: &Connection,
    user: &str,
    row: &Row<'_>,
    day: &str,
    raw: bool,
) -> db::Result<WalletTransactionView> {
    let source_kind: String = row.get(1)?;
    let action: String = row.get(3)?;
    let delta_units = row.get(5)?;
    let legacy_trade = row.get(17)?;
    let mut detail = Detail::default();
    let mut daily = Daily::default();
    let mut subject = match source_kind.as_str() {
        "topup" => Subject {
            target_id: conn.query_row(
                "SELECT id FROM market_topup_orders WHERE id = ?1 AND user_id = ?2 AND (gateway_chain = 'binance_pay' OR corrects_order_id IS NOT NULL)",
                params![row.get::<_, String>(2)?, user], |r| r.get(0),
            ).optional()?,
            ..Subject::default()
        },
        "token_order" | "token_market" => {
            if !raw {
                detail.requests = Some(row.get(7)?);
                detail.day = Some(day.to_owned());
            }
            Subject {
                market: Some(Market::Token),
                ..Subject::default()
            }
        }
        "share_daily" | "share_daily_day" => {
            daily = Daily::from_lot(row.get(8)?, row.get(9)?, row.get(11)?, row.get(14)?, row.get(18)?);
            if source_kind == "share_daily" && !daily.whole {
                // Whole rentals have no quota. Their nominal units are only for pricing.
                detail.daily_usd = row.get(10)?;
            }
            Subject {
                market: Some(Market::Share),
                title: row.get(13)?,
                target_id: row.get(12)?,
                ..Subject::default()
            }
        }
        _ => lookup_service_subject(conn, user, &source_kind, &row.get::<_, String>(2)?, &action)?,
    };
    let kind = if legacy_trade {
        Kind::LegacyTrade
    } else {
        classify(
            subject.source(&source_kind),
            &action,
            delta_units,
            subject.market,
            &daily,
        )
    };
    if !raw && source_kind == "share_daily_day" {
        detail.day = Some(day.to_owned());
        match kind {
            Kind::ShareDownRefund => {
                detail.service_day = row.get(19)?;
                let shares = row.get(20)?;
                if shares > 1 {
                    detail.shares = Some(shares);
                    subject.title = None;
                    subject.target_id = None;
                } else {
                    detail.down_seconds = row.get(22)?;
                }
            }
            Kind::ShareClaimRefund => detail.service_day = row.get(19)?,
            Kind::ShareUnusedRefund => detail.days = row.get(21)?,
            _ => {}
        }
    }
    Ok(WalletTransactionView {
        id: row.get(0)?,
        source_kind,
        action,
        delta_units,
        held_delta_units: row.get(6)?,
        created_at: row.get(4)?,
        transfer_id: row.get(15)?,
        counterparty_email: row.get(16)?,
        legacy_trade,
        kind,
        market: subject.market,
        title: subject.title,
        target_id: subject.target_id,
        detail,
    })
}
