//! Live work for one signed-in user. No notification, delivery or read-state joins.
use crate::{
    db::{Connection, params},
    error::AppError,
    market_claims::{self, Market},
    market_reconcile::{self, FinanceScope},
    market_vouchers, share_daily,
};
use chrono::{DateTime, Duration};
use serde::Serialize;

const LIMIT: usize = 50;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Todo {
    pub kind: &'static str,
    pub market: &'static str,
    pub object_id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amount_units: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<i64>,
}

impl Todo {
    pub fn new(kind: &'static str, market: &'static str, object_id: String, label: String) -> Self {
        Self {
            kind,
            market,
            object_id,
            label,
            amount_units: None,
            count: None,
            deadline_ms: None,
        }
    }

    fn key(&self) -> (i64, &str, &str, &str) {
        (
            self.deadline_ms.unwrap_or(i64::MAX),
            self.kind,
            self.market,
            &self.object_id,
        )
    }
}

#[derive(Default, Serialize)]
pub(crate) struct List {
    items: Vec<Todo>,
    total: usize,
}

impl List {
    // Keep at most one page even for a large seller. Each owner queue is one task.
    pub fn push(&mut self, item: Todo) {
        self.total += 1;
        let i = self.items.partition_point(|t| t.key() < item.key());
        if i < LIMIT {
            self.items.insert(i, item);
            self.items.truncate(LIMIT);
        }
    }

    pub fn queue(&mut self, kind: &'static str, market: &'static str, count: i64) {
        if count > 0 {
            let mut item = Todo::new(kind, market, market.into(), String::new());
            item.count = Some(count);
            self.push(item);
        }
    }
}

/// Skip all scope subqueries in a healthy ledger. For an open case, use the
/// same scope predicates as the write guard in each indexed candidate query.
pub(crate) enum Holds {
    Clear,
    Scoped,
    Global,
}

impl Holds {
    fn read(c: &Connection) -> Result<Self, AppError> {
        if market_reconcile::critical_case_count_tx(c)? == 0 {
            return Ok(Self::Clear);
        }
        match market_reconcile::ensure_finance_scopes_safe_tx(c, &[]) {
            Ok(()) => Ok(Self::Scoped),
            Err(e) if market_reconcile::is_finance_hold(&e) => Ok(Self::Global),
            Err(e) => Err(e),
        }
    }

    pub fn safe(&self, scope: FinanceScope<'static>) -> String {
        match self {
            Self::Clear => "1".into(),
            Self::Global => "0".into(),
            Self::Scoped => format!("NOT ({})", market_reconcile::scope_blocked_sql(scope)),
        }
    }
}

pub(crate) fn of(
    c: &Connection,
    user: &str,
    owner_market: Option<(&str, &crate::model_price_catalog::PricingCatalog)>,
    ts: i64,
) -> Result<List, AppError> {
    let is_owner = owner_market.is_some();
    let mut list = List::default();
    let holds = Holds::read(c)?;
    let active = market_claims::active(c, user)?;
    for market in [Market::Share, Market::Token] {
        if active {
            market.todos(c, user, ts, &mut list)?;
        }
        if is_owner {
            list.queue("owner_claims", market.name(), market.owner_count(c)?);
        }
    }
    if let Some((market, catalog)) = owner_market {
        let pending = crate::supplier_prices::usage::recent(c, ts / 1000)?
            .into_iter()
            .filter(|(s, m, _)| catalog.supplier_price(s, m, ts / 1000).is_none())
            .count() as i64;
        if pending > 0 {
            let mut item = Todo::new(
                "owner_supplier_prices",
                "token",
                "/settings/?section=model_prices&status=unpriced".into(),
                format!("{pending} 个模型待定价"),
            );
            item.count = Some(pending);
            list.push(item);
        }
        list.queue(
            "owner_prices",
            "token",
            crate::token_market::official_prices::missing(c, catalog, ts)?,
        );
        list.queue(
            "owner_sources",
            "token",
            crate::token_market::admission::expiry::owner_count(c, market, ts)?,
        );
    }
    vouchers(c, user, is_owner, ts, &holds, &mut list)?;
    for (id, client, label) in crate::market_access::pending_requests_tx(c, user)? {
        list.push(Todo::new(
            "access_request",
            if client { "client" } else { "share" },
            id,
            label,
        ));
    }
    let mut q = c.prepare(
        "SELECT id,plan,bind_by_ms FROM share_daily_pools
        WHERE provider_user_id=?1 AND status='reached' AND bind_by_ms>?2",
    )?;
    for item in q.query_map(params![user, ts], |row| {
        let plan: String = row.get(1)?;
        let mut item = Todo::new(
            "pool_bind",
            "share",
            row.get(0)?,
            share_daily::pool_name(&plan).into(),
        );
        item.deadline_ms = row.get(2)?;
        Ok(item)
    })? {
        list.push(item?);
    }
    crate::client_market_termination::todos(c, user, is_owner, ts, &mut list)?;
    crate::share_market_termination::todos(c, user, is_owner, ts, &holds, &mut list)?;
    share_daily::renewal_plan::todos(c, user, ts, &holds, &mut list)?;
    Ok(list)
}

