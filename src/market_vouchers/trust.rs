//! Who may trade and who may adjudicate: dispute-handler grants, seller
//! suspensions and progressive buyer limits. These rules began in the retired
//! C2C market; migration 0142 moved their state into voucher-owned tables.
use super::*;
use axum::http::StatusCode;

/// Risk-event kinds. The `c2c_` names are historical data identifiers kept
/// so older strikes keep counting; `market_financial_risk_events` is immutable.
pub(super) const UNPAID_STRIKE: &str = "c2c_unpaid";
pub(crate) const FALSE_PAYMENT: &str = "c2c_false_payment";
pub(super) const FALSE_PAYMENT_CLEARED: &str = "c2c_false_payment_cleared";
pub(crate) const PAYMENT_REVERSED: &str = "voucher_payment_reversed";
pub(super) const REVERSAL_CLOSED: &str = "voucher_reversal_closed";

/// The outstanding report's id, or NULL. Both lookups use (kind, object_id).
pub(crate) fn open_reversal_sql(order_id: &str) -> String {
    format!(
        "(SELECT report.id FROM market_financial_risk_events report
        WHERE report.kind='{PAYMENT_REVERSED}' AND report.object_id={order_id}
        AND NOT EXISTS(SELECT 1 FROM market_financial_risk_events closed
            WHERE closed.kind='{REVERSAL_CLOSED}' AND closed.object_id=report.id))"
    )
}

/// Active restriction for this order and buyer, including a confirmed reversal.
pub(crate) fn restriction_sql() -> String {
    format!(
        "(SELECT strike.id FROM market_financial_risk_events strike
        WHERE o.state IN ('returned','delivered') AND strike.kind='{FALSE_PAYMENT}'
        AND strike.object_id=o.id AND strike.subject_id=o.buyer
        AND NOT EXISTS(SELECT 1 FROM market_financial_risk_events cleared
            WHERE cleared.kind='{FALSE_PAYMENT_CLEARED}' AND cleared.object_id=strike.id))"
    )
}

fn eligible_purchase_sql() -> String {
    format!(
        "p.buyer=u.id AND {} IS NULL",
        open_reversal_sql("p.order_id")
    )
}

/// Open orders that still reserve a buyer's exposure or a seller's custody.
const OPEN: &str = "('awaiting_payment','paid','disputed')";

fn problem(code: &'static str, message: &str) -> AppError {
    AppError::Coded {
        status: StatusCode::CONFLICT,
        code,
        message: message.into(),
        details: json!({}),
    }
}
fn audit(
    c: &Connection,
    actor: &str,
    action: &str,
    kind: &str,
    id: &str,
    reason: &str,
    time: &str,
) -> Result<(), AppError> {
    c.execute("INSERT INTO market_finance_audit_events(id,actor_user_id,action,object_kind,object_id,reason_code,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![Uuid::new_v4().to_string(),actor,action,kind,id,reason,time]).storage()?;
    Ok(())
}

pub(crate) fn dispute_handler_tx(c: &Connection, user: &str) -> Result<bool, AppError> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM market_voucher_dispute_handlers h JOIN users u ON u.id=h.user_id WHERE h.user_id=?1 AND h.enabled=1 AND u.status='active' AND u.email_verified_at IS NOT NULL)",params![user],|r|r.get(0)).storage()
}
/// Enabled handlers who are not a party to the order.
pub(super) fn independent_handlers_tx(
    c: &Connection,
    buyer: &str,
    seller: &str,
) -> Result<Vec<String>, AppError> {
    c.prepare("SELECT h.user_id FROM market_voucher_dispute_handlers h JOIN users u ON u.id=h.user_id WHERE h.enabled=1 AND u.status='active' AND u.email_verified_at IS NOT NULL AND h.user_id NOT IN (?1,?2)").storage()?
        .query_map(params![buyer, seller], |r| r.get::<_, String>(0)).storage()?
        .collect::<crate::db::Result<Vec<_>>>().storage()
}
pub(super) struct Resolvers<'a> {
    pub owner: Option<&'a str>,
    pub admins: &'a std::collections::HashSet<String>,
    pub admins_json: String,
}

