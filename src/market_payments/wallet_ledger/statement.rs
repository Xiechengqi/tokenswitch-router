//! Monthly statement and export, derived from immutable wallet postings.
use std::collections::BTreeMap;

use super::{
    DAILY_SETTLEMENT, Daily, Kind, Market, REFUND_REASON, SERVICE_SUBJECT, Subject, classify,
    service_subject,
};
use crate::ServerState;
use crate::db::{self, Connection, OptionalExtension, Row, TransactionBehavior, params};
use crate::error::AppError;
use crate::market_payments::{no_store, require_session};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::{Json, Router, routing::get};
use chrono::{Months, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) mod csv;
#[cfg(test)]
mod tests;

pub(in crate::market_payments) fn routes() -> Router<ServerState> {
    Router::new()
        .route("/v1/market-wallet/statement", get(statement))
        .route("/v1/market-wallet/statement.csv", get(csv::download))
}

#[derive(Deserialize)]
struct Request {
    month: String,
    locale: Option<String>,
}

pub(crate) struct Month {
    previous: String,
    pub(crate) start: String,
    pub(crate) end: String,
}

impl Month {
    pub(crate) fn parse(month: &str) -> Result<Self, AppError> {
        let date = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d")
            .ok()
            .filter(|d| {
                month.len() == 7
                    && month >= "0001-01"
                    && d.format("%Y-%m").to_string() == month
                    && *d <= Utc::now().date_naive()
            })
            .ok_or_else(|| {
                AppError::BadRequest("Expected a current or past UTC month (YYYY-MM)".into())
            })?;
        Ok(Self {
            previous: (date - Months::new(1)).format("%Y-%m").to_string(),
            start: month.into(),
            end: (date + Months::new(1)).format("%Y-%m").to_string(),
        })
    }
}

pub(crate) async fn reader(
    state: &ServerState,
    headers: &HeaderMap,
    month: &str,
) -> Result<(Connection, String, Month), AppError> {
    let session = require_session(state, headers).await?;
    let range = Month::parse(month)?;
    let db = state.store.conn.lock().await.clone();
    Ok((db.open_reader()?, session.user_id, range))
}

async fn statement(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<Request>,
) -> Result<impl IntoResponse, AppError> {
    let (c, user, month) = reader(&state, &headers, &query.month).await?;
    let tx = c.transaction_with_behavior(TransactionBehavior::ReadOnly)?;
    let view = read(&tx, &user, &month)?;
    tx.commit()?;
    Ok((no_store(), Json(view)))
}

// created_at is identical on all legs of a journal. The partial covering
// index keeps them adjacent, including at a CSV page boundary. ?5 fixes the
// append-only high water mark without holding a transaction over a download.
const MOVEMENTS: &str = "
    SELECT created_at, journal_id, -sum(signed_units) AS delta
    FROM market_journal_postings INDEXED BY wallet_statement_postings
    WHERE subject_id=?1 AND account_kind IN ('wallet_available','wallet_held')
        AND (created_at,journal_id)>(?2,?3) AND created_at<?4 AND rowid<=?5
    GROUP BY created_at,journal_id HAVING sum(signed_units)<>0
    ORDER BY created_at,journal_id LIMIT ?6";

// The monthly query groups on the inputs to classify, never on a second
// mapping of actions to categories. The previous month needs no product data.
#[derive(Clone, Copy, PartialEq)]
enum View {
    Month,
    Previous,
    Export,
}

