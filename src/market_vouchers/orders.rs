use super::*;
use crate::market_notifications::enqueue_user_notification_tx;

pub(crate) const ESCALATION_MINUTES: i64 = 24 * 60;
const REMINDER_KEY: &str = "voucher:reminder:";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Operation {
    Paid,
    Cancel,
    Deliver,
    Dispute,
    Note,
    Late,
}
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Decision {
    Deliver,
    Return,
    FalsePayment,
    CloseLate,
    ClearRestriction,
}
pub(super) struct Order {
    pub(super) id: String,
    pub(super) buyer: String,
    pub(super) seller: String,
    state: String,
    version: i64,
    quantity: usize,
    face_minor: i64,
    pay_minor: i64,
    currency: String,
    paid_at: Option<String>,
    deadline: String,
    created_at: String,
    late: Option<String>,
}
fn order(c: &Connection, id: &str) -> Result<Order, AppError> {
    c.query_row(
        "SELECT id,buyer,seller,state,version,quantity,deadline,late_state,created_at,
                face_minor,price_minor*quantity,currency,paid_at
         FROM market_voucher_orders WHERE id=?1",
        params![id],
        |r| {
            Ok(Order {
                id: r.get(0)?,
                buyer: r.get(1)?,
                seller: r.get(2)?,
                state: r.get(3)?,
                version: r.get(4)?,
                quantity: r.get::<_, i64>(5)? as usize,
                deadline: r.get(6)?,
                late: r.get(7)?,
                created_at: r.get(8)?,
                face_minor: r.get(9)?,
                pay_minor: r.get(10)?,
                currency: r.get(11)?,
                paid_at: r.get(12)?,
            })
        },
    )
    .optional()
    .storage()?
    .ok_or_else(missing)
}
fn notice(
    c: &Connection,
    o: &Order,
    event: &str,
    actor: Option<&str>,
    time: &str,
) -> Result<(), AppError> {
    let mut payload = json!({
        "orderId":o.id, "action":event, "status":o.state, "version":o.version,
        "faceMinor":o.face_minor, "quantity":o.quantity, "payMinor":o.pay_minor, "currency":o.currency,
    });
    match event {
        "ordered" => payload["dueAt"] = json!(o.deadline),
        "paid" | "reminder" => {
            if let Some(at) = &o.paid_at {
                payload["dueAt"] = json!(after(at, ESCALATION_MINUTES)?);
            }
        }
        "delivered" => {
            payload["deliveredBy"] = json!(if actor == Some(&o.seller) {
                "seller"
            } else {
                "handler"
            });
        }
        _ => {}
    }
    let mut send = |user: &str, role: &str| {
        payload["role"] = json!(role);
        let key = match (event, role) {
            ("reminder", _) => format!("{REMINDER_KEY}{}", o.id),
            (_, "handler") => format!("voucher:{}:{}:handler:{user}", o.id, o.version),
            _ => format!("voucher:{}:{}:{role}", o.id, o.version),
        };
        enqueue_user_notification_tx(
            c,
            "buyer",
            user,
            "voucher_order_updated",
            "voucher_order",
            &o.id,
            &key,
            payload.clone(),
            time,
        )
    };
    for (user, role) in [(&o.buyer, "buyer"), (&o.seller, "seller")] {
        let skip = match event {
            "ordered" | "paid" | "cancelled" | "late" | "reminder" => role == "buyer",
            "disputed" | "note" => actor == Some(user),
            _ => false,
        };
        if !skip {
            send(user, role)?;
        }
    }
    let opened = matches!(event, "disputed" | "late" | "escalated");
    if opened {
        for user in trust::independent_handlers_tx(c, &o.buyer, &o.seller)? {
            send(&user, "handler")?;
        }
    }
    let closes_case=matches!(event,"delivered"|"returned"|"falsePayment"|"lateClosed") &&
        c.query_row("SELECT EXISTS(SELECT 1 FROM market_voucher_events WHERE object_kind='order' AND object_id=?1 AND action IN('disputed','escalated','late'))",params![o.id],|r|r.get::<_,bool>(0)).storage()?;
    if opened || closes_case {
        crate::market_notifications::owner_signal_tx(
            c,
            "voucher_dispute",
            "voucher_order",
            &o.id,
            json!({"orderId":o.id,"action":event}),
            time,
            !opened,
        )?;
    }
    Ok(())
}
fn updated(
    c: &Connection,
    id: &str,
    event: &str,
    a: Option<&AuthSession>,
    note: &str,
    time: &str,
) -> Result<Value, AppError> {
    record(c, "order", id, event, a, note, time)?;
    notice(
        c,
        &order(c, id)?,
        event,
        a.map(|a| a.user_id.as_str()),
        time,
    )?;
    Ok(json!({"id":id}))
}
/// The financial and account limits shared by the checkout and reservation.
pub(super) fn purchase_allowance(
    c: &Connection,
    resolvers: &trust::Resolvers<'_>,
    buyer: &str,
    seller: &str,
    ip: Option<&str>,
    time: &str,
) -> Result<(i64, trust::Limit), AppError> {
    use trust::Limit;
    let (mut max, mut limit) = trust::order_allowance_tx(c, resolvers, buyer, seller, time)?;
    if max == 0 {
        return Ok((max, limit));
    }
    let wallet = transferable(c)?;
    let outgoing = outflow_remaining(c, &wallet, seller, time)?;
    let incoming = crate::market_risk::incoming_remaining_tx(c, buyer, time, true)?;
    let floor = crate::market_common::floor_minor_units;
    for (remaining, reason) in [
        (
            wallet.transfer_max_minor.min(floor(outgoing)),
            Limit::SellerOutflow,
        ),
        (floor(incoming), Limit::BuyerIncoming),
    ] {
        if remaining < max {
            max = remaining;
            limit = reason;
        }
    }
    let (seller_active,ip_active):(i64,i64)=c.query_row("SELECT COALESCE(SUM(seller=?1),0),COALESCE(SUM(created_ip=?2),0) FROM market_voucher_orders WHERE state IN('awaiting_payment','paid','disputed') AND (seller=?1 OR created_ip=?2)",params![seller,ip],|r|Ok((r.get(0)?,r.get(1)?))).storage()?;
    if seller_active >= 10 || ip_active >= 6 {
        return Ok((0, Limit::OrderSlots));
    }
    if !trust::attempt_available_tx(c, buyer, ip, time)? {
        return Ok((0, Limit::Attempts));
    }
    Ok((max, limit))
}