impl<'a> Resolvers<'a> {
    pub fn new(owner: Option<&'a str>, admins: &'a std::collections::HashSet<String>) -> Self {
        Self {
            owner: owner.filter(|email| admins.contains(*email)),
            admins,
            admins_json: json!(admins).to_string(),
        }
    }
}

/// SQL expressions for the parties and the current set of administrators
/// eligible to serve as Owner or delegated handler.
pub(super) fn resolver_sql(buyer: &str, seller: &str, owner: &str, admins: &str) -> String {
    format!(
        "(EXISTS(SELECT 1 FROM users ru WHERE ru.email_normalized=({owner})
              AND ru.status='active' AND ru.email_verified_at IS NOT NULL AND ru.id NOT IN({buyer},{seller}))
          OR EXISTS(SELECT 1 FROM market_voucher_dispute_handlers rh JOIN users ru ON ru.id=rh.user_id
              WHERE rh.enabled=1 AND ru.status='active' AND ru.email_verified_at IS NOT NULL AND rh.user_id NOT IN({buyer},{seller})
              AND ru.email_normalized IN(SELECT value FROM json_each({admins}))))"
    )
}
/// Whether a dispute between `buyer` and `seller` would have someone to
/// decide it: without one, a party's claim could never be settled.
pub(super) fn has_independent_resolver_tx(
    c: &Connection,
    resolvers: &Resolvers<'_>,
    buyer: &str,
    seller: &str,
) -> Result<bool, AppError> {
    c.query_row(
        &format!("SELECT {}", resolver_sql("?1", "?2", "?3", "?4")),
        params![buyer, seller, resolvers.owner, resolvers.admins_json],
        |r| r.get(0),
    )
    .storage()
}
/// The Owner delegates dispute decisions to another administrator; the grant
/// carries no other finance authority. `version` is 0 for a first grant.
pub(super) fn set_dispute_handler_tx(
    c: &Connection,
    actor: &str,
    email: &str,
    version: i64,
    enabled: bool,
    time: &str,
) -> Result<Value, AppError> {
    let user: String = c
        .query_row(
            "SELECT id FROM users WHERE email_normalized=?1",
            params![email],
            |r| r.get(0),
        )
        .optional()
        .storage()?
        .ok_or_else(|| AppError::NotFound("The administrator must sign in first".into()))?;
    if user == actor {
        return Err(AppError::Forbidden(
            "Delegate disputes to an independent administrator".into(),
        ));
    }
    if enabled {
        verified(c, &user)?;
    }
    let prior: Option<i64> = c
        .query_row(
            "SELECT version FROM market_voucher_dispute_handlers WHERE user_id=?1",
            params![user],
            |r| r.get(0),
        )
        .optional()
        .storage()?;
    if prior.unwrap_or(0) != version {
        return Err(conflict("Dispute grant changed; reload"));
    }
    c.execute("INSERT INTO market_voucher_dispute_handlers(user_id,version,enabled,granted_by,updated_at) VALUES(?1,1,?2,?3,?4) ON CONFLICT(user_id) DO UPDATE SET version=version+1,enabled=excluded.enabled,granted_by=excluded.granted_by,updated_at=excluded.updated_at",params![user,enabled,actor,time]).storage()?;
    let action = if enabled {
        "grant_voucher_dispute"
    } else {
        "revoke_voucher_dispute"
    };
    audit(
        c,
        actor,
        action,
        "voucher_dispute_handler",
        &user,
        "voucher_disputes_only_no_general_finance_authority",
        time,
    )?;
    Ok(json!({"id": user}))
}

