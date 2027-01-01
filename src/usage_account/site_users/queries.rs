//! The wallet statement negates signed_units. Only actual purchases count,
//! including the historical token_market and platform_period debit actions.
//! A reservation can also have a positive wallet leg.
use super::*;
use crate::db::{self, FromSql, Row, Statement, types::Value};
use std::collections::VecDeque;

pub(crate) const USERS: &str = "
    SELECT u.id,u.email_normalized,u.status='active',unixepoch(u.created_at),unixepoch(u.last_login_at),
        (SELECT max(unixepoch(k.last_used_at)) FROM user_api_tokens k INDEXED BY user_api_tokens_owner
         WHERE k.user_id=u.id AND unixepoch(k.last_used_at)<=?1),
        EXISTS(SELECT 1 FROM market_journal_postings p INDEXED BY wallet_statement_postings
            CROSS JOIN market_journal_transactions j INDEXED BY wallet_statement_journals ON j.id=p.journal_id
            WHERE p.subject_id=u.id AND p.account_kind IN ('wallet_available','wallet_held') AND p.signed_units>0
            AND ((j.source_kind='token_order' AND j.action IN ('capture','supplement'))
              OR (j.source_kind='token_market' AND j.action='debit')
              OR (j.source_kind='share_daily' AND j.action IN ('capture','debit'))
              OR (j.source_kind='share_addon' AND j.action='capture')
              OR (j.source_kind='platform_period' AND j.action IN ('capture','debit','renew'))
              OR (j.source_kind='metered_batch' AND j.action='capture')
              OR (j.source_kind='metered_accrual' AND j.action='debit_and_earn')))
    FROM users u";

// Log timestamps are seconds, orders use milliseconds. The two time indexes
// have opposite directions; rowid breaks ties in their native index order.
const PAGE: usize = 4096;

pub(crate) fn logs() -> String {
    let evidence = pages::failure_columns("l.status_code", "l.stream_status", "l.error_message");
    // Leave the status NULL while a request has neither a final HTTP status
    // nor a terminal outcome. Only sub-200 rows need the outcome lookup.
    format!(
        "SELECT l.created_at,l.rowid,coalesce(l.user_email,''),
            CASE WHEN l.status_code>=200 THEN l.status_code
                 WHEN json_valid(l.service_terminal_json)
                  AND trim(l.service_terminal_json->>'outcome') NOT IN ('','pending')
                 THEN l.status_code END{evidence}
        FROM share_request_logs l INDEXED BY idx_share_request_logs_created_at
        WHERE (l.created_at,l.rowid)>(?1,?3) AND l.created_at<=?2 AND l.is_health_check=0
        AND NOT EXISTS(SELECT 1 FROM token_market_attempts WHERE id=l.request_id)
        AND NOT EXISTS(SELECT 1 FROM token_market_orders WHERE id=l.request_id)
        ORDER BY l.created_at,l.rowid LIMIT ?4"
    )
}

pub(crate) const ORDERS: &str = "
    SELECT o.started_ms,o.rowid,o.buyer,o.status,
        CASE WHEN o.status IN ('failed','interrupted') THEN o.reason END,
        CASE WHEN o.status IN ('failed','interrupted') THEN
            (SELECT a.http_status FROM token_market_attempts a WHERE a.id=o.attempt_id AND a.order_id=o.id)
        END
    FROM token_market_orders o INDEXED BY token_market_orders_history
    WHERE o.started_ms>=?1 AND o.started_ms<=?2 AND (o.started_ms>?1 OR o.rowid<?3)
    ORDER BY o.started_ms,o.rowid DESC LIMIT ?4";

// Decode the borrowed order status before the row is dropped. Only failed
// orders need more columns to determine their reason.
struct OrderStatus(Option<Outcome>);

