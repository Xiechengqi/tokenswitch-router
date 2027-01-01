//! Bounded index walks. Keep rows excluded by deduplication in the page
//! until after LIMIT so even a run of retries can't monopolize the lock.
use super::*;
use crate::db::{Row, types::Value};
use crate::model_pricing::service_tier_sql;

pub(super) const PAGE_SIZE: usize = 512;

#[derive(Default)]
pub(super) struct Request {
    pub at: i64,
    pub session: String,
    pub agent_key: Option<String>,
    pub client_family: Option<String>,
    pub latency_ms: u64,
    pub first_token_ms: Option<u64>,
    pub started_at_ms: Option<i64>,
    pub status_code: i64,
    pub installation: String,
    pub share: String,
    pub name: String,
    pub caller: String,
    pub subdomain: Option<String>,
    pub model: String,
    pub app: String,
    pub supplier: Option<String>,
    pub tier: String,
    pub tokens: TokenSplit,
    pub failed: bool,
    pub failure: Option<people::Failure>,
    pub order: Option<Order>,
}

pub(super) struct Order {
    pub paid: i64,
    decision: Option<String>,
    raw: Option<String>,
}

impl Order {
    pub fn tokens(&self) -> TokenSplit {
        #[derive(serde::Deserialize)]
        struct Decision {
            usage: Option<ValueTokens>,
        }
        let t = self
            .decision
            .as_deref()
            .and_then(|s| serde_json::from_str::<Decision>(s).ok()?.usage)
            .or_else(|| serde_json::from_str(self.raw.as_deref()?).ok())
            .unwrap_or_default();
        TokenSplit {
            input: t.fresh_input,
            output: t.output,
            cache_read: t.cache_read,
            cache_write: t
                .cache_write5m
                .saturating_add(t.cache_write1h)
                .saturating_add(t.cache_write_unknown),
            write_short: t.cache_write5m,
            write_long: t.cache_write1h,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum LogScope {
    Consumer,
    Conversation,
    Card,
    Global,
    Provider,
}

// Only failed provider rows need these fields. Keep JSON operations inside
// the CASE so a normal request never touches the terminal document.
pub(super) fn failure_columns(status: &str, stream: &str, message: &str) -> String {
    format!(
        ",CASE WHEN {status}>=400 THEN CASE WHEN json_valid(l.service_terminal_json)
                  THEN CAST(l.service_terminal_json->>'failureKind' AS TEXT) END END,
              CASE WHEN {status}>=400 THEN {stream} END,
              CASE WHEN {status}>=400 THEN {message} END"
    )
}

pub(super) fn log_sql(scope: LogScope) -> String {
    let extra = match scope {
        LogScope::Consumer | LogScope::Conversation => {
            // Only expose the duration. Parse terminal JSON for possible restarts only.
            ",l.session_id,l.agent_key,l.client_family,
             CASE WHEN l.status_code=0 AND (l.usage_state='interrupted' OR l.stream_status='interrupted') THEN 0
                  WHEN CASE WHEN (l.status_code=0 OR instr(l.service_terminal_json,'server_restarted'))
                              AND json_valid(l.service_terminal_json)
                       THEN l.service_terminal_json->>'failureKind'='server_restarted'
                         OR (l.status_code=0 AND l.service_terminal_json->>'outcome'='interrupted') END
                  THEN 0 ELSE l.latency_ms END AS latency_ms,l.first_token_ms,l.started_at_ms"
        }
        LogScope::Provider => {
            &failure_columns("l.status_code", "l.stream_status", "l.error_message")
        }
        _ => "",
    };
    log_query(scope, extra)
}

fn log_query(scope: LogScope, extra: &str) -> String {
    // capacity_request_observations is Gateway-only, with NULL user_email.
    // Such requests belong in the provider view, never under a buyer identity.
    let (index, filter, skip) = match scope {
        LogScope::Consumer | LogScope::Conversation | LogScope::Card => (
            "idx_share_request_logs_user_email_created",
            "l.user_email=?1",
            "EXISTS(SELECT 1 FROM token_market_attempts WHERE id=l.request_id)
             OR EXISTS(SELECT 1 FROM token_market_orders WHERE id=l.request_id)",
        ),
        LogScope::Provider => ("idx_share_request_logs_share_id", "l.share_id=?1", "0"),
        LogScope::Global => (
            "idx_share_request_logs_created_at",
            "1",
            "trim(coalesce(l.user_email,''))=''",
        ),
    };
    let (cursor, order, caller) = match scope {
        LogScope::Provider => (
            "l.created_at<=?3 AND (l.created_at<?3 OR l.rowid>?4)",
            "ASC",
            "lower(trim(coalesce(l.user_email,'')))",
        ),
        _ => ("(l.created_at,l.rowid)<(?3,?4)", "DESC", "''"),
    };
    let session = match scope {
        LogScope::Conversation => "AND trim(coalesce(l.session_id,''),?6)=?5",
        _ => "",
    };
    format!(
        "SELECT l.created_at,l.rowid,
             {skip} OR EXISTS(SELECT 1 FROM gateway_request_observations g
                 WHERE g.request_id=l.request_id AND g.share_id=l.share_id),
             l.installation_id,l.share_id,trim(l.share_name),nullif(trim(s.subdomain),''),
             coalesce(nullif(trim(l.actual_model),''),nullif(trim(l.model),''),'unknown'),
             l.app_type,l.price_supplier,{tier},l.status_code,
             l.input_tokens,l.output_tokens,l.cache_read_tokens,l.cache_creation_tokens,
             coalesce(l.cache_creation_5m_tokens,0),coalesce(l.cache_creation_1h_tokens,0),{caller}{extra}
         FROM share_request_logs l INDEXED BY {index}
         LEFT JOIN shares s ON s.share_id=l.share_id
         WHERE {filter} AND l.is_health_check=0 AND l.created_at>=?2 AND {cursor} {session}
         ORDER BY l.created_at DESC,l.rowid {order} LIMIT {PAGE_SIZE}",
        tier = service_tier_sql!("l")
    )
}

pub(super) fn orders_sql() -> String {
    // The buyer index is (buyer, started_ms DESC, rowid ASC). Read one
    // settled order, never one row per attempt. The buyer's tier comes
    // from the contract even if the seller forced priority upstream.
    format!(
        "SELECT o.started_ms,o.rowid,o.settlement_seq IS NULL,
                coalesce(l.installation_id,s.installation_id,''),coalesce(o.share_id,''),
                coalesce(nullif(trim(l.actual_model),''),nullif(trim(o.model),''),'unknown'),
                coalesce(l.app_type,''),coalesce(l.price_supplier,o.supplier),
                coalesce(CASE WHEN json_valid(o.terms_json)
                              THEN nullif(trim(o.terms_json->>'tier'),'') END,'standard'),
                coalesce(a.http_status,l.status_code,0),iif(o.payout='refunded',0,o.paid_units),
                t.decision_json,o.usage_json
         FROM token_market_orders o INDEXED BY token_market_orders_buyer
         LEFT JOIN token_market_contracts t ON t.order_id=o.id
         LEFT JOIN token_market_attempts a ON a.id=o.attempt_id AND a.order_id=o.id
         LEFT JOIN share_request_logs l ON l.request_id=coalesce(o.attempt_id,o.id) AND l.share_id=o.share_id
         LEFT JOIN shares s ON s.share_id=o.share_id
         WHERE o.buyer=(SELECT id FROM users WHERE email_normalized=?1)
           AND o.started_ms BETWEEN ?2 AND ?3 AND (o.started_ms<?3 OR o.rowid>?4)
         ORDER BY o.started_ms DESC,o.rowid LIMIT {PAGE_SIZE}"
    )
}

type Cursor = (Value, i64);
type PageRow = (Cursor, Option<Request>);

fn log_row(r: &Row<'_>) -> crate::db::Result<PageRow> {
    let cursor: Cursor = (r.get(0)?, r.get(1)?);
    if r.get::<_, bool>(2)? {
        return Ok((cursor, None));
    }
    let status_code = r.get(11)?;
    let n = |i: usize| r.get::<_, i64>(i).map(|x| x.max(0) as u64);
    Ok((
        cursor,
        Some(Request {
            at: r.get(0)?,
            caller: r.get(18)?,
            installation: r.get(3)?,
            share: r.get(4)?,
            name: r.get(5)?,
            subdomain: r.get(6)?,
            model: r.get(7)?,
            app: r.get(8)?,
            supplier: r.get(9)?,
            tier: r.get(10)?,
            status_code,
            failed: status_code >= 400,
            tokens: TokenSplit {
                input: n(12)?,
                output: n(13)?,
                cache_read: n(14)?,
                cache_write: n(15)?,
                write_short: n(16)?,
                write_long: n(17)?,
            },
            ..Default::default()
        }),
    ))
}

fn consumer_row(row: &Row<'_>, filter: Option<&str>) -> crate::db::Result<PageRow> {
    let session = row.get::<_, Option<String>>(19)?.unwrap_or_default();
    if filter.is_some_and(|id| conversations::conversation_id(&session) != id) {
        return Ok(((row.get(0)?, row.get(1)?), None));
    }
    let (cursor, mut request) = log_row(row)?;
    if let Some(r) = &mut request {
        r.session = session;
        r.agent_key = row.get(20)?;
        r.client_family = row.get(21)?;
        r.latency_ms = row.get::<_, i64>(22)?.max(0) as u64;
        r.first_token_ms = row
            .get::<_, Option<i64>>(23)?
            .and_then(|n| u64::try_from(n).ok())
            .map(|n| {
                if r.latency_ms == 0 {
                    n
                } else {
                    n.min(r.latency_ms)
                }
            });
        r.started_at_ms = row.get(24)?;
    }
    Ok((cursor, request))
}

fn order_row(r: &Row<'_>) -> crate::db::Result<PageRow> {
    let cursor: Cursor = (r.get(0)?, r.get(1)?);
    if r.get::<_, bool>(2)? {
        return Ok((cursor, None));
    }
    Ok((
        cursor,
        Some(Request {
            at: r.get::<_, i64>(0)? / 1000,
            installation: r.get(3)?,
            share: r.get(4)?,
            model: r.get(5)?,
            app: r.get(6)?,
            supplier: r.get(7)?,
            tier: r.get(8)?,
            failed: r.get::<_, i64>(9)? >= 400,
            order: Some(Order {
                paid: r.get(10)?,
                decision: r.get(11)?,
                raw: r.get(12)?,
            }),
            ..Default::default()
        }),
    ))
}

impl Usage {
    pub(super) async fn read_consumer(
        &mut self,
        store: &AppStore,
        email: Option<&str>,
        window: &AccountUsagePeriodWindow,
    ) -> Result<(), AppError> {
        let scope = if email.is_some() {
            LogScope::Card
        } else {
            LogScope::Global
        };
        self.pages(
            store,
            &log_sql(scope),
            email.unwrap_or_default(),
            Value::Integer(window.start_at.timestamp()),
            (Value::Integer(window.end.timestamp()), i64::MAX),
            log_row,
        )
        .await?;
        if let Some(email) = email {
            self.pages(
                store,
                &orders_sql(),
                email,
                Value::Integer(window.start_at.timestamp_millis()),
                (Value::Integer(window.end.timestamp_millis()), 0),
                order_row,
            )
            .await?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) async fn read_share(
        &mut self,
        store: &AppStore,
        share: &str,
        window: &AccountUsagePeriodWindow,
    ) -> Result<(), AppError> {
        self.pages(
            store,
            &log_query(LogScope::Provider, ""),
            share,
            Value::Integer(window.start_at.timestamp()),
            (Value::Integer(window.end.timestamp()), 0),
            log_row,
        )
        .await?;
        self.pages(
            store,
            &gateway_query(""),
            share,
            Value::Text(window.start_at.to_rfc3339()),
            (Value::Text(window.end.to_rfc3339()), i64::MAX),
            gateway_row,
        )
        .await
    }

    async fn pages(
        &mut self,
        store: &AppStore,
        sql: &str,
        key: &str,
        start: Value,
        mut cursor: Cursor,
        map: fn(&Row<'_>) -> crate::db::Result<PageRow>,
    ) -> Result<(), AppError> {
        loop {
            let c = store.conn.lock().await;
            let mut statement = c.prepare(sql)?;
            // db::Statement::query_map buffers owned rows. Even decoding
            // those rows can be done after handing the connection back.
            let rows = statement.query_map(params![key, start, cursor.0, cursor.1], map)?;
            drop(c);
            let mut count = 0;
            for row in rows {
                let (next, request) = row?;
                count += 1;
                cursor = next;
                if let Some(request) = request {
                    if let Some(prices) = &mut self.prices
                        && (!request.tokens.is_empty() || request.order.is_some())
                    {
                        prices.load(store, &request).await;
                    }
                    self.record(request);
                }
            }
            if count < PAGE_SIZE {
                return Ok(());
            }
            tokio::task::yield_now().await;
        }
    }
}

// The Gateway reports raw Codex input. Fall back to the receipt as a unit
// when the observation has no counters. Never invent a caller for a gateway.
pub(super) fn gateway_sql() -> String {
    gateway_query(&failure_columns(
        "coalesce(g.status_code,l.status_code,0)",
        "coalesce(nullif(l.stream_status,''),g.status)",
        "coalesce(nullif(g.error_message,''),l.error_message)",
    ))
}

fn gateway_query(extra: &str) -> String {
    format!("SELECT coalesce(unixepoch(g.created_at),0),g.rowid,unixepoch(g.created_at) IS NULL,
                coalesce(s.installation_id,''),g.share_id,coalesce(s.share_name,''),nullif(trim(s.subdomain),''),
                coalesce(nullif(trim(g.actual_model),''),nullif(trim(l.actual_model),''),nullif(trim(g.model),''),
                    nullif(trim(l.model),''),nullif(trim(g.requested_model),''),'unknown'),
                coalesce(l.app_type,g.request_agent),l.price_supplier,{tier},coalesce(g.status_code,l.status_code,0),
                coalesce(l.input_tokens,0),coalesce(l.output_tokens,0),coalesce(l.cache_read_tokens,0),
                coalesce(l.cache_creation_tokens,0),coalesce(l.cache_creation_5m_tokens,0),
                coalesce(l.cache_creation_1h_tokens,0),'',g.created_at,
                lower(g.request_agent)='codex',g.input_tokens,g.output_tokens,g.cache_read_tokens,g.cache_creation_tokens{extra}
         FROM gateway_request_observations g INDEXED BY idx_gateway_request_observations_share_time
         JOIN shares s ON s.share_id=g.share_id
         LEFT JOIN share_request_logs l ON l.request_id=g.request_id AND l.share_id=g.share_id AND l.is_health_check=0
         WHERE g.share_id=?1 AND g.created_at>=?2 AND (g.created_at,g.rowid)<(?3,?4)
         ORDER BY g.created_at DESC,g.rowid DESC LIMIT {PAGE_SIZE}",tier=service_tier_sql!("l"))
}

fn gateway_row(r: &Row<'_>) -> crate::db::Result<PageRow> {
    let ((_, id), mut request) = log_row(r)?;
    if let Some(req) = &mut request {
        let mut observed = TokenSplit {
            input: r.get(21)?,
            output: r.get(22)?,
            cache_read: r.get(23)?,
            cache_write: r.get(24)?,
            ..Default::default()
        };
        if r.get::<_, bool>(20)? {
            observed.input = observed.input.saturating_sub(observed.cache_read);
        }
        if !observed.is_empty() {
            if observed.cache_write == req.tokens.cache_write {
                observed.write_short = req.tokens.write_short;
                observed.write_long = req.tokens.write_long;
            }
            req.tokens = observed;
        }
    }
    Ok(((r.get(19)?, id), request))
}

pub(crate) fn consumer_log_sql(detail: bool) -> String {
    log_sql(if detail {
        LogScope::Conversation
    } else {
        LogScope::Consumer
    })
}

// SQLite trim defaults to ASCII space. Match the Unicode White_Space set
// used by str::trim so a session cannot disappear on its way to detail.
const SPACE: &str = "\t\n\x0b\x0c\r \u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}";

fn walk_snapshot(
    c: &Connection,
    sql: &str,
    key: &str,
    start: Value,
    mut cursor: Cursor,
    session: Option<&str>,
    map: impl Fn(&Row<'_>) -> crate::db::Result<PageRow>,
    mut visit: impl FnMut(Request),
) -> Result<(), AppError> {
    let mut stmt = c.prepare(sql)?;
    loop {
        let mut count = 0;
        let args = match session {
            Some(id) => params![key, start, cursor.0, cursor.1, id, SPACE],
            None => params![key, start, cursor.0, cursor.1],
        };
        for row in stmt.query_map(args, &map)? {
            let (next, request) = row?;
            cursor = next;
            count += 1;
            if let Some(r) = request {
                visit(r);
            }
        }
        if count < PAGE_SIZE {
            return Ok(());
        }
    }
}

fn provider_row(row: &Row<'_>, (cursor, mut request): PageRow) -> crate::db::Result<PageRow> {
    if let Some(r) = &mut request
        && r.failed
    {
        let first = row.column_count() - 3;
        let field = |i: usize| {
            row.get::<_, Option<String>>(first + i)
                .map(Option::unwrap_or_default)
        };
        r.failure = people::failure(r.status_code, &field(0)?, &field(1)?, &field(2)?);
    }
    Ok((cursor, request))
}

pub(crate) fn provider_queries() -> (String, String) {
    (log_sql(LogScope::Provider), gateway_sql())
}

impl Usage {
    pub(super) fn scan_shares(
        &mut self,
        c: &Connection,
        catalog: &Arc<crate::model_price_catalog::PricingCatalog>,
        shares: &[String],
        window: &AccountUsagePeriodWindow,
    ) -> Result<(), AppError> {
        let (logs, gateway) = provider_queries();
        for share in shares {
            walk_snapshot(
                c,
                &logs,
                share,
                Value::Integer(window.start_at.timestamp()),
                (Value::Integer(window.end.timestamp()), 0),
                None,
                |row| provider_row(row, log_row(row)?),
                |r| self.record_snapshot(c, catalog, r),
            )?;
            walk_snapshot(
                c,
                &gateway,
                share,
                Value::Text(window.start_at.to_rfc3339()),
                (Value::Text(window.end.to_rfc3339()), i64::MAX),
                None,
                |row| provider_row(row, gateway_row(row)?),
                |r| self.record_snapshot(c, catalog, r),
            )?;
        }
        Ok(())
    }

    pub(super) fn scan(
        &mut self,
        c: &Connection,
        catalog: &Arc<crate::model_price_catalog::PricingCatalog>,
        email: &str,
        start: i64,
        end: i64,
        filter: Option<&str>,
    ) -> Result<(), AppError> {
        // A rowid reflects sync order. Sort ties by the actual start, including
        // a second split over two pages, before comparing adjacent requests.
        let mut second = Vec::<Request>::new();
        let mut flush = |rows: &mut Vec<Request>| {
            rows.sort_by_key(|r| std::cmp::Reverse(r.start_ms()));
            for row in rows.drain(..) {
                self.record_snapshot(c, catalog, row);
            }
        };
        // Opaque ids only carry a digest. For those, check the original
        // locally within the same indexed time bounds.
        let session = match filter {
            Some("none") => Some(""),
            Some(id) if !id.starts_with("s:~") => id.strip_prefix("s:"),
            _ => None,
        };
        walk_snapshot(
            c,
            &consumer_log_sql(session.is_some()),
            email,
            Value::Integer(start),
            (Value::Integer(end), i64::MAX),
            session,
            |row| consumer_row(row, filter),
            |r| {
                if second.first().is_some_and(|prev| prev.at != r.at) {
                    flush(&mut second);
                }
                second.push(r);
            },
        )?;
        flush(&mut second);
        Ok(())
    }

    pub(super) fn scan_orders(
        &mut self,
        c: &Connection,
        catalog: &Arc<crate::model_price_catalog::PricingCatalog>,
        email: &str,
        window: &AccountUsagePeriodWindow,
    ) -> Result<(), AppError> {
        walk_snapshot(
            c,
            &orders_sql(),
            email,
            Value::Integer(window.start_at.timestamp_millis()),
            (Value::Integer(window.end.timestamp_millis()), 0),
            None,
            order_row,
            |r| self.record_snapshot(c, catalog, r),
        )
    }
}