pub(super) fn seller_suspended_tx(c: &Connection, user: &str) -> Result<bool, AppError> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_voucher_seller_suspensions WHERE user_id=?1 AND suspended=1)",
        params![user],
        |r| r.get(0),
    )
    .storage()
}
/// Suspending stops new listings and sales; open orders still finish so no
/// buyer loses a paid claim. `version` is 0 when the seller has no row yet.
pub(super) fn set_suspension_tx(
    c: &Connection,
    actor: &str,
    user: &str,
    version: i64,
    suspended: bool,
    reason: &str,
    time: &str,
) -> Result<Value, AppError> {
    let reason = bounded(reason, 500)?;
    let known: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)",
            params![user],
            |r| r.get(0),
        )
        .storage()?;
    if !known {
        return Err(missing());
    }
    let count = if version == 0 {
        c.execute("INSERT INTO market_voucher_seller_suspensions(user_id,version,suspended,reason,updated_by,updated_at) VALUES(?1,1,?2,?3,?4,?5) ON CONFLICT(user_id) DO NOTHING",params![user,suspended,reason,actor,time]).storage()?
    } else {
        c.execute("UPDATE market_voucher_seller_suspensions SET version=version+1,suspended=?3,reason=?4,updated_by=?5,updated_at=?6 WHERE user_id=?1 AND version=?2",params![user,version,suspended,reason,actor,time]).storage()?
    };
    if count != 1 {
        return Err(conflict("Seller changed; reload"));
    }
    let action = if suspended { "suspend" } else { "unsuspend" };
    audit(c, actor, action, "voucher_seller", user, &reason, time)?;
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        "buyer",
        user,
        "voucher_seller_changed",
        "voucher_seller",
        user,
        &format!("voucher-suspension:{user}:{}", version + 1),
        // The admin's reason stays internal; the seller only learns the new state.
        json!({ "suspended": suspended }),
        time,
    )?;
    Ok(json!({"id": user}))
}

/// Unpaid strikes within 24 hours that stop new purchases, and for how long
/// from the strike that reached the limit.
pub(super) const UNPAID_LIMIT: i64 = 5;
pub(super) const UNPAID_COOLDOWN_HOURS: i64 = 3;
/// A buyer who cancels this soon after ordering (a wrong face value, a price
/// they did not expect) has not left an order unpaid; no strike.
pub(super) const FREE_CANCEL_MINUTES: i64 = 5;

pub(super) enum Restriction {
    FalsePayment { order_id: Option<String> },
    Unpaid { until: String },
}
impl Restriction {
    /// The refusal `check_buyer_tx` returns, and its details for the policy view.
    fn details(&self) -> Value {
        match self {
            Self::FalsePayment { order_id } => {
                json!({ "reason": "falsePayment", "orderId": order_id })
            }
            Self::Unpaid { until } => {
                json!({ "reason": "unpaid", "limit": UNPAID_LIMIT, "until": until })
            }
        }
    }
    fn error(&self) -> AppError {
        let message = match self {
            Self::FalsePayment { .. } => {
                "New purchases are restricted after a verified false payment"
            }
            Self::Unpaid { .. } => "New purchases are paused after too many unpaid orders",
        };
        AppError::coded_conflict("VOUCHER_BUYER_RESTRICTED", message, self.details())
    }
}

// A legacy strike still blocks purchases but has no voucher order to open.
pub(super) fn false_payment_tx(
    c: &Connection,
    user: &str,
) -> Result<Option<Restriction>, AppError> {
    c.query_row(
            "SELECT o.id FROM market_financial_risk_events e
             LEFT JOIN market_voucher_orders o ON o.id=e.object_id AND o.buyer=e.subject_id
             WHERE e.kind=?2 AND e.subject_id=?1
                AND NOT EXISTS(SELECT 1 FROM market_financial_risk_events r WHERE r.kind=?3 AND r.subject_id=e.subject_id AND r.object_id=e.id)
             ORDER BY e.created_at DESC LIMIT 1",
            params![user, FALSE_PAYMENT, FALSE_PAYMENT_CLEARED],
            |r| Ok(Restriction::FalsePayment { order_id: r.get(0)? }),
        )
        .optional()
        .storage()
}