impl FromSql for OrderStatus {
    fn from_sql(value: &Value, index: usize) -> db::Result<Self> {
        let Value::Text(status) = value else {
            return Err(db::Error::InvalidColumnType(index));
        };
        Ok(Self(match status.as_str() {
            "success" => Some(Outcome::Success),
            "active" | "awaiting_usage" => Some(Outcome::Pending),
            "buyer_cancelled" => Some(Outcome::Cancelled),
            _ => None,
        }))
    }
}

fn outcome(row: &Row<'_>, market: bool) -> db::Result<Outcome> {
    let field = |i: usize| {
        row.get::<_, Option<String>>(i)
            .map(Option::unwrap_or_default)
    };
    let reason = if market {
        if let OrderStatus(Some(result)) = row.get(3)? {
            return Ok(result);
        }
        // A failed settlement can follow an HTTP 200. Without an error
        // status, let r31 use the machine code and fall back to "other".
        let status = row
            .get::<_, Option<i64>>(5)?
            .filter(|s| *s >= 400)
            .unwrap_or(600);
        people::failure(status, &field(4)?, "", "")
    } else {
        match row.get::<_, Option<i64>>(3)? {
            Some(200..=399) => return Ok(Outcome::Success),
            // A Client restart can close a request without a final HTTP status.
            Some(..=199) => return Ok(Outcome::Interrupted),
            None => return Ok(Outcome::Pending),
            Some(status) => people::failure(status, &field(4)?, &field(5)?, &field(6)?),
        }
    };
    Ok(match reason {
        Some(people::Failure::Cancelled) => Outcome::Cancelled,
        Some(people::Failure::Reason(code)) => Outcome::Failed(code),
        None => Outcome::Failed("other"),
    })
}

struct History {
    statement: Statement,
    market: bool,
    end: i64,
    cursor: (i64, i64),
    page: VecDeque<(i64, String, Outcome)>,
    done: bool,
}

impl History {
    fn new(
        c: &Connection,
        window: &AccountUsagePeriodWindow,
        market: bool,
    ) -> Result<Self, AppError> {
        let (statement, end, rowid) = if market {
            (c.prepare(ORDERS)?, window.end.timestamp_millis(), i64::MAX)
        } else {
            (c.prepare(&logs())?, window.end.timestamp(), i64::MIN)
        };
        Ok(Self {
            statement,
            market,
            end,
            cursor: (0, rowid),
            page: VecDeque::new(),
            done: false,
        })
    }

    fn peek_ms(&mut self) -> Result<Option<i64>, AppError> {
        if self.page.is_empty() && !self.done {
            let args = params![self.cursor.0, self.end, self.cursor.1, PAGE as i64];
            for row in self.statement.query_map(args, |r| {
                Ok(((r.get(0)?, r.get(1)?), r.get(2)?, outcome(r, self.market)?))
            })? {
                let (cursor, caller, result) = row?;
                self.cursor = cursor;
                let ms = if self.market {
                    cursor.0
                } else {
                    cursor.0 * 1000
                };
                self.page.push_back((ms, caller, result));
            }
            self.done = self.page.len() < PAGE;
        }
        Ok(self.page.front().map(|row| row.0))
    }
}

// Merge the two index walks oldest first so each success sees an exact
// failure count across both sources without a second pass.
pub(super) fn requests(
    c: &Connection,
    window: &AccountUsagePeriodWindow,
    mut visit: impl FnMut(bool, i64, String, Outcome),
) -> Result<(), AppError> {
    let mut logs = History::new(c, window, false)?;
    let mut orders = History::new(c, window, true)?;
    loop {
        let source = match (logs.peek_ms()?, orders.peek_ms()?) {
            (None, None) => return Ok(()),
            (None, _) => &mut orders,
            (Some(l), Some(o)) if o < l => &mut orders,
            _ => &mut logs,
        };
        let (ms, caller, result) = source.page.pop_front().unwrap();
        visit(source.market, ms, caller, result);
    }
}
