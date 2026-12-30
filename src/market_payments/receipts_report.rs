//! Finance desk receipts. Each row is one immutable owner clearing movement.
use super::{Page, ServerState, dujiaopay, no_store, token_rail};
use crate::db::{self, Connection, OptionalExtension, Row, TransactionBehavior, params};
use crate::error::AppError;
use crate::market_common::MONEY_UNITS_PER_MINOR;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, header};
use axum::response::IntoResponse;
use axum::{Json, Router, routing::get};
use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write;

#[cfg(test)]
mod tests;

pub(super) fn routes() -> Router<ServerState> {
    Router::new()
        .route("/v1/admin/market-finance/receipts", get(report))
        .route("/v1/admin/market-finance/receipts/entries", get(entries))
        .route("/v1/admin/market-finance/receipts/search", get(search))
        .route("/v1/admin/market-finance/receipts.csv", get(download))
        .route(
            "/v1/admin/market-finance/cases/token-differences",
            get(token_differences),
        )
}

async fn reader(state: &ServerState, headers: &HeaderMap) -> Result<(Connection, bool), AppError> {
    let session = crate::api::require_admin_session(state, headers).await?;
    let owner = crate::api::is_finance_owner(&state.config, &session.email);
    let db = state.store.conn.lock().await.clone();
    Ok((db.open_reader()?, owner))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    from: NaiveDate,
    to: NaiveDate,
    // Minutes east of UTC. On a clock change the browser supplies each midnight.
    offset: String,
    chain: Option<String>,
    token: Option<String>,
    cursor: Option<i64>,
    locale: Option<String>,
}

struct Range {
    from: NaiveDate,
    bounds: Vec<String>,
    start_ms: i64,
    end_ms: i64,
}