fn vouchers(
    c: &Connection,
    user: &str,
    owner: bool,
    ts: i64,
    holds: &Holds,
    list: &mut List,
) -> Result<(), AppError> {
    use FinanceScope::User;
    if !market_vouchers::is_verified(c, user)? {
        return Ok(());
    }
    let seller_safe = holds.safe(User("vo.seller"));
    let buyer_safe = holds.safe(User("vo.buyer"));
    let verified = market_vouchers::verified_sql("vo.buyer");
    let mut q = c.prepare(&format!(
        "SELECT vo.id,vo.state,vo.deadline,vo.paid_at,substr(vo.id,-8),vo.price_minor*vo.quantity,vo.currency
         FROM market_voucher_orders vo
         WHERE (vo.buyer=?1 AND vo.state='awaiting_payment')
            OR (vo.seller=?1 AND vo.late_state='open' AND vo.seller IS NOT
                (SELECT e.actor FROM market_voucher_events e WHERE e.object_kind='order'
                 AND e.object_id=vo.id AND e.action!='askedBuyer' ORDER BY e.id DESC LIMIT 1))
            OR (vo.seller=?1 AND vo.state='paid' AND {seller_safe} AND {buyer_safe} AND {verified}
                AND NOT EXISTS(SELECT 1 FROM market_voucher_cards k WHERE k.order_id=vo.id AND k.frozen=1))"))?;
    for row in q.query_map(params![user], |r| {
        let state: String = r.get(1)?;
        let date: String = if state == "paid" {
            r.get(3)?
        } else {
            r.get(2)?
        };
        Ok((
            r.get(0)?,
            state,
            date,
            r.get(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, String>(6)?,
        ))
    })? {
        let (id, state, date, label, price, currency) = row?;
        let (kind, deadline) = match state.as_str() {
            "awaiting_payment" => {
                let end = millis(&date)?;
                if end <= ts {
                    continue;
                }
                ("voucher_pay", Some(end))
            }
            "paid" => (
                "voucher_deliver",
                Some(
                    millis(&date)?
                        + Duration::minutes(market_vouchers::ESCALATION_MINUTES).num_milliseconds(),
                ),
            ),
            _ => ("voucher_late", None),
        };
        let mut item = Todo::new(kind, "voucher", id, label);
        item.deadline_ms = deadline;
        if currency == "USD" {
            item.amount_units = Some(crate::market_wallet::units_from_minor(price)?.to_string());
        }
        list.push(item);
    }
    if owner {
        use market_vouchers::{FALSE_PAYMENT, PAYMENT_REVERSED};
        let count = c.query_row(
            &format!("SELECT count(*) + (SELECT count(*) FROM market_financial_risk_events r
                INDEXED BY market_financial_risk_events_kind_object
                JOIN market_voucher_orders o ON o.id=r.object_id AND o.buyer=r.subject_id
                WHERE r.kind IN ('{FALSE_PAYMENT}','{PAYMENT_REVERSED}') AND o.buyer!=?1 AND o.seller!=?1
                AND CASE WHEN r.kind='{PAYMENT_REVERSED}' THEN r.id={}
                    ELSE {} END)
             FROM market_voucher_orders INDEXED BY voucher_open_cases WHERE
             (state='disputed' OR late_state='open') AND buyer!=?1 AND seller!=?1",
                market_vouchers::open_reversal_sql("o.id"),market_vouchers::appeal_pending_sql()),
            params![user],
            |r| r.get(0),
        )?;
        list.queue("owner_vouchers", "voucher", count);
    }
    Ok(())
}

fn millis(at: &str) -> Result<i64, AppError> {
    DateTime::parse_from_rfc3339(at)
        .map(|v| v.timestamp_millis())
        .map_err(|_| AppError::Internal("Invalid market deadline".into()))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) fn find(
    c: &Connection,
    user: &str,
    owner: bool,
    ts: i64,
    kind: &str,
) -> serde_json::Value {
    let page = of(
        c,
        user,
        owner.then_some(("token@router.test", &Default::default())),
        ts,
    )
    .unwrap();
    serde_json::json!(page.items.iter().find(|t| t.kind == kind))
}