pub(super) fn buy(
    c: &Connection,
    a: &AuthSession,
    resolvers: &trust::Resolvers<'_>,
    listing: &str,
    version: i64,
    quantity: i64,
    price_minor: i64,
    ip: &str,
    time: &str,
) -> Result<Value, AppError> {
    if !(1..=MAX_BATCH as i64).contains(&quantity) {
        return Err(invalid("Invalid order quantity"));
    }
    let (seller,face,currency,bps):(String,i64,String,i64)=c.query_row("SELECT seller,face_minor,currency,multiplier_bps FROM market_voucher_listings WHERE id=?1 AND version=?2 AND active=1",params![listing,version],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().storage()?.ok_or_else(||conflict("Listing terms changed"))?;
    if seller == a.user_id {
        return Err(invalid("Choose another seller's listing"));
    }
    // The order locks the price computed now; it must be the one the buyer saw.
    let pricing = Pricing::load(c, time)?;
    let unit = pricing
        .unit(face, &currency, bps)
        .ok_or_else(|| conflict("The exchange rate is unavailable; try again later"))?;
    if unit != price_minor {
        return Err(conflict(
            "The price moved with the exchange rate; review the new price",
        ));
    }
    let effective = pricing.effective(bps);
    let rate = pricing.rate(&currency);
    let policy = listings::seller_open(c, &seller, time)?;
    safe(c, &a.user_id)?;
    let minor = face * quantity;
    let (max, limit) = purchase_allowance(c, resolvers, &a.user_id, &seller, Some(ip), time)?;
    if minor > max {
        return Err(limit.error());
    }
    trust::record_attempt_tx(c, &a.user_id, ip, time)?;
    let oid = id();
    c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,method,instructions,qr,state,created_at,deadline,created_ip,multiplier_bps,fx_rate_micros)
       SELECT ?1,id,version,seller,?2,face_minor,?3,?8,currency,method,instructions,qr,'awaiting_payment',?4,?5,?7,?9,?10 FROM market_voucher_listings WHERE id=?6",params![oid,a.user_id,quantity,time,after(time,policy.payment_minutes)?,listing,ip,unit,effective,rate]).storage()?;
    changed(c.execute("INSERT INTO market_voucher_order_items(order_id,card_id) SELECT ?1,id FROM market_voucher_cards WHERE listing_id=?2 AND state='listed' AND frozen=0 ORDER BY id LIMIT ?3",params![oid,listing,quantity]).storage()?,quantity as usize)?;
    changed(c.execute("UPDATE market_voucher_cards SET state='locked',order_id=?1,version=version+1 WHERE id IN(SELECT card_id FROM market_voucher_order_items WHERE order_id=?1) AND state='listed' AND frozen=0",params![oid]).storage()?,quantity as usize)?;
    updated(c, &oid, "ordered", Some(a), "", time)
}
/// Who closes an order, which decides the checks `finish` repeats.
#[derive(Clone, Copy, PartialEq)]
enum Closer {
    /// The buyer or seller. Delivery needs the buyer verified and clear of
    /// any finance hold.
    Party,
    /// A dispute handler's adjudication: delivery settles a claim already
    /// paid for, so the buyer's account state does not block it.
    Handler,
    /// Housekeeping, which checked the order's inventory itself first.
    Expiry,
}
fn finish(c: &Connection, o: &Order, next: &str, by: Closer, time: &str) -> Result<(), AppError> {
    if by != Closer::Expiry && audit::order_broken(c, &o.id)? {
        return Err(conflict("Order inventory needs reconciliation"));
    }
    if next == "delivered" {
        let ids = c
            .prepare("SELECT card_id FROM market_voucher_order_items WHERE order_id=?1")
            .storage()?
            .query_map(params![o.id], |r| r.get::<_, String>(0))
            .storage()?
            .collect::<crate::db::Result<Vec<_>>>()
            .storage()?;
        for id in ids {
            if audit::card_broken(c, &id)? {
                return Err(conflict("Card funding or custody needs reconciliation"));
            }
        }
        safe(c, &o.seller)?;
        if by == Closer::Party {
            safe(c, &o.buyer)?;
            verified(c, &o.buyer)?;
        }
        changed(c.execute("UPDATE market_voucher_cards SET state='held',holder=?2,order_id=NULL,listing_id=NULL,version=version+1 WHERE order_id=?1 AND state='locked' AND holder=?3 AND frozen=0",params![o.id,o.buyer,o.seller]).storage()?,o.quantity)?;
    } else {
        changed(c.execute("UPDATE market_voucher_cards SET state=CASE WHEN (SELECT active FROM market_voucher_listings WHERE id=market_voucher_cards.listing_id)=1 THEN 'listed' ELSE 'held' END,
            listing_id=CASE WHEN (SELECT active FROM market_voucher_listings WHERE id=market_voucher_cards.listing_id)=1 THEN listing_id ELSE NULL END,order_id=NULL,version=version+1
            WHERE order_id=?1 AND state='locked' AND holder=?2",params![o.id,o.seller]).storage()?,o.quantity)?;
    }
    changed(c.execute("UPDATE market_voucher_orders SET state=?2,version=version+1,delivered_at=CASE WHEN ?2='delivered' THEN ?3 END WHERE id=?1 AND version=?4",params![o.id,next,time,o.version]).storage()?,1)
}
/// A party's step on their order. `owner` (as for `buy`) decides whether the
/// order still has an independent resolver: an unpaid order without one may
/// be cancelled at any time without an unpaid strike.
pub(super) fn act(
    c: &Connection,
    a: &AuthSession,
    resolvers: &trust::Resolvers<'_>,
    id: &str,
    version: i64,
    op: Operation,
    note: Option<&str>,
    time: &str,
) -> Result<Value, AppError> {
    let o = order(c, id)?;
    let buyer = o.buyer == a.user_id;
    if !buyer && o.seller != a.user_id {
        return Err(missing());
    }
    if version != o.version {
        return Err(conflict("Order changed; review the current state"));
    }
    let text = if matches!(op, Operation::Note | Operation::Dispute | Operation::Late) {
        bounded(note.unwrap_or_default(), 800)?
    } else {
        String::new()
    };
    if op == Operation::Note {
        let recent:i64=c.query_row("SELECT COUNT(*) FROM market_voucher_events WHERE actor=?1 AND action='note' AND julianday(created_at)>julianday(?2)-1.0/24",params![a.user_id,time],|r|r.get(0)).storage()?;
        if recent >= 20 {
            return Err(AppError::TooManyRequests(
                "Too many order notes in one hour".into(),
            ));
        }
    }
    let event = match op {
        Operation::Paid
            if buyer
                && o.state == "awaiting_payment"
                && parse_time(time)? <= parse_time(&o.deadline)? + Duration::minutes(2) =>
        {
            c.execute("UPDATE market_voucher_orders SET state='paid',paid_at=?2,version=version+1 WHERE id=?1",params![id,time]).storage()?;
            "paid"
        }
        Operation::Cancel if buyer && o.state == "awaiting_payment" => {
            finish(c, &o, "cancelled", Closer::Party, time)?;
            // Backing out right after locking is a change of mind, not an
            // unpaid order; nor is leaving an order no one could adjudicate.
            if parse_time(time)?
                > parse_time(&o.created_at)? + Duration::minutes(trust::FREE_CANCEL_MINUTES)
                && trust::has_independent_resolver_tx(c, resolvers, &o.buyer, &o.seller)?
            {
                strike(c, &o, trust::UNPAID_STRIKE, None, "", time)?;
            }
            "cancelled"
        }
        Operation::Deliver if !buyer && matches!(o.state.as_str(), "paid" | "disputed") => {
            finish(c, &o, "delivered", Closer::Party, time)?;
            "delivered"
        }
        Operation::Dispute if o.state == "paid" => {
            c.execute(
                "UPDATE market_voucher_orders SET state='disputed',version=version+1 WHERE id=?1",
                params![id],
            )
            .storage()?;
            "disputed"
        }
        Operation::Late
            if buyer && matches!(o.state.as_str(), "expired" | "cancelled") && o.late.is_none() =>
        {
            c.execute(
                "UPDATE market_voucher_orders SET late_state='open',version=version+1 WHERE id=?1",
                params![id],
            )
            .storage()?;
            "late"
        }
        Operation::Note
            if matches!(o.state.as_str(), "paid" | "disputed")
                || o.late.as_deref() == Some("open") =>
        {
            c.execute(
                "UPDATE market_voucher_orders SET version=version+1 WHERE id=?1",
                params![id],
            )
            .storage()?;
            "note"
        }
        _ => return Err(conflict("This action is unavailable for the current order")),
    };
    updated(c, id, event, Some(a), &text, time)
}
fn strike(
    c: &Connection,
    o: &Order,
    kind: &str,
    actor: Option<&AuthSession>,
    reason: &str,
    time: &str,
) -> Result<(), AppError> {
    c.execute("INSERT OR IGNORE INTO market_financial_risk_events(id,kind,subject_id,object_id,details_json,created_at) VALUES(?1,?2,?3,?4,?5,?6)",params![id(),kind,o.buyer,o.id,json!({"actor":actor.map(|a|&a.user_id),"proofId":actor.and_then(|a|a.financial_proof_id.as_ref()),"evidence":reason}).to_string(),time]).storage()?;
    Ok(())
}
pub(super) fn restriction(c: &Connection, order: &str) -> Result<Option<String>, AppError> {
    c.query_row("SELECT e.id FROM market_financial_risk_events e WHERE e.kind=?2 AND e.object_id=?1 AND NOT EXISTS(SELECT 1 FROM market_financial_risk_events r WHERE r.kind=?3 AND r.object_id=e.id)",params![order,trust::FALSE_PAYMENT,trust::FALSE_PAYMENT_CLEARED],|r|r.get(0)).optional().storage()
}
pub(super) fn resolve(
    c: &Connection,
    a: &AuthSession,
    id: &str,
    version: i64,
    decision: Decision,
    reason: &str,
    time: &str,
) -> Result<Value, AppError> {
    let o = order(c, id)?;
    if o.buyer == a.user_id || o.seller == a.user_id {
        return Err(AppError::Forbidden(
            "An independent dispute handler is required".into(),
        ));
    }
    if o.version != version {
        return Err(conflict("Order changed; review the evidence"));
    }
    let reason = bounded(reason, 800)?;
    let event = if decision == Decision::CloseLate && o.late.as_deref() == Some("open") {
        c.execute(
            "UPDATE market_voucher_orders SET late_state='closed',version=version+1 WHERE id=?1",
            params![id],
        )
        .storage()?;
        "lateClosed"
    } else if o.state == "returned" && decision == Decision::ClearRestriction {
        let original = restriction(c, id)?
            .ok_or_else(|| conflict("There is no active restriction for this order"))?;
        c.execute("INSERT INTO market_financial_risk_events(id,kind,subject_id,object_id,details_json,created_at) VALUES(?1,?6,?2,?3,?4,?5)",params![super::id(),o.buyer,original,json!({"actor":a.user_id,"orderId":id,"evidence":reason,"proofId":a.financial_proof_id}).to_string(),time,trust::FALSE_PAYMENT_CLEARED]).storage()?;
        c.execute(
            "UPDATE market_voucher_orders SET version=version+1 WHERE id=?1",
            params![id],
        )
        .storage()?;
        "clearRestriction"
    } else if o.state == "disputed"
        && matches!(
            decision,
            Decision::Deliver | Decision::Return | Decision::FalsePayment
        )
    {
        let next = if decision == Decision::Deliver {
            "delivered"
        } else {
            "returned"
        };
        finish(c, &o, next, Closer::Handler, time)?;
        if decision == Decision::FalsePayment {
            strike(c, &o, trust::FALSE_PAYMENT, Some(a), &reason, time)?;
            "falsePayment"
        } else {
            next
        }
    } else {
        return Err(conflict(
            "Only a disputed order or an open late-payment case can be resolved",
        ));
    };
    updated(c, id, event, Some(a), &reason, time)
}
pub(super) fn expire_orders(c: &Connection, time: &str) -> Result<(), AppError> {
    let ids=c.prepare("SELECT id FROM market_voucher_orders o WHERE state='awaiting_payment' AND julianday(deadline)<julianday(?1)-2.0/1440 AND NOT EXISTS(SELECT 1 FROM market_finance_reconciliation_cases f WHERE f.status='open' AND f.code='voucher_order_mismatch' AND f.object_id=o.id) ORDER BY deadline LIMIT 100").storage()?.query_map(params![time],|r|r.get::<_,String>(0)).storage()?.collect::<crate::db::Result<Vec<_>>>().storage()?;
    for id in ids {
        if audit::order_broken(c, &id)? {
            crate::market_reconcile::case_tx(
                c,
                "voucher_order_mismatch",
                "voucher_order",
                &id,
                time,
            )?;
            continue;
        }
        // Checked just above; a broken order opened a case instead.
        let o = order(c, &id)?;
        finish(c, &o, "expired", Closer::Expiry, time)?;
        strike(c, &o, trust::UNPAID_STRIKE, None, "", time)?;
        updated(c, &id, "expired", None, "", time)?;
    }
    // Skip already reminded orders before the batch limit, but always escalate overdue ones.
    let paid = c.prepare(
        "SELECT id, julianday(paid_at)<=julianday(?1) AS overdue
         FROM market_voucher_orders o
         WHERE state='paid' AND julianday(paid_at)<=julianday(?2)
           AND (overdue OR NOT EXISTS(SELECT 1 FROM market_notification_outbox WHERE dedupe_key=?3||o.id))
         ORDER BY overdue DESC, paid_at LIMIT 100",
    ).storage()?.query_map(
        params![after(time, -ESCALATION_MINUTES)?, after(time, -20 * 60)?, REMINDER_KEY],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
    ).storage()?.collect::<crate::db::Result<Vec<_>>>().storage()?;
    for (id, overdue) in paid {
        if !overdue {
            notice(c, &order(c, &id)?, "reminder", None, time)?;
            continue;
        }
        // A missing seller cannot release cards or forfeit the buyer's claim.
        c.execute("UPDATE market_voucher_orders SET state='disputed',version=version+1 WHERE id=?1 AND state='paid'",params![id]).storage()?;
        updated(c, &id, "escalated", None, "", time)?;
    }
    Ok(())
}