fn entries_sql(view: View) -> String {
    let (settlement, reason) = if view == View::Export {
        (DAILY_SETTLEMENT, REFUND_REASON)
    } else {
        ("", "NULL")
    };
    let (metadata, joins) = if view == View::Previous {
        (
            "NULL AS key_id, NULL AS model, NULL AS subject".to_owned(),
            "",
        )
    } else {
        (
            format!(
                "o.key_id, o.model, CASE
            WHEN j.source_kind IN ('token_order','token_market') THEN NULL
            WHEN j.source_kind IN ('share_daily','share_daily_day') THEN (
                SELECT json_array(sh.subdomain,CASE WHEN s.buyer_user_id=?1 THEN s.id END,
                    l.kind,l.period_seq,s.whole,EXISTS(SELECT 1 FROM share_daily_pool_members pm
                        WHERE pm.subscription_id=s.id AND s.buyer_user_id=?1),{reason})
                FROM share_daily_lots l
                LEFT JOIN share_daily_subscriptions s ON s.id=l.subscription_id
                    AND (s.buyer_user_id=?1 OR s.provider_user_id=?1)
                LEFT JOIN shares sh ON sh.share_id=s.share_id
                {settlement}
                WHERE l.id=CASE j.source_kind WHEN 'share_daily' THEN j.source_id
                    ELSE substr(j.source_id,1,instr(j.source_id,':')-1) END)
            ELSE {SERVICE_SUBJECT} END AS subject"
            ),
            "LEFT JOIN token_market_orders o INDEXED BY wallet_statement_orders
            ON o.id=CASE WHEN j.source_kind IN ('token_order','token_market') THEN j.source_id END
            AND o.buyer=?1",
        )
    };
    let (amounts, grouping, order) = if view == View::Export {
        (
            "delta,1,created_at,journal_id",
            "",
            "ORDER BY b.created_at,b.journal_id",
        )
    } else {
        (
            "sum(delta),count(*),NULL,NULL",
            "GROUP BY source_kind,action,delta<0,key_id,model,subject",
            "",
        )
    };
    format!("WITH movements AS ({MOVEMENTS}), entries AS (
        SELECT m.*,j.source_kind,j.action,{metadata}
        FROM movements m CROSS JOIN market_journal_transactions j INDEXED BY wallet_statement_journals
            ON j.id=m.journal_id {joins}
    ), bills AS (
        SELECT source_kind,action,key_id,model,subject,{amounts} FROM entries {grouping}
    )
    SELECT b.*,coalesce(nullif(k.label,''),'…'||nullif(k.suffix,''),'…'||substr(b.key_id,-6))
    FROM bills b LEFT JOIN token_market_keys k ON k.id=b.key_id AND k.buyer=?1 {order}")
}

struct Entry {
    kind: Kind,
    subject: Subject,
    key: Option<String>,
    model: Option<String>,
    delta: i64,
    count: i64,
}

fn entry(row: &Row<'_>) -> db::Result<Entry> {
    let source: String = row.get(0)?;
    let action: String = row.get(1)?;
    let key: Option<String> = row.get(2)?;
    let delta = row.get(5)?;
    let mut daily = Daily::default();
    let subject = match source.as_str() {
        "token_order" | "token_market" => Subject {
            market: Some(Market::Token),
            title: if key.as_deref() == Some("web") {
                Some("Web".into())
            } else {
                row.get(9)?
            },
            ..Subject::default()
        },
        "share_daily" | "share_daily_day" => {
            // SQLite stores both flags as integers, including EXISTS in json_array.
            type Lot = (
                Option<String>,
                Option<String>,
                Option<String>,
                Option<i64>,
                Option<i64>,
                i64,
                Option<String>,
            );
            let (title, target_id, part, period, whole, group, refund): Lot = row
                .get::<_, Option<String>>(4)?
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|e| db::Error::Runtime(format!("invalid wallet lot: {e}")))?
                .unwrap_or_default();
            daily = Daily::from_lot(part, period, whole.map(|v| v != 0), group != 0, refund);
            Subject {
                market: Some(Market::Share),
                title,
                target_id,
                ..Subject::default()
            }
        }
        _ => service_subject(&source, row.get(4)?)?,
    };
    Ok(Entry {
        kind: classify(
            subject.source(&source),
            &action,
            delta,
            subject.market,
            &daily,
        ),
        subject,
        key,
        model: row.get(3)?,
        delta,
        count: row.get(6)?,
    })
}