/// A reopened payment excuses the original strike only until the cards are
/// returned. Exclude it both as a cooldown start and from the rolling count.
fn restricted_tx(c: &Connection, user: &str, time: &str) -> Result<Option<Restriction>, AppError> {
    if let Some(restriction) = false_payment_tx(c, user)? {
        return Ok(Some(restriction));
    }
    let latest: Option<String> = c
        .query_row(
            "SELECT e.created_at FROM market_financial_risk_events e
             WHERE e.subject_id=?1 AND e.kind=?3
               AND NOT EXISTS(SELECT 1 FROM market_voucher_orders o WHERE o.reopened_from=e.object_id AND o.state IN('paid','disputed','delivered'))
               AND julianday(e.created_at)>julianday(?2)-?4/24.0
               AND julianday(e.created_at)<=julianday(?2)
               AND (SELECT COUNT(*) FROM market_financial_risk_events s
                    WHERE s.subject_id=e.subject_id AND s.kind=e.kind
                      AND NOT EXISTS(SELECT 1 FROM market_voucher_orders o WHERE o.reopened_from=s.object_id AND o.state IN('paid','disputed','delivered'))
                      AND julianday(s.created_at)>julianday(e.created_at)-1
                      AND julianday(s.created_at)<=julianday(e.created_at))>=?5
             ORDER BY julianday(e.created_at) DESC LIMIT 1",
            params![
                user,
                time,
                UNPAID_STRIKE,
                UNPAID_COOLDOWN_HOURS,
                UNPAID_LIMIT
            ],
            |r| r.get(0),
        )
        .optional()
        .storage()?;
    latest
        .map(|at| {
            Ok(Restriction::Unpaid {
                until: (parse_time(&at)? + Duration::hours(UNPAID_COOLDOWN_HOURS)).to_rfc3339(),
            })
        })
        .transpose()
}
/// Per-order cap and concurrent order slots, earned through redeemed purchases
/// from several sellers on an account of some age.
fn tier(age_days: f64, volume_minor: i64, trades: i64, peers: i64) -> (i64, i64) {
    if age_days >= 30.0 && volume_minor >= 200_000 && trades >= 10 && peers >= 3 {
        (500_000, 2)
    } else if age_days >= 7.0 && volume_minor >= 50_000 && trades >= 3 && peers >= 2 {
        (50_000, 2)
    } else {
        (10_000, 1)
    }
}
/// What a buyer may order now: the tier's per-order cap and concurrent
/// order slots, what their open orders already use, and any restriction.
pub(super) struct Allowance {
    pub(super) per_order_minor: i64,
    pub(super) slots: i64,
    pub(super) open_count: i64,
    pub(super) open_minor: i64,
    pub(super) exempt_order: Option<String>,
    pub(super) restriction: Option<Restriction>,
}
impl Allowance {
    /// The largest face total one new order may have now; 0 when none fits.
    pub(super) fn available_minor(&self) -> i64 {
        if self.restriction.is_some() || self.open_count >= self.slots {
            return 0;
        }
        let total = self.per_order_minor.saturating_mul(self.slots);
        self.per_order_minor
            .min(total.saturating_sub(self.open_minor))
            .max(0)
    }
    /// The caller's purchase allowance as the policy view shows it.
    pub(super) fn view(&self) -> Value {
        json!({
            "availableMinor": self.available_minor(),
            "perOrderMinor": self.per_order_minor,
            "restriction": self.restriction.as_ref().map(Restriction::details),
        })
    }
}
/// What stops one more order from taking more face value: the binding limit
/// `order_allowance_tx` reports, and the refusal for an order above it.
pub(super) enum Limit {
    /// The buyer is restricted (see `Restriction`).
    Restricted(Restriction),
    /// No one independent of buyer and seller could settle a dispute.
    NoResolver,
    /// The buyer's open orders fill their slots or their total.
    OpenOrders(Option<String>),
    /// The account tier's per-order cap.
    PerOrder,
    /// The seller's open reservations for new buyers are full.
    SellerExposure,
    SellerOutflow,
    BuyerIncoming,
    OrderSlots,
    Attempts,
    AccountHold,
    Unavailable,
}
impl Limit {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Restricted(_) => "restricted",
            Self::NoResolver => "noResolver",
            Self::OpenOrders(_) => "openOrders",
            Self::PerOrder => "perOrder",
            Self::SellerExposure => "sellerExposure",
            Self::SellerOutflow => "sellerOutflow",
            Self::BuyerIncoming => "buyerIncoming",
            Self::OrderSlots => "orderSlots",
            Self::Attempts => "attempts",
            Self::AccountHold => "accountHold",
            Self::Unavailable => "unavailable",
        }
    }
    pub(super) fn error(&self) -> AppError {
        match self {
            Self::Restricted(restriction) => restriction.error(),
            Self::NoResolver => problem(
                "VOUCHER_NO_INDEPENDENT_HANDLER",
                "No independent dispute handler is available for this seller",
            ),
            Self::OpenOrders(_) | Self::PerOrder => problem(
                "VOUCHER_ORDER_LIMIT",
                "Purchase exceeds the account's available order limit",
            ),
            Self::SellerExposure => problem(
                "VOUCHER_NEW_BUYER_EXPOSURE",
                "Seller's pending reservations for new buyers are full",
            ),
            Self::SellerOutflow => conflict("Shared wallet outflow limit exceeded"),
            Self::BuyerIncoming => problem(
                "WALLET_INCOMING_LIMIT",
                "recipient's rolling incoming credit limit would be exceeded",
            ),
            Self::OrderSlots => conflict("Too many unfinished purchases"),
            Self::Attempts => AppError::TooManyRequests("Too many purchase attempts".into()),
            Self::AccountHold => crate::market_reconcile::finance_hold_error(),
            Self::Unavailable => conflict("This listing is temporarily unavailable"),
        }
    }
    /// The limit as the buy-limit view shows it: its name, and a buyer
    /// restriction's details (as the policy view gives them).
    pub(super) fn view(&self) -> Value {
        let restriction = match self {
            Self::Restricted(restriction) => restriction.details(),
            _ => Value::Null,
        };
        let mut view = json!({ "reason": self.name(), "restriction": restriction });
        if let Self::OpenOrders(Some(id)) = self {
            view["exemptOrderId"] = json!(id);
        }
        view
    }
}
/// The buyer's allowance; `check_buyer_tx` refuses any order above it.
pub(super) fn buyer_allowance_tx(
    c: &Connection,
    user: &str,
    time: &str,
) -> Result<Allowance, AppError> {
    let restriction = restricted_tx(c, user, time)?;
    let (age,trades,peers,volume):(f64,i64,i64,i64)=c.query_row(&format!("SELECT MAX(0,COALESCE(julianday(?2)-julianday(u.created_at),0)),COUNT(DISTINCT p.order_id),COUNT(DISTINCT p.seller),COALESCE(SUM(p.minor),0)
        FROM users u LEFT JOIN market_voucher_redeemed_purchases p ON {} WHERE u.id=?1 GROUP BY u.id",eligible_purchase_sql()),params![user,time],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().storage()?.unwrap_or((0.0,0,0,0));
    let (per_order_minor, slots) = tier(age, volume, trades, peers);
    let (mut open_count,mut open_minor):(i64,i64)=c.query_row(&format!("SELECT COUNT(*),COALESCE(SUM(face_minor*quantity),0) FROM market_voucher_orders WHERE buyer=?1 AND state IN {OPEN}"),params![user],|r|Ok((r.get(0)?,r.get(1)?))).storage()?;
    // Only the buyer's tier budget changes. A buyer dispute qualifies at the
    // instant it was opened, never just because it aged in the handler queue.
    let mut exempt_order = None;
    if slots == 1
        && open_count > 0
        && let Some((id, minor)) = c
            .query_row(
                &format!(
                    "SELECT o.id,o.face_minor*o.quantity FROM market_voucher_orders o
                WHERE o.buyer=?1 AND o.state IN ('paid','disputed') AND {expired}
                  AND NOT EXISTS(SELECT 1 FROM market_financial_risk_events
                      WHERE subject_id=?1 AND kind=?3)
                  AND (o.state='paid' OR EXISTS(SELECT 1 FROM market_voucher_events e
                      WHERE e.object_kind='order' AND e.object_id=o.id AND (e.action='escalated'
                          OR (e.action='disputed' AND e.actor=o.buyer AND {late_dispute}))))
                ORDER BY o.paid_at,o.id LIMIT 1",
                    expired = check_expired_sql("?2"),
                    late_dispute = check_expired_sql("e.created_at")
                ),
                params![user, time, FALSE_PAYMENT],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()
            .storage()?
    {
        open_count -= 1;
        open_minor -= minor;
        exempt_order = Some(id);
    }
    Ok(Allowance {
        per_order_minor,
        slots,
        open_count,
        open_minor,
        exempt_order,
        restriction,
    })
}
/// The largest face total `user` may order from `seller` now, and the limit
/// that sets it. An order reserves the buyer's exposure before payment; a new
/// buyer's (one slot) open orders also count against the seller's bounded
/// new-buyer exposure; and an order needs someone independent of both
/// parties who could settle a dispute. On a tie the buyer's own limit is
/// named. The checkout shows this and `check_buyer_tx` enforces it.
pub(super) fn order_allowance_tx(
    c: &Connection,
    resolvers: &Resolvers<'_>,
    user: &str,
    seller: &str,
    time: &str,
) -> Result<(i64, Limit), AppError> {
    let mut allowance = buyer_allowance_tx(c, user, time)?;
    if let Some(restriction) = allowance.restriction.take() {
        return Ok((0, Limit::Restricted(restriction)));
    }
    if !has_independent_resolver_tx(c, resolvers, user, seller)? {
        return Ok((0, Limit::NoResolver));
    }
    let available = allowance.available_minor();
    let buyer_limit =
        if allowance.open_count >= allowance.slots || available < allowance.per_order_minor {
            Limit::OpenOrders(allowance.exempt_order)
        } else {
            Limit::PerOrder
        };
    if allowance.slots == 1 {
        let (new_count,new_minor):(i64,i64)=c.query_row(&format!("SELECT COUNT(*),COALESCE(SUM(o.face_minor*o.quantity),0) FROM market_voucher_orders o WHERE o.seller=?1 AND o.state IN {OPEN} AND NOT EXISTS(
            SELECT 1 FROM users u WHERE u.id=o.buyer AND julianday(?2)-julianday(u.created_at)>=7 AND
            EXISTS(SELECT 1 FROM market_voucher_redeemed_purchases p WHERE {} GROUP BY p.buyer HAVING SUM(p.minor)>=50000 AND COUNT(DISTINCT p.order_id)>=3 AND COUNT(DISTINCT p.seller)>=2))",eligible_purchase_sql()),params![seller,time],|r|Ok((r.get(0)?,r.get(1)?))).storage()?;
        let posted = wallet_snapshot_tx(c, seller)?.posted_units;
        let cap = (crate::market_common::floor_minor_units(posted) / 4).clamp(10_000, 100_000);
        let room = if new_count >= 3 {
            0
        } else {
            cap.saturating_sub(new_minor).max(0)
        };
        if room < available {
            return Ok((room, Limit::SellerExposure));
        }
    }
    Ok((available, buyer_limit))
}
/// Refuses an order of `minor` face value above `order_allowance_tx`.
#[cfg(test)]
pub(super) fn check_buyer_tx(
    c: &Connection,
    resolvers: &Resolvers<'_>,
    user: &str,
    seller: &str,
    minor: i64,
    time: &str,
) -> Result<(), AppError> {
    let (max, limit) = order_allowance_tx(c, resolvers, user, seller, time)?;
    if minor > max {
        return Err(limit.error());
    }
    Ok(())
}
/// Whether the buyer and address may place an order now.
pub(super) fn attempt_available_tx(
    c: &Connection,
    user: &str,
    ip: Option<&str>,
    time: &str,
) -> Result<bool, AppError> {
    let count:i64=c.query_row("SELECT COUNT(*) FROM market_voucher_attempts WHERE (user_id=?1 OR ip=?2) AND julianday(created_at)>=julianday(?3)-1.0/24",params![user,ip,time],|r|r.get(0)).storage()?;
    Ok(count < 10)
}

pub(super) fn record_attempt_tx(
    c: &Connection,
    user: &str,
    ip: &str,
    time: &str,
) -> Result<(), AppError> {
    c.execute(
        "INSERT INTO market_voucher_attempts(id,user_id,ip,created_at) VALUES(?1,?2,?3,?4)",
        params![id(), user, ip, time],
    )
    .storage()?;
    Ok(())
}
/// Attempts only matter for an hour; keep a day for investigation.
pub(super) fn prune_attempts_tx(c: &Connection, time: &str) -> Result<(), AppError> {
    c.execute(
        "DELETE FROM market_voucher_attempts WHERE julianday(created_at)<julianday(?1)-1",
        params![time],
    )
    .storage()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::tier;
    #[test]
    fn tiers_need_age_volume_trades_and_distinct_sellers() {
        assert_eq!(tier(0.0, 0, 0, 0), (10_000, 1));
        assert_eq!(tier(7.0, 50_000, 3, 2), (50_000, 2));
        assert_eq!(tier(7.0, 50_000, 3, 1), (10_000, 1));
        assert_eq!(tier(30.0, 200_000, 10, 3), (500_000, 2));
        assert_eq!(tier(29.0, 200_000, 10, 3), (50_000, 2));
    }
}