impl Request {
    fn range(&self) -> Result<Range, AppError> {
        let invalid = || AppError::BadRequest("Invalid receipt dates or UTC offset".into());
        let days = (self.to - self.from).num_days() + 1;
        if !(1..=92).contains(&days)
            || self.from.to_string().len() != 10
            || self.to.to_string().len() != 10
        {
            return Err(invalid());
        }
        let offsets = self
            .offset
            .split(',')
            .map(|s| {
                s.parse::<i64>()
                    .ok()
                    .filter(|n| (-720..=840).contains(n))
                    .ok_or_else(invalid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if offsets.len() != 1 && offsets.len() != days as usize + 1 {
            return Err(invalid());
        }
        let mut bounds = Vec::new();
        let mut millis = Vec::new();
        for i in 0..=days {
            let midnight = self.from.and_hms_opt(0, 0, 0).unwrap() + Duration::days(i)
                - Duration::minutes(offsets[i as usize % offsets.len()]);
            let stamp = midnight.format("%Y-%m-%dT%H:%M:%S").to_string();
            if stamp.len() != 19 || bounds.last().is_some_and(|last| last >= &stamp) {
                return Err(invalid());
            }
            bounds.push(stamp);
            millis.push(midnight.and_utc().timestamp_millis());
        }
        Ok(Range {
            from: self.from,
            bounds,
            start_ms: millis[0],
            end_ms: millis[days as usize],
        })
    }
}

impl Range {
    fn start(&self) -> &str {
        &self.bounds[0]
    }
    fn end(&self) -> &str {
        self.bounds.last().unwrap()
    }
}

fn cents(n: i64) -> String {
    format!("{}.{:02}", n / 100, n % 100)
}

// DujiaoPay accepts 24 whole and 30 fractional digits. Store them separately
// so neither parsing nor summing long fractions rounds to a monetary scale.
#[derive(Default)]
struct Original {
    whole: u128,
    fraction: u128,
    known: usize,
    missing: usize,
}

impl Original {
    fn add(&mut self, raw: Option<&str>) {
        const SCALE: u128 = 10u128.pow(30);
        let Some(s) = raw.filter(|s| dujiaopay::valid_decimal(s)) else {
            self.missing += 1;
            return;
        };
        let (whole, digits) = s.split_once('.').unwrap_or((s, ""));
        self.fraction += digits.parse::<u128>().unwrap_or(0) * 10u128.pow(30 - digits.len() as u32);
        self.whole += whole.parse::<u128>().unwrap() + self.fraction / SCALE;
        self.fraction %= SCALE;
        self.known += 1;
    }

    fn amount(&self) -> Option<String> {
        (self.known > 0).then(|| {
            format!("{}.{:030}", self.whole, self.fraction)
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        })
    }
}

fn currency(chain: &str, token: &str) -> String {
    match chain {
        "perpay" => "CNY".into(),
        "binance_pay" => token
            .strip_prefix("binance-")
            .unwrap_or(token)
            .to_ascii_uppercase(),
        _ => token_rail(token)
            .map_or(token, |rail| rail.symbol)
            .to_owned(),
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Totals {
    count: usize,
    gross_minor: i64,
    credit_minor: i64,
    fee_minor: i64,
    reversed_minor: i64,
}

impl Totals {
    fn add(&mut self, row: &Entry) {
        self.count += 1;
        self.gross_minor += row.gross_minor;
        self.credit_minor += row.credit_minor;
        self.fee_minor += row.fee_minor;
        self.reversed_minor += row.reversed_minor;
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    #[serde(skip)]
    cursor: i64,
    time: String,
    chain: String,
    token: String,
    original: Option<String>,
    gross_minor: i64,
    credit_minor: i64,
    fee_minor: i64,
    reversed_minor: i64,
    order_id: String,
    email: Option<String>,
    merchant_id: String,
    gateway_id: Option<String>,
    hash: Option<String>,
    manual: bool,
    total_reversed_minor: i64,
    estimated_cost_minor: i64,
    original_order_id: Option<String>,
}

const BATCH: i64 = 512;
const LIMIT: i64 = 100_000;
// The rowid is the final key of the subject index. Keep the time bounds on
// the indexed text itself, including for the first/last partial UTC day.
const MOVEMENTS: &str = "
    FROM market_journal_postings p INDEXED BY idx_market_journal_postings_subject
    CROSS JOIN market_journal_transactions j ON j.id=p.journal_id
    WHERE p.account_kind='owner_clearing' AND p.subject_id='owner'
      AND p.created_at>=?1 AND p.created_at<?2 AND p.rowid<=?3 AND j.source_kind='topup'";

fn entries_sql(detail: bool) -> String {
    let (extra, joins) = if detail {
        (
            "u.email_normalized,coalesce(src.merchant_order_id,o.merchant_order_id),
         coalesce(o.gateway_order_id,src.gateway_order_id,pr.gateway_id,
                    CASE WHEN r.chain IN ('perpay','binance_pay') THEN r.tx_id END),
         CASE WHEN r.chain NOT IN ('perpay','binance_pay') THEN r.tx_id END,
         credit.action='credit_manual',
         (SELECT coalesce(sum(a.amount_minor),0) FROM market_topup_owner_actions a
          WHERE a.order_id=o.id AND a.action='reverse_external_refund'),
         o.gateway_cost_minor,o.corrects_order_id",
            "LEFT JOIN users u ON u.id=o.user_id
          LEFT JOIN market_topup_orders src ON src.id=o.corrects_order_id
          LEFT JOIN market_journal_transactions credit ON credit.id=o.credited_journal_id",
        )
    } else {
        ("NULL,'',NULL,NULL,0,0,0,NULL", "")
    };
    format!("WITH movements AS (
        SELECT p.rowid AS seq,p.created_at,p.signed_units,j.source_id
        {MOVEMENTS} AND p.created_at<=?4 AND (p.created_at,p.rowid)<(?4,?5)
    )
    SELECT m.seq,m.created_at,m.signed_units,
        coalesce(r.chain,CASE WHEN pr.order_id IS NOT NULL THEN 'perpay' END,o.gateway_chain,'') AS rail,
        coalesce(r.token_id,CASE WHEN pr.order_id IS NOT NULL THEN 'CNY' END,o.gateway_token_id,'') AS asset,
        pr.received_fen,r.settled_amount,o.platform_fee_minor,o.id,{extra}
    FROM movements m CROSS JOIN market_topup_orders o ON o.id=m.source_id
    LEFT JOIN market_topup_receipts r ON r.order_id=o.id
    LEFT JOIN market_perpay_receipts pr ON pr.order_id=o.id
    {joins}
    WHERE (?6 IS NULL OR (rail=?6 AND asset=?7))
    ORDER BY m.created_at DESC,m.seq DESC LIMIT ?8")
}

fn entry(r: &Row<'_>) -> db::Result<Entry> {
    let units = r.get::<_, i64>(2)?;
    if units % MONEY_UNITS_PER_MINOR != 0 {
        return Err(db::Error::Runtime(
            "fractional cent in top-up clearing".into(),
        ));
    }
    let minor = units / MONEY_UNITS_PER_MINOR;
    let fee = if minor > 0 { r.get(7)? } else { 0 };
    Ok(Entry {
        cursor: r.get(0)?,
        time: r.get(1)?,
        chain: r.get(3)?,
        token: r.get(4)?,
        original: if minor > 0 {
            r.get::<_, Option<i64>>(5)?.map(cents).or(r.get(6)?)
        } else {
            None
        },
        gross_minor: minor.max(0),
        credit_minor: minor.max(0) - fee,
        fee_minor: fee,
        reversed_minor: (-minor).max(0),
        order_id: r.get(8)?,
        email: r.get(9)?,
        merchant_id: r.get(10)?,
        gateway_id: r.get(11)?,
        hash: r.get(12)?,
        manual: r.get(13)?,
        total_reversed_minor: r.get(14)?,
        estimated_cost_minor: if minor > 0 { r.get(15)? } else { 0 },
        original_order_id: r.get(16)?,
    })
}

struct Rows {
    range: Range,
    through: i64,
    before: (String, i64),
    sql: String,
}

impl Rows {
    fn new(range: Range, detail: bool) -> Self {
        Self {
            before: (range.end().to_owned(), i64::MAX),
            range,
            through: i64::MAX,
            sql: entries_sql(detail),
        }
    }

    fn batch(
        &mut self,
        c: &Connection,
        filter: Option<(&str, &str)>,
        limit: i64,
    ) -> db::Result<Vec<Entry>> {
        let (chain, token) = filter.unzip();
        let rows = c
            .prepare(&self.sql)?
            .query_map(
                params![
                    self.range.start(),
                    self.range.end(),
                    self.through,
                    self.before.0,
                    self.before.1,
                    chain,
                    token,
                    limit
                ],
                entry,
            )?
            .collect::<db::Result<Vec<_>>>()?;
        if let Some(last) = rows.last() {
            self.before = (last.time.clone(), last.cursor);
        }
        Ok(rows)
    }
}

async fn entries(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<Request>,
) -> Result<impl IntoResponse, AppError> {
    let (c, _) = reader(&state, &headers).await?;
    let mut rows = Rows::new(q.range()?, true);
    let filter = q.chain.as_deref().zip(q.token.as_deref());
    if filter.is_none() || q.from != q.to {
        return Err(AppError::BadRequest(
            "Select one receipt day and currency".into(),
        ));
    }
    if let Some(id) = q.cursor {
        let at = c
            .query_row(
                "SELECT created_at FROM market_journal_postings WHERE rowid=?1
            AND account_kind='owner_clearing' AND subject_id='owner'",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| AppError::BadRequest("Invalid receipt cursor".into()))?;
        rows.before = (at, id);
    }
    let mut items = rows.batch(&c, filter, 51)?;
    let next_cursor = (items.len() > 50).then(|| items[49].cursor.to_string());
    items.truncate(50);
    Ok((no_store(), Json(Page { items, next_cursor })))
}

// What the platform paid itself: covers for Router downtime, and the part of a
// reversal the buyer's wallet could not return. Neither is a channel receipt.
const COSTS: &str = "SELECT p.created_at,
        CASE j.source_kind WHEN 'topup' THEN 'shortfall' ELSE 'cover' END,p.signed_units
    FROM market_journal_postings p INDEXED BY idx_market_journal_postings_subject
    CROSS JOIN market_journal_transactions j ON j.id=p.journal_id
    WHERE p.account_kind='owner_loss' AND p.subject_id='owner'
      AND p.created_at>=?1 AND p.created_at<?2
      AND (j.source_kind='topup' OR (j.source_kind IN ('share_daily_day','monthly_segment') AND j.action='platform_cover'))";

type Costs = BTreeMap<String, (usize, i64)>;

fn costs(c: &Connection, range: &Range) -> db::Result<Vec<Costs>> {
    let mut days = vec![Costs::new(); range.bounds.len() - 1];
    let mut stmt = c.prepare(COSTS)?;
    for row in stmt.query_map(params![range.start(), range.end()], |r| {
        Ok((r.get::<_, String>(0)?, r.get(1)?, r.get::<_, i64>(2)?))
    })? {
        let (time, kind, units) = row?;
        let day = range.bounds.partition_point(|s| s <= &time) - 1;
        let sum = days[day].entry(kind).or_default();
        sum.0 += 1;
        sum.1 += units;
    }
    Ok(days)
}

fn cost_json(costs: Costs) -> Vec<Value> {
    costs
        .into_iter()
        .map(|(kind, (n, units))| json!({"kind":kind,"count":n,"units":units.to_string()}))
        .collect()
}

fn summary(c: &Connection, range: Range) -> Result<Value, AppError> {
    let pending = pending(c, &range)?;
    let costs = costs(c, &range)?;
    let mut spent = Costs::new();
    for (kind, (n, units)) in costs.iter().flatten() {
        let sum = spent.entry(kind.clone()).or_default();
        sum.0 += n;
        sum.1 += units;
    }
    let mut days: Vec<BTreeMap<(String, String), (Totals, Original)>> =
        (1..range.bounds.len()).map(|_| BTreeMap::new()).collect();
    let mut total = Totals::default();
    let mut rows = Rows::new(range, false);
    loop {
        let batch = rows.batch(c, None, BATCH)?;
        for row in &batch {
            let day = rows.range.bounds.partition_point(|s| s <= &row.time) - 1;
            let (totals, amount) = days[day]
                .entry((row.chain.clone(), row.token.clone()))
                .or_default();
            if row.gross_minor > 0 {
                amount.add(row.original.as_deref());
            }
            totals.add(row);
            total.add(row);
        }
        if batch.len() < BATCH as usize {
            break;
        }
    }
    let days = days
        .into_iter()
        .zip(costs)
        .enumerate()
        .rev()
        .map(|(i, (groups, costs))| {
            let date = rows.range.from + Duration::days(i as i64);
            let groups=groups.into_iter().map(|((chain,token),(totals,amount))|json!({
            "chain":chain,"token":token,"currency":currency(&chain,&token),"totals":totals,
            "original":amount.amount(),"missing":amount.missing
        })).collect::<Vec<_>>();
            json!({"date":date,"groups":groups,"costs":cost_json(costs)})
        })
        .collect::<Vec<_>>();
    Ok(json!({"days":days,"total":total,"pending":pending,"costs":cost_json(spent)}))
}

async fn report(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<Request>,
) -> Result<impl IntoResponse, AppError> {
    let (c, _) = reader(&state, &headers).await?;
    let tx = c.transaction_with_behavior(TransactionBehavior::ReadOnly)?;
    let data = summary(&tx, q.range()?)?;
    tx.commit()?;
    Ok((no_store(), Json(data)))
}

// Paid DujiaoPay orders with no Router order only have a case, dated when it
// was found. Binance records the transfer time. The other gateways retain authenticated
// observations, not a bank timestamp. Repeated checks must not move a payment.
fn pending(c: &Connection, range: &Range) -> db::Result<Vec<Value>> {
    let mut groups = BTreeMap::<(String, String), (Original, Vec<String>)>::new();
    let mut stmt=c.prepare("SELECT channel,asset,raw,fen,id FROM (
        SELECT 'binance_pay' channel,currency asset,amount_text raw,NULL fen,NULL id,?1 observed
        FROM market_binance_pay_transfers
        WHERE status IN ('unmatched','review') AND outcome IS NULL
          AND transaction_time_ms>=?3 AND transaction_time_ms<?4
        UNION ALL
        SELECT 'perpay','CNY',NULL,p.received_fen,NULL,
            coalesce((SELECT min(first_observed_at) FROM market_topup_gateway_observations
              WHERE order_id=o.id AND gateway_status='CONFIRMED' AND evidence_sha256=p.snapshot_hash),p.checked_at)
        FROM market_perpay_orders p JOIN market_topup_orders o ON o.id=p.order_id
        WHERE p.review_reason IS NOT NULL AND p.payment_status='CONFIRMED'
          AND coalesce(p.refund_status,'NONE')='NONE'
          AND o.status!='credited' AND o.credited_journal_id IS NULL AND o.refunded_at IS NULL
          AND NOT EXISTS(SELECT 1 FROM market_topup_orders x WHERE x.corrects_order_id=o.id AND x.status='credited')
          AND NOT EXISTS(SELECT 1 FROM market_perpay_decisions d WHERE d.order_id=o.id AND d.action='refund')
        UNION ALL
        SELECT coalesce(o.gateway_chain,'dujiaopay'),coalesce(o.gateway_token_id,''),NULL,NULL,o.id,
            (SELECT min(first_observed_at) FROM market_topup_gateway_observations
              WHERE order_id=o.id AND gateway_status='paid')
        FROM market_topup_orders o JOIN market_payment_channels c ON c.id=o.channel_id
        WHERE o.status='review_required' AND c.gateway_kind='dujiaopay'
          AND o.credited_journal_id IS NULL AND o.refunded_at IS NULL
          AND NOT EXISTS(SELECT 1 FROM market_topup_orders x WHERE x.corrects_order_id=o.id AND x.status='credited')
        UNION ALL
        SELECT 'unmatched','',NULL,NULL,NULL,created_at FROM market_finance_reconciliation_cases
        WHERE code='gateway_orphan_paid_order' AND object_kind='gateway_order' AND status='open'
        ) WHERE observed>=?1 AND observed<?2")?;
    for row in stmt.query_map(
        params![range.start(), range.end(), range.start_ms, range.end_ms],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        },
    )? {
        let (chain, token, amount, fen, order) = row?;
        let (sum, orders) = groups
            .entry((chain.clone(), currency(&chain, &token)))
            .or_default();
        sum.add(fen.filter(|n| *n > 0).map(cents).or(amount).as_deref());
        if let Some(id) = order {
            orders.push(id);
        }
    }
    Ok(groups
        .into_iter()
        .map(|((chain, currency), (sum, orders))| {
            json!({
                "chain":chain,"currency":currency,"count":sum.known+sum.missing,
                "original":sum.amount(),"missing":sum.missing,"orders":orders
            })
        })
        .collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Search {
    q: Option<String>,
    order_id: Option<String>,
}

fn lookup(c: &Connection, query: Search, owner: bool) -> Result<Vec<Value>, AppError> {
    let (raw, only_id) = match (&query.q, &query.order_id) {
        (Some(q), None) => (q.trim(), false),
        (None, Some(id)) => (id.trim(), true),
        _ => {
            return Err(AppError::BadRequest(
                "Expected one order or email prefix".into(),
            ));
        }
    };
    if raw.is_empty() || raw.len() > 320 || (!only_id && raw.chars().count() < 3) {
        return Err(AppError::BadRequest(
            "Enter a full reference or at least 3 email characters".into(),
        ));
    }
    let hash = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(raw);
    // A buyer's reference is never returned as a gateway number. Only the
    // owner may match a hint, including an unverified Binance claim.
    let mut stmt=c.prepare("SELECT o.id,o.status,o.amount_minor,o.created_at,u.email_normalized,
            j.created_at,j.action='credit_manual',coalesce(o.credit_amount_minor,o.amount_minor),
            (?3 AND (coalesce(CASE WHEN lower(substr(o.payment_report_reference,1,2))='0x'
              THEN substr(o.payment_report_reference,3) ELSE o.payment_report_reference END = ?2 COLLATE NOCASE,0)
              OR EXISTS (SELECT 1 FROM market_binance_pay_orders b WHERE b.order_id=o.id
                 AND b.claimed_transfer_id=?1 AND b.matched_transfer_id IS NOT ?1))) AS buyer_match
        FROM market_topup_orders o
        LEFT JOIN users u ON u.id=o.user_id
        LEFT JOIN market_journal_transactions j ON j.id=o.credited_journal_id
        WHERE o.id=?1 OR (NOT ?4 AND (o.merchant_order_id=?1 OR o.gateway_order_id=?1
            OR substr(u.email_normalized,1,length(?1))=lower(?1)
            OR EXISTS(SELECT 1 FROM market_topup_receipts r WHERE r.order_id=o.id AND
              CASE WHEN lower(substr(r.tx_id,1,2))='0x' THEN substr(r.tx_id,3) ELSE r.tx_id END = ?2 COLLATE NOCASE)
            OR EXISTS(SELECT 1 FROM market_chain_verification_evidence e WHERE e.order_id=o.id AND
              CASE WHEN lower(substr(e.tx_id,1,2))='0x' THEN substr(e.tx_id,3) ELSE e.tx_id END = ?2 COLLATE NOCASE)
            OR EXISTS(SELECT 1 FROM market_binance_pay_transfers b WHERE b.order_id=o.id
                AND (b.binance_order_id=?1 OR b.transaction_id=?1))
            OR buyer_match))
        ORDER BY (o.id=?1) DESC,o.created_at DESC,o.id DESC LIMIT 50")?;
    Ok(stmt.query_map(params![raw,hash,owner&&!only_id,only_id],|r|Ok(json!({
        "orderId":r.get::<_,String>(0)?,"status":r.get::<_,String>(1)?,
        "grossMinor":r.get::<_,i64>(2)?,"createdAt":r.get::<_,String>(3)?,"email":r.get::<_,Option<String>>(4)?,
        "creditedAt":r.get::<_,Option<String>>(5)?,"manual":r.get::<_,Option<bool>>(6)?,
        "creditMinor":r.get::<_,i64>(7)?,"buyerMatch":r.get::<_,bool>(8)?
    })))?.collect::<db::Result<_>>()?)
}

async fn search(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<Search>,
) -> Result<impl IntoResponse, AppError> {
    let (c, owner) = reader(&state, &headers).await?;
    Ok((no_store(), Json(lookup(&c, query, owner)?)))
}

fn csv_text(out: &mut String, s: &str) {
    out.push('"');
    if s.starts_with(['\t', '\r', '\n']) || s.trim_start().starts_with(['=', '+', '-', '@']) {
        out.push('\'');
    }
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\"\""),
            '\n' | '\r' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out.push('"');
}

fn line(out: &mut String, e: Entry, zh: bool) {
    let time = e.time.get(..19).unwrap_or(&e.time).replace('T', " ");
    let method = match (e.manual, zh) {
        (true, true) => "人工",
        (true, false) => "Manual",
        (false, true) => "自动",
        (false, false) => "Automatic",
    };
    for field in [
        &time,
        &e.order_id,
        e.original_order_id.as_deref().unwrap_or_default(),
        &e.merchant_id,
        e.gateway_id.as_deref().unwrap_or_default(),
        e.hash.as_deref().unwrap_or_default(),
        e.email.as_deref().unwrap_or_default(),
        &e.chain,
        &currency(&e.chain, &e.token),
        method,
    ] {
        csv_text(out, field);
        out.push(',');
    }
    csv_text(out, e.original.as_deref().unwrap_or_default());
    write!(
        out,
        ",{},{},{},{},{},{}\r\n",
        cents(e.gross_minor),
        cents(e.credit_minor),
        cents(e.fee_minor),
        cents(e.reversed_minor),
        cents(e.total_reversed_minor),
        cents(e.estimated_cost_minor)
    )
    .unwrap();
}

fn export(c: Connection, range: Range, zh: bool) -> Result<Body, AppError> {
    let mut rows = Rows::new(range, true);
    rows.through = c.query_row(
        "SELECT coalesce(max(rowid),0) FROM market_journal_postings",
        [],
        |r| r.get(0),
    )?;
    let remaining: i64 = c.query_row(
        &format!("SELECT count(*) FROM (SELECT 1 {MOVEMENTS} LIMIT ?4)"),
        params![
            rows.range.start(),
            rows.range.end(),
            rows.through,
            LIMIT + 1
        ],
        |r| r.get(0),
    )?;
    if remaining > LIMIT {
        return Err(AppError::coded_bad_request(
            "RECEIPTS_CSV_LIMIT",
            if zh {
                "超过 10 万条，请缩短日期范围。"
            } else {
                "Over 100,000 entries. Choose a shorter date range."
            },
            Value::Null,
        ));
    }
    Ok(Body::from_stream(chunks(c, rows, remaining, zh)))
}

fn chunks(
    c: Connection,
    mut rows: Rows,
    mut remaining: i64,
    zh: bool,
) -> impl futures_util::Stream<Item = db::Result<String>> {
    async_stream::try_stream! {
        let columns=if zh {
            "记账时间(UTC),Router 单号,原 Router 单号,商户单号,网关单号,交易哈希,买家邮箱,渠道或链,币种,入账方式,原币实收,订单金额 USD,到账 USD,手续费 USD,本次退回扣回 USD,累计退回 USD,估算网关成本 USD"
        } else {
            "Posted (UTC),Router order ID,Original Router order ID,Merchant order ID,Gateway order ID,Transaction hash,Buyer email,Channel or chain,Currency,Credit method,Received,Order USD,Credited USD,Fee USD,Reversed USD,Total reversed USD,Estimated gateway cost USD"
        };
        yield format!("\u{feff}{columns}\r\n");
        while remaining>0 {
            let size=remaining.min(BATCH);
            let batch=rows.batch(&c,None,size)?;
            if batch.len() as i64!=size { Err(db::Error::Runtime("receipt export row count changed".into()))?; }
            let mut data=String::new();
            for e in batch { line(&mut data,e,zh); }
            remaining-=size;
            yield data;
        }
    }
}

async fn download(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<Request>,
) -> Result<impl IntoResponse, AppError> {
    let (c, owner) = reader(&state, &headers).await?;
    if !owner {
        return Err(AppError::Forbidden("Router owner required".into()));
    }
    let body = export(
        c,
        q.range()?,
        matches!(q.locale.as_deref(), Some("zh" | "zh-CN")),
    )?;
    Ok((
        no_store(),
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"receipts-{}-{}.csv\"", q.from, q.to),
            ),
        ],
        body,
    ))
}

#[derive(Deserialize)]
struct TokenPage {
    ids: String,
}

// Explain only equalities from token_market_verified_orders. A shortfall can
// be legitimate. Pricing, usage evidence and missing rows have no safe pair.
fn differences(c: &Connection, ids: &[&str]) -> db::Result<BTreeMap<String, Value>> {
    let mut result = BTreeMap::new();
    let mut stmt=c.prepare("SELECT o.id,o.due_units,a.details_json->>'$.due',
        o.paid_units,a.details_json->>'$.paid',o.fee_units,a.details_json->>'$.fee',
        coalesce(sum(p.signed_units) FILTER (WHERE j.action IN ('capture','supplement')
            AND p.account_kind IN ('wallet_available','wallet_held') AND p.subject_id=o.buyer),0),
        iif(o.payout='refunded',o.paid_units,0),
        -coalesce(sum(p.signed_units) FILTER (WHERE j.action='refund'
            AND p.account_kind='wallet_available' AND p.subject_id=o.buyer),0),
        iif(o.payout='credited',o.paid_units-o.fee_units,0),
        -coalesce(sum(p.signed_units) FILTER (WHERE j.action='credit'
            AND p.account_kind='wallet_available' AND p.subject_id=o.seller),0),
        iif(o.payout IN ('pending','disputed'),o.paid_units,0),
        -(SELECT coalesce(sum(signed_units),0) FROM market_journal_postings
            WHERE account_kind='unfulfilled' AND subject_id=o.id)
        FROM token_market_orders o
        LEFT JOIN token_market_audit a ON a.seq=o.settlement_seq AND a.subject=o.id AND a.action='settle'
        LEFT JOIN market_journal_transactions j ON j.source_kind='token_order' AND j.source_id=o.id
        LEFT JOIN market_journal_postings p ON p.journal_id=j.id
        WHERE o.id IN (SELECT value FROM json_each(?1))
          AND EXISTS(SELECT 1 FROM market_finance_reconciliation_cases x WHERE x.object_kind='token_order'
             AND x.object_id=o.id AND x.status='open' AND x.code='token_order_mismatch')
        GROUP BY o.id")?;
    for row in stmt.query_map(params![json!(ids).to_string()],|r|{
        let id=r.get::<_,String>(0)?;
        for (kind,left,right) in [("due",1,2),("paid",3,4),("fee",5,6),("charge",3,7),
            ("refund",8,9),("payout",10,11),("held",12,13)] {
            if let (Ok(expected),Ok(actual))=(r.get::<_,i64>(left as usize),r.get::<_,i64>(right as usize))
                && expected!=actual {
                return Ok(Some((id,json!({"kind":kind,"expected":expected.to_string(),"actual":actual.to_string()}))));
            }
        }
        Ok(None)
    })? {
        if let Some((id,diff))=row? { result.insert(id,diff); }
    }
    Ok(result)
}

async fn token_differences(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<TokenPage>,
) -> Result<impl IntoResponse, AppError> {
    let (c, _) = reader(&state, &headers).await?;
    let ids = q.ids.split(',').collect::<Vec<_>>();
    if ids.len() > 50 || ids.iter().any(|s| s.is_empty() || s.len() > 128) {
        return Err(AppError::BadRequest(
            "Expected at most 50 Token order IDs".into(),
        ));
    }
    Ok((no_store(), Json(differences(&c, &ids)?)))
}