fn active_months(c: &Connection, user: &str) -> db::Result<Vec<String>> {
    let mut months = Vec::new();
    // Jump over each month after the first real movement, including long gaps.
    for _ in 0..24 {
        let before = months
            .last()
            .map(String::as_str)
            .unwrap_or(super::AFTER_HISTORY);
        let found = c.query_row(
            "SELECT substr(created_at,1,7) FROM market_journal_postings INDEXED BY wallet_statement_postings
             WHERE subject_id=?1 AND account_kind IN ('wallet_available','wallet_held') AND created_at<?2
             GROUP BY created_at,journal_id HAVING sum(signed_units)<>0
             ORDER BY created_at DESC,journal_id DESC LIMIT 1",
            params![user,before], |r| r.get(0),
        ).optional()?;
        let Some(month) = found else { break };
        months.push(month);
    }
    Ok(months)
}

#[derive(Default)]
struct Amounts {
    gross: i128,
    refund: i128,
    count: i64,
}

impl Amounts {
    fn add(&mut self, e: &Entry) {
        let change = i128::from(e.delta);
        self.gross += (-change).max(0);
        self.refund += change.max(0);
        self.count += e.count;
    }

    fn net(&self) -> i128 {
        self.gross - self.refund
    }

    fn json(&self) -> Value {
        json!({"grossUnits": self.gross.to_string(), "refundUnits": self.refund.to_string(),
            "netUnits": self.net().to_string(), "count": self.count})
    }
}

struct Item {
    subject: Subject,
    kind: Kind,
    amount: Amounts,
    models: BTreeMap<String, Amounts>,
}

impl Item {
    fn json(self) -> Value {
        let mut item = self.amount.json();
        item["market"] = json!(self.subject.market);
        item["title"] = json!(self.subject.title);
        item["kind"] = json!(self.kind);
        if let Some(id) = self.subject.target_id {
            item["targetId"] = id.into();
        }
        if !self.models.is_empty() {
            let mut sorted: Vec<_> = self.models.into_iter().collect();
            sorted.sort_by_key(|(_, a)| std::cmp::Reverse(a.net()));
            let mut models = Vec::new();
            let mut other = Amounts::default();
            for (name, a) in sorted {
                if models.len() < 5 {
                    let mut model = a.json();
                    model["model"] = name.into();
                    models.push(model);
                } else {
                    other.gross += a.gross;
                    other.refund += a.refund;
                    other.count += a.count;
                }
            }
            if other.count > 0 {
                let mut rest = other.json();
                rest["model"] = Value::Null;
                models.push(rest);
            }
            item["models"] = models.into();
        }
        item
    }
}

#[derive(Default)]
struct Totals {
    rows: i64,
    topup: i128,
    reversal: i128,
    external_refund: i128,
    income: i128,
    transfer_in: i128,
    transfer_out: i128,
    issued: i128,
    redeemed: i128,
    other_in: i128,
    other_out: i128,
    spend: Amounts,
    items: BTreeMap<(Option<Market>, Option<String>), Item>,
}

impl Totals {
    fn add(&mut self, e: Entry, details: bool) {
        use Kind::*;
        self.rows += e.count;
        let d = i128::from(e.delta);
        match e.kind {
            Topup => self.topup += d,
            TopupReversal => self.reversal -= d,
            ExternalRefund => self.external_refund -= d,
            // Compensation here is credited to providers. The corresponding
            // buyer returns are ShareSeatRefund and ClientRefund.
            TokenIncome | ShareIncome | EarningConversion | ShareCompensation
            | ClientCompensation => self.income += d,
            TransferIn | TransferReturnIn => self.transfer_in += d,
            TransferOut | TransferReturnOut => self.transfer_out -= d,
            LegacyTrade if d > 0 => self.transfer_in += d,
            LegacyTrade => self.transfer_out -= d,
            VoucherIssue => self.issued -= d,
            VoucherRedeem => self.redeemed += d,
            Other | Reserved | Released => {
                self.other_in += d.max(0);
                self.other_out += (-d).max(0);
            }
            TokenUsage | TokenRefund | SharePayment | ShareRenewal | ShareExpand | ShareWhole
            | ShareWholeRenewal | ShareGroup | ShareGroupRenewal | ShareRefund
            | ShareDownRefund | ShareUnusedRefund | ShareClaimRefund | ShareSeat
            | ShareSeatRenewal | ShareUsage | ShareAddon | ShareAddonRefund | ShareSeatRefund
            | ClientPayment | ClientRenewal | ClientUsage | ClientRefund | ServicePayment
            | ServiceRenewal | ServiceUsage | ServiceRefund | ServiceDispute | ClientReclaimPay => {
                self.spend.add(&e);
                if !details {
                    return;
                }
                let id = e.key.clone().or_else(|| e.subject.target_id.clone());
                let item = self
                    .items
                    .entry((e.subject.market, id))
                    .or_insert_with(|| Item {
                        kind: e.kind,
                        subject: Subject::default(),
                        amount: Amounts::default(),
                        models: BTreeMap::new(),
                    });
                if item.amount.count == 0 || (item.amount.gross == 0 && d < 0) {
                    item.kind = e.kind;
                }
                item.amount.add(&e);
                if let Some(model) = &e.model {
                    item.models.entry(model.clone()).or_default().add(&e);
                }
                if item.subject.title.is_none() {
                    item.subject = e.subject;
                }
            }
        }
    }

