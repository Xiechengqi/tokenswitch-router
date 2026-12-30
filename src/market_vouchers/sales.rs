//! Seller receipts belong to the UTC month of delivery, even after a reversal.
use super::*;
use crate::ServerState;
use crate::db::{self, TransactionBehavior};
use crate::market_payments::{
    no_store,
    wallet_ledger::statement::{Month, csv, reader},
};
use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, header},
    response::IntoResponse,
};
use std::fmt::Write;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    month: String,
    locale: Option<String>,
}

const DELIVERED: &str = "FROM market_voucher_orders o INDEXED BY market_voucher_orders_seller
    WHERE o.seller=?1 AND o.state='delivered'";
// finish() writes UTC RFC 3339. Month prefixes include midnight with either Z or +00:00.
const RANGE: &str = "AND o.delivered_at>=?2 AND o.delivered_at<?3";

fn sales_sql() -> String {
    format!(
        "SELECT o.delivered_at,o.paid_at,o.id,{reference} AS reference,o.face_minor,
        o.quantity,o.currency,o.price_minor,o.price_minor*o.quantity AS total_minor,
        CASE WHEN instr(substr(o.method,2),'@')=0 THEN o.method ELSE '' END AS method,
        ({open} IS NOT NULL OR {restricted} IS NOT NULL) AS unrecovered,o.rowid
        {DELIVERED} {RANGE}",
        reference = read::REFERENCE,
        open = open_reversal_sql("o.id"),
        restricted = restriction_sql()
    )
}

pub(super) fn totals_sql() -> String {
    format!(
        "SELECT json_object('currency',currency,'method',method,'orders',count(*),
        'quantity',sum(quantity),'faceMinor',sum(face_minor*quantity),'totalMinor',sum(total_minor),
        'unrecoveredOrders',sum(unrecovered),'unrecoveredMinor',sum(total_minor*unrecovered))
        FROM ({}) GROUP BY currency,method ORDER BY currency,method",
        sales_sql()
    )
}

pub(super) fn read(c: &Connection, seller: &str, month: &Month) -> Result<Value, AppError> {
    let months = c
        .prepare(&format!(
            "SELECT DISTINCT substr(o.delivered_at,1,7) {DELIVERED} ORDER BY 1 DESC"
        ))?
        .query_map(params![seller], |r| r.get::<_, String>(0))?
        .collect::<db::Result<Vec<_>>>()?;
    let totals = read::json_rows(c, &totals_sql(), params![seller, month.start, month.end])?;
    Ok(json!({"month":month.start,"months":months,"totals":totals}))
}

pub(super) async fn summary(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<Request>,
) -> Result<impl IntoResponse, AppError> {
    let (c, seller, month) = reader(&state, &headers, &q.month).await?;
    let tx = c.transaction_with_behavior(TransactionBehavior::ReadOnly)?;
    let view = read(&tx, &seller, &month)?;
    tx.commit()?;
    Ok((no_store(), Json(view)))
}

pub(super) fn export_sql() -> String {
    format!(
        "{} AND (o.delivered_at,o.rowid)>(?2,?4) ORDER BY o.delivered_at,o.rowid LIMIT ?5",
        sales_sql()
    )
}

fn amount(minor: i64) -> String {
    format!("{}.{:02}", minor / 100, minor % 100)
}

pub(super) fn export(
    c: &Connection,
    seller: &str,
    month: &Month,
    zh: bool,
) -> Result<String, AppError> {
    let mut remaining: i64 = c.query_row(
        &format!("SELECT count(*) FROM (SELECT 1 {DELIVERED} {RANGE} LIMIT ?4)"),
        params![seller, month.start, month.end, csv::LIMIT + 1],
        |r| r.get(0),
    )?;
    if remaining > csv::LIMIT {
        return Err(AppError::coded_bad_request(
            "WALLET_CSV_LIMIT",
            if zh {
                "本月超过 10 万单，无法导出。"
            } else {
                "This month exceeds the export limit of 100,000 orders."
            },
            Value::Null,
        ));
    }
    let columns = if zh {
        "交付时间(UTC),买家确认付款时间(UTC),订单号,付款备注,面额 USD,张数,币种,单价,总价,收款方式,付款状态"
    } else {
        "Delivered (UTC),Buyer confirmed payment (UTC),Order ID,Payment reference,Face value USD,Quantity,Currency,Unit price,Total,Payment method,Payment status"
    };
    let mut out = format!("\u{feff}{columns}\r\n");
    // Bound the rows materialized by query_map. Use one snapshot for mutable reversal states.
    let mut stmt = c.prepare(&export_sql())?;
    let mut cursor = (month.start.clone(), 0_i64);
    while remaining > 0 {
        let size = remaining.min(csv::BATCH);
        let rows = stmt.query_map(params![seller, cursor.0, month.end, cursor.1, size], |r| {
            let delivered: String = r.get(0)?;
            for field in [&delivered, &r.get::<_, String>(1)?, &r.get(2)?, &r.get(3)?] {
                csv::text(&mut out, field);
                out.push(',');
            }
            write!(
                out,
                "{},{},{},{},{},",
                amount(r.get(4)?),
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
                amount(r.get(7)?),
                amount(r.get(8)?)
            )
            .unwrap();
            csv::text(&mut out, &r.get::<_, String>(9)?);
            out.push(',');
            if r.get::<_, bool>(10)? {
                out.push_str(if zh {
                    "付款被撤回"
                } else {
                    "Payment reversed"
                });
            }
            out.push_str("\r\n");
            Ok((delivered, r.get(11)?))
        })?;
        for row in rows {
            cursor = row?;
        }
        remaining -= size;
    }
    Ok(out)
}

pub(super) async fn download(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<Request>,
) -> Result<impl IntoResponse, AppError> {
    let (c, seller, month) = reader(&state, &headers, &q.month).await?;
    let tx = c.transaction_with_behavior(TransactionBehavior::ReadOnly)?;
    let data = export(
        &tx,
        &seller,
        &month,
        matches!(q.locale.as_deref(), Some("zh" | "zh-CN")),
    )?;
    tx.commit()?;
    Ok((
        no_store(),
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"voucher-sales-{}.csv\"", q.month),
            ),
        ],
        data,
    ))
}