    fn change(&self) -> i128 {
        self.topup - self.reversal - self.external_refund + self.income + self.transfer_in
            - self.transfer_out
            + self.redeemed
            - self.issued
            + self.other_in
            - self.other_out
            - self.spend.net()
    }
}

fn totals(c: &Connection, user: &str, start: &str, end: &str, view: View) -> db::Result<Totals> {
    let mut totals = Totals::default();
    let mut query = c.prepare(&entries_sql(view))?;
    for row in query.query_map(params![user, start, "", end, i64::MAX, -1], entry)? {
        totals.add(row?, view == View::Month);
    }
    Ok(totals)
}

fn read(c: &Connection, user: &str, month: &Month) -> Result<Value, AppError> {
    // Derive opening from older postings, closing independently by rewinding
    // the posted (available + held) balance. Both see the same read snapshot.
    let (opening, after): (i64, i64) = c.query_row(
        "SELECT
            (SELECT -coalesce(sum(signed_units),0) FROM market_journal_postings INDEXED BY wallet_statement_postings
             WHERE subject_id=?1 AND account_kind IN ('wallet_available','wallet_held') AND created_at<?2),
            (SELECT coalesce(sum(signed_units),0) FROM market_journal_postings INDEXED BY wallet_statement_postings
             WHERE subject_id=?1 AND account_kind IN ('wallet_available','wallet_held') AND created_at>=?3)",
        params![user,month.start,month.end], |r| Ok((r.get(0)?,r.get(1)?)),
    )?;
    let closing = i128::from(crate::market_wallet::wallet_snapshot_tx(c, user)?.posted_units)
        + i128::from(after);
    let t = totals(c, user, &month.start, &month.end, View::Month)?;
    if i128::from(opening) + t.change() != closing {
        tracing::error!(month=%month.start, rows=t.rows, "wallet statement balance mismatch");
        return Err(AppError::Internal(
            "wallet statement balance mismatch".into(),
        ));
    }
    let previous = totals(c, user, &month.previous, &month.start, View::Previous)?;
    let mut items: Vec<_> = t.items.into_values().collect();
    items.sort_by_key(|i| std::cmp::Reverse(i.amount.net()));
    Ok(json!({
        "month": month.start, "months": active_months(c,user)?,
        "openingUnits": opening.to_string(), "closingUnits": closing.to_string(),
        "topupUnits": t.topup.to_string(), "topupReversalUnits": t.reversal.to_string(),
        "externalRefundUnits": t.external_refund.to_string(), "incomeUnits": t.income.to_string(),
        "transferInUnits": t.transfer_in.to_string(), "transferOutUnits": t.transfer_out.to_string(),
        "voucherUnits": (t.redeemed-t.issued).to_string(),
        "voucherIssueUnits": t.issued.to_string(), "voucherRedeemUnits": t.redeemed.to_string(),
        "otherUnits": (t.other_in-t.other_out).to_string(),
        "otherInUnits": t.other_in.to_string(), "otherOutUnits": t.other_out.to_string(),
        "spend": t.spend.json(), "previousNetUnits": (previous.rows>0).then(|| previous.spend.net().to_string()),
        "items": items.into_iter().map(Item::json).collect::<Vec<_>>(), "count": t.rows,
    }))
}
