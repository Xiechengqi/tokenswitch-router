use super::*;
use crate::market_notifications::enqueue_user_notification_tx;

pub(crate) const ESCALATION_MINUTES: i64 = 24 * 60;
pub(super) const REVERSAL_DAYS: i64 = 365;
const REMINDER_MINUTES: i64 = 20 * 60;
const OVERDUE_KEY: &str = "voucher:overdue:";
const REMINDER_KEY: &str = "voucher:reminder:";
const PAYMENT_REMINDER_KEY: &str = "voucher:paymentReminder:";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Operation {
    Paid,
    Cancel,
    Withdraw,
    Deliver,
    Dispute,
    Note,
    Appeal,
    Late,
    Reversed,
    ReversalSettled,
}
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Decision {
    Deliver,
    Return,
    FalsePayment,
    CloseLate,
    ClearRestriction,
    Uphold,
    ReversalConfirmed,
    ReversalDismissed,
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
    delivered_at: Option<String>,
    reversal: Option<String>,
    deadline: String,
    created_at: String,
    late: Option<String>,
}
fn order(c: &Connection, id: &str) -> Result<Order, AppError> {
    c.query_row(
        &format!(
            "SELECT id,buyer,seller,state,version,quantity,deadline,late_state,created_at,
                face_minor,price_minor*quantity,currency,paid_at,delivered_at,
                CASE WHEN state='delivered' THEN {} END
         FROM market_voucher_orders WHERE id=?1",
            open_reversal_sql("?1")
        ),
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
                delivered_at: r.get(13)?,
                reversal: r.get(14)?,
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
    credited: i64,
    time: &str,
) -> Result<(), AppError> {
    let action = match event {
        "askedBuyer" | "askedSeller" | "askedBoth" => "asked",
        _ => event,
    };
    let mut payload = json!({
        "orderId":o.id, "action":action, "status":o.state, "version":o.version,
        "faceMinor":o.face_minor, "quantity":o.quantity, "payMinor":o.pay_minor, "currency":o.currency,
    });
    match event {
        "ordered" => payload["dueAt"] = json!(o.deadline),
        "disputed" | "reversed" => {
            let role = if actor == Some(&o.buyer) {
                "seller"
            } else {
                "buyer"
            };
            payload["dueAt"] = json!(dispute::due_at(role, o.paid_at.as_deref(), time)?);
        }
        "paymentReminder" => {
            payload["dueAt"] = json!(o.deadline);
            payload["minutes"] = json!(payment_minutes_left(&o.deadline, time)?);
        }
        "paid" | "reopened" | "overdue" | "reminder" => {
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
    let send = |user: &str, role: &str| {
        let mut payload = payload.clone();
        if role == "buyer" && credited > 0 {
            payload["creditedMinor"] = json!(credited);
        }
        payload["role"] = json!(role);
        let key = match (event, role) {
            ("overdue", _) => format!("{OVERDUE_KEY}{}:{role}", o.id),
            ("reminder", _) => format!("{REMINDER_KEY}{}", o.id),
            ("paymentReminder", _) => format!("{PAYMENT_REMINDER_KEY}{}", o.id),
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
            payload,
            time,
        )
    };
    for (user, role) in [(&o.buyer, "buyer"), (&o.seller, "seller")] {
        let skip = match event {
            "paymentReminder" | "askedBuyer" | "upheld" | "reversed" => role != "buyer",
            "askedSeller" => role != "seller",
            "appealed" => true,
            "ordered" | "paid" | "reopened" | "cancelled" | "withdrawn" | "late" | "reminder" => {
                role == "buyer"
            }
            "disputed" | "note" => actor == Some(user),
            _ => false,
        };
        if !skip {
            send(user, role)?;
        }
    }
    let opened = matches!(
        event,
        "disputed" | "late" | "escalated" | "appealed" | "reversed"
    );
    if opened {
        for user in trust::independent_handlers_tx(c, &o.buyer, &o.seller)? {
            send(&user, "handler")?;
        }
    }
    let closes_case=matches!(event,"reversalSettled"|"reversalConfirmed"|"reversalDismissed") ||
        matches!(event,"delivered"|"returned"|"falsePayment"|"lateClosed") &&
        c.query_row("SELECT EXISTS(SELECT 1 FROM market_voucher_events WHERE object_kind='order' AND object_id=?1 AND action IN('disputed','escalated','late'))",params![o.id],|r|r.get::<_,bool>(0)).storage()?;
    let closes_appeal = matches!(event, "upheld" | "clearRestriction")
        && c.query_row(
            "SELECT action='appealed' FROM market_voucher_events WHERE object_kind='order'
         AND object_id=?1 ORDER BY id DESC LIMIT 1 OFFSET 1",
            params![o.id],
            |r| r.get::<_, bool>(0),
        )
        .optional()
        .storage()?
        .unwrap_or(false);
    if opened || closes_case || closes_appeal {
        case_signal(c, o, event, time, !opened)?;
    }
    Ok(())
}

fn case_signal(
    c: &Connection,
    o: &Order,
    event: &str,
    time: &str,
    resolved: bool,
) -> Result<(), AppError> {
    crate::market_notifications::owner_signal_tx(
        c,
        "voucher_dispute",
        "voucher_order",
        &o.id,
        json!({"orderId":o.id,"action":event,"faceMinor":o.face_minor,"quantity":o.quantity,
            "payMinor":o.pay_minor,"currency":o.currency}),
        time,
        resolved,
    )
}
fn order_cards(c: &Connection, id: &str) -> Result<Vec<String>, AppError> {
    c.prepare("SELECT card_id FROM market_voucher_order_items WHERE order_id=?1")
        .storage()?
        .query_map(params![id], |r| r.get(0))
        .storage()?
        .collect::<crate::db::Result<Vec<_>>>()
        .storage()
}

// The delivery event must already exist for the card custody audit. Keep it
// outside the savepoint so any failed credit leaves the entire order held.
fn deposit_on_delivery(c: &Connection, o: &Order, time: &str) -> Result<i64, AppError> {
    if let Err(error) = c.execute_batch("SAVEPOINT voucher_deposit") {
        tracing::warn!(order_id = %o.id, %error, "Voucher deposit unavailable");
        return Ok(0);
    }
    let result = (|| {
        let Some(proof) = deposit_proof(c, &o.id)? else {
            return Ok(0);
        };
        let ids = order_cards(c, &o.id)?;
        changed(ids.len(), o.quantity)?;
        cards::redeem_held(c, &o.buyer, &proof, &ids, time)
    })()
    .and_then(|amount| {
        c.execute_batch("RELEASE voucher_deposit").storage()?;
        Ok(amount)
    });
    match result {
        Ok(amount) => Ok(amount),
        Err(error) => {
            tracing::warn!(order_id = %o.id, %error, "Voucher deposit failed");
            c.execute_batch("ROLLBACK TO voucher_deposit; RELEASE voucher_deposit")
                .storage()?;
            Ok(0)
        }
    }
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
    let o = order(c, id)?;
    let credited = if event == "delivered" {
        deposit_on_delivery(c, &o, time)?
    } else {
        0
    };
    notice(c, &o, event, a.map(|a| a.user_id.as_str()), credited, time)?;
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
    deposit: bool,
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
    lock_cards(c, &oid, quantity as usize)?;
    if deposit {
        record(c, "order", &oid, "depositOnDelivery", Some(a), "", time)?;
    }
    updated(c, &oid, "ordered", Some(a), "", time)
}

fn lock_cards(c: &Connection, oid: &str, quantity: usize) -> Result<(), AppError> {
    changed(c.execute("INSERT INTO market_voucher_order_items(order_id,card_id)
        SELECT o.id,v.id FROM market_voucher_orders o JOIN market_voucher_cards v ON v.listing_id=o.listing_id
        WHERE o.id=?1 AND v.holder=o.seller AND v.face_minor=o.face_minor AND v.state='listed' AND v.frozen=0
        ORDER BY v.id LIMIT ?2",params![oid,quantity as i64]).storage()?,quantity)?;
    changed(c.execute("UPDATE market_voucher_cards SET state='locked',order_id=?1,version=version+1 WHERE id IN(SELECT card_id FROM market_voucher_order_items WHERE order_id=?1) AND state='listed' AND frozen=0",params![oid]).storage()?,quantity)
}

enum Reopen {
    Ready(String),
    Short(usize),
    Blocked(&'static str),
}

impl Reopen {
    fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Ready(_) => None,
            Self::Short(_) => Some("stock"),
            Self::Blocked(reason) => Some(reason),
        }
    }
}

/// Only self-service needs dispute coverage and the buyer checks. A seller
/// delivering against a late report still needs stock and wallet capacity.
fn reopen_plan(
    c: &Connection,
    o: &Order,
    auto: Option<&trust::Resolvers<'_>>,
    time: &str,
) -> Result<Reopen, AppError> {
    if let Some(resolvers) = auto {
        if o.state == "cancelled" {
            return Ok(Reopen::Blocked("cancelled"));
        }
        if parse_time(time)? > parse_time(&o.deadline)? + Duration::hours(24) {
            return Ok(Reopen::Blocked("tooLate"));
        }
        if trust::false_payment_tx(c, &o.buyer)?.is_some() {
            return Ok(Reopen::Blocked("falsePayment"));
        }
        if c.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_voucher_orders WHERE buyer=?1
            AND reopened_from IS NOT NULL AND state IN('paid','disputed'))",
            params![o.buyer],
            |r| r.get::<_, bool>(0),
        )
        .storage()?
        {
            return Ok(Reopen::Blocked("openRecovery"));
        }
        if !trust::has_independent_resolver_tx(c, resolvers, &o.buyer, &o.seller)? {
            return Ok(Reopen::Blocked("noResolver"));
        }
    }

    // Prefer the original tier if it fits. Otherwise use the largest tier,
    // so a shortfall is the number to add to one listing, never a sum.
    let (listing, available): (String,i64) = c.query_row(
        "SELECT l.id,count(*) AS stock FROM market_voucher_listings l
         JOIN market_voucher_cards v ON v.listing_id=l.id AND v.holder=l.seller AND v.face_minor=l.face_minor
         WHERE l.seller=?1 AND l.face_minor=?2 AND l.active=1 AND v.state='listed' AND v.frozen=0
         GROUP BY l.id ORDER BY (count(*)>=?3 AND l.id=(SELECT listing_id FROM market_voucher_orders WHERE id=?4)) DESC,
            stock DESC,l.id LIMIT 1",
        params![o.seller,o.face_minor,o.quantity as i64,o.id],|r| Ok((r.get(0)?,r.get(1)?))
    ).optional().storage()?.unwrap_or_default();
    if (available as usize) < o.quantity {
        return Ok(Reopen::Short(o.quantity - available as usize));
    }
    if let Err(e) = safe(c, &o.seller).and_then(|_| safe(c, &o.buyer)) {
        if crate::market_reconcile::is_finance_hold(&e) {
            return Ok(Reopen::Blocked("financeHold"));
        }
        return Err(e);
    }
    let wallet = crate::market_wallet_policy::policy_tx(c)?;
    if !wallet.transfers_enabled || wallet.transfers_paused {
        return Ok(Reopen::Blocked("paused"));
    }
    let minor = o.face_minor * o.quantity as i64;
    if !outflow_fits(
        &wallet,
        minor,
        outflow_remaining(c, &wallet, &o.seller, time)?,
    )? {
        return Ok(Reopen::Blocked("sellerOutflow"));
    }
    if units_from_minor(minor)?
        > crate::market_risk::incoming_remaining_tx(c, &o.buyer, time, true)?
    {
        return Ok(Reopen::Blocked("buyerIncoming"));
    }
    Ok(Reopen::Ready(listing))
}

pub(super) fn reopen_preview(
    c: &Connection,
    id: &str,
    resolvers: &trust::Resolvers<'_>,
    time: &str,
    detail: &mut Value,
) -> Result<(), AppError> {
    let auto =
        detail["role"] == "buyer" && detail["state"] == "expired" && detail["lateState"].is_null();
    let seller = detail["role"] == "seller" && detail["lateState"] == "open";
    if auto || seller {
        let plan = reopen_plan(c, &order(c, id)?, auto.then_some(resolvers), time)?;
        detail["reopenReason"] = json!(plan.reason());
        if seller {
            detail["missingCards"] = json!(if let Reopen::Short(n) = plan { n } else { 0 });
        }
    }
    Ok(())
}

pub(super) fn deposit_proof(c: &Connection, id: &str) -> Result<Option<String>, AppError> {
    c.query_row(
        "SELECT e.proof_id FROM market_voucher_events e
         JOIN market_voucher_orders o ON o.id=e.object_id AND o.buyer=e.actor
         JOIN market_financial_request_proofs p ON p.id=e.proof_id AND p.user_id=o.buyer
         WHERE e.object_kind='order' AND e.object_id=?1 AND e.action='depositOnDelivery'",
        params![id],
        |r| r.get(0),
    )
    .optional()
    .storage()
}

/// Reserve fresh cards without changing the original payment or its sealed
/// inventory. Both paths run inside the same immediate transaction as act.
fn reopen(
    c: &Connection,
    o: &Order,
    a: &AuthSession,
    listing: &str,
    note: &str,
    time: &str,
) -> Result<Value, AppError> {
    let deliver = a.user_id == o.seller;
    let (proof, evidence): (String, String) = if deliver {
        c.query_row(
            "SELECT proof_id,note FROM market_voucher_events WHERE object_kind='order'
            AND object_id=?1 AND action='late' AND actor=?2 ORDER BY id DESC LIMIT 1",
            params![o.id, o.buyer],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .storage()?
        .ok_or_else(missing)?
    } else {
        (
            a.financial_proof_id.clone().ok_or_else(missing)?,
            note.to_owned(),
        )
    };
    let oid = id();
    changed(c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,
        face_minor,quantity,price_minor,currency,method,instructions,qr,state,created_at,paid_at,
        deadline,created_ip,multiplier_bps,fx_rate_micros,reopened_from)
        SELECT ?1,l.id,l.version,o.seller,o.buyer,o.face_minor,o.quantity,o.price_minor,o.currency,
        o.method,o.instructions,o.qr,'paid',?2,?2,o.deadline,o.created_ip,o.multiplier_bps,o.fx_rate_micros,o.id
        FROM market_voucher_orders o JOIN market_voucher_listings l ON l.id=?3
        WHERE o.id=?4 AND NOT EXISTS(SELECT 1 FROM market_voucher_orders WHERE reopened_from=o.id)",
        params![oid,time,listing,o.id]).storage()?,1)?;
    lock_cards(c, &oid, o.quantity)?;
    let deposit = deposit_proof(c, &o.id)?.map(|_| ("depositOnDelivery", ""));
    for (action, text) in deposit
        .into_iter()
        .chain([("ordered", ""), ("paid", evidence.as_str())])
    {
        changed(c.execute("INSERT INTO market_voucher_events(object_kind,object_id,action,actor,proof_id,note,created_at)
            SELECT 'order',?1,?2,user_id,id,?3,?4 FROM market_financial_request_proofs WHERE id=?5 AND user_id=?6",
            params![oid,action,text,time,proof,o.buyer]).storage()?,1)?;
    }
    changed(c.execute("UPDATE market_voucher_orders SET late_state='closed',version=version+1 WHERE id=?1 AND version=?2",
        params![o.id,o.version]).storage()?,1)?;
    record(c, "order", &o.id, "reopened", Some(a), "", time)?;
    let new = order(c, &oid)?;
    if deliver {
        finish(c, &new, "delivered", Closer::Party, time)?;
        case_signal(c, o, "reopened", time, true)?;
        return updated(c, &oid, "delivered", Some(a), "", time);
    }
    notice(c, &new, "reopened", Some(&o.buyer), 0, time)?;
    Ok(json!({"id":oid}))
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
        for id in order_cards(c, &o.id)? {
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
    // A withdrawal closes as cancelled. Its signed paid event stays in history.
    changed(
        c.execute(
            "UPDATE market_voucher_orders SET state=?2,version=version+1,
        paid_at=CASE WHEN ?2!='cancelled' THEN paid_at END,
        delivered_at=CASE WHEN ?2='delivered' THEN ?3 END WHERE id=?1 AND version=?4",
            params![o.id, next, time, o.version],
        )
        .storage()?,
        1,
    )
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
    let text = if matches!(
        op,
        Operation::Note
            | Operation::Dispute
            | Operation::Late
            | Operation::Appeal
            | Operation::Reversed
    ) || (op == Operation::Paid
        && matches!(o.state.as_str(), "expired" | "cancelled"))
    {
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
        Operation::Cancel | Operation::Withdraw
            if buyer
                && matches!(
                    (op, o.state.as_str()),
                    (Operation::Cancel, "awaiting_payment") | (Operation::Withdraw, "paid")
                ) =>
        {
            // A cancelled recovery already restores the original unpaid strike.
            let withdraw = op == Operation::Withdraw;
            let charge = parse_time(time)?
                > parse_time(&o.created_at)? + Duration::minutes(trust::FREE_CANCEL_MINUTES)
                && if withdraw {
                    c.query_row(
                        &format!("SELECT reopened_from IS NULL AND NOT ({}) FROM market_voucher_orders o WHERE id=?1", check_expired_sql("?2")),
                        params![id,time], |r| r.get::<_,bool>(0)
                    ).storage()?
                } else {
                    trust::has_independent_resolver_tx(c, resolvers, &o.buyer, &o.seller)?
                };
            finish(c, &o, "cancelled", Closer::Party, time)?;
            if charge {
                risk(c, &o, trust::UNPAID_STRIKE, id, None, "", time)?;
            }
            if withdraw { "withdrawn" } else { "cancelled" }
        }
        Operation::Deliver if !buyer && matches!(o.state.as_str(), "paid" | "disputed") => {
            finish(c, &o, "delivered", Closer::Party, time)?;
            "delivered"
        }
        Operation::Deliver if !buyer && o.late.as_deref() == Some("open") => {
            return match reopen_plan(c, &o, None, time)? {
                Reopen::Ready(listing) => reopen(c, &o, a, &listing, "", time),
                Reopen::Short(n) => Err(AppError::coded_conflict(
                    "VOUCHER_REOPEN_STOCK",
                    format!(
                        "List {n} more ${} vouchers before delivering",
                        o.face_minor / 100
                    ),
                    json!({"missingCards":n,"faceMinor":o.face_minor}),
                )),
                Reopen::Blocked(reason) => Err(AppError::coded_conflict(
                    "VOUCHER_REOPEN_BLOCKED",
                    "Wallet restrictions prevent delivery",
                    json!({"reason":reason}),
                )),
            };
        }
        Operation::Dispute if o.state == "paid" => {
            c.execute(
                "UPDATE market_voucher_orders SET state='disputed',version=version+1 WHERE id=?1",
                params![id],
            )
            .storage()?;
            "disputed"
        }
        Operation::Paid | Operation::Late
            if buyer && matches!(o.state.as_str(), "expired" | "cancelled") && o.late.is_none() =>
        {
            let reason = if op == Operation::Paid {
                match reopen_plan(c, &o, Some(resolvers), time)? {
                    Reopen::Ready(listing) => return reopen(c, &o, a, &listing, &text, time),
                    blocked => blocked.reason(),
                }
            } else {
                None
            };
            c.execute(
                "UPDATE market_voucher_orders SET late_state='open',version=version+1 WHERE id=?1",
                params![id],
            )
            .storage()?;
            let mut receipt = updated(c, id, "late", Some(a), &text, time)?;
            if let Some(reason) = reason {
                receipt["reopenReason"] = json!(reason);
            }
            return Ok(receipt);
        }
        Operation::Reversed if !buyer && o.state == "delivered" => {
            let delivered = parse_time(o.delivered_at.as_deref().ok_or_else(missing)?)?;
            let now = parse_time(time)?;
            if now < delivered || now >= delivered + Duration::days(REVERSAL_DAYS) {
                return Err(AppError::coded_conflict(
                    "VOUCHER_REVERSAL_WINDOW",
                    "Report a payment reversal within 365 days of delivery",
                    json!({}),
                ));
            }
            risk(c, &o, PAYMENT_REVERSED, id, Some(a), &text, time)?;
            bump(c, &o)?;
            "reversed"
        }
        Operation::ReversalSettled if !buyer && o.reversal.is_some() => {
            close_reversal(c, &o, a, "", time)?;
            "reversalSettled"
        }
        Operation::Appeal
            if buyer
                && restriction(c, id)?.is_some()
                && dispute::summary(c, id, time)?.is_some_and(|case| case.can_appeal()) =>
        {
            bump(c, &o)?;
            "appealed"
        }
        Operation::Note if o.state == "paid" || o.open_case() => {
            bump(c, &o)?;
            if o.open_case() {
                notify_answer(c, &o, resolvers, time)?;
            }
            "note"
        }
        _ => return Err(conflict("This action is unavailable for the current order")),
    };
    updated(c, id, event, Some(a), &text, time)
}
impl Order {
    fn open_case(&self) -> bool {
        self.state == "disputed" || self.late.as_deref() == Some("open") || self.reversal.is_some()
    }
}
fn bump(c: &Connection, o: &Order) -> Result<(), AppError> {
    changed(
        c.execute(
            "UPDATE market_voucher_orders SET version=version+1 WHERE id=?1 AND version=?2",
            params![o.id, o.version],
        )
        .storage()?,
        1,
    )
}

/// Check the current case's last asker so an owner without a delegated
/// grant can still get the bell notification.
fn notify_answer(
    c: &Connection,
    o: &Order,
    resolvers: &trust::Resolvers<'_>,
    time: &str,
) -> Result<(), AppError> {
    let user: Option<String> = c.query_row(
        &format!("SELECT u.id FROM users u WHERE u.id=(SELECT actor FROM market_voucher_events
           WHERE object_kind='order' AND object_id=?1 AND action IN ('askedBuyer','askedSeller','askedBoth')
           AND id>({})
           ORDER BY id DESC LIMIT 1)
         AND u.id NOT IN (?2,?3) AND u.status='active' AND u.email_verified_at IS NOT NULL
         AND u.email_normalized IN (SELECT value FROM json_each(?4))
         AND (u.email_normalized=?5 OR EXISTS(SELECT 1 FROM market_voucher_dispute_handlers h WHERE h.user_id=u.id AND h.enabled=1))", dispute::OPENING),
        params![o.id,o.buyer,o.seller,resolvers.admins_json,resolvers.owner], |r| r.get(0)
    ).optional().storage()?;
    if let Some(user) = user {
        let version = o.version + 1;
        enqueue_user_notification_tx(
            c,
            "buyer",
            &user,
            "voucher_order_updated",
            "voucher_order",
            &o.id,
            &format!("voucher:{}:{version}:handler:{user}", o.id),
            json!({"orderId":o.id,"action":"note","role":"handler","version":version,"status":o.state}),
            time,
        )?;
    }
    Ok(())
}
fn risk(
    c: &Connection,
    o: &Order,
    kind: &str,
    object: &str,
    actor: Option<&AuthSession>,
    reason: &str,
    time: &str,
) -> Result<(), AppError> {
    let details = json!({"actor":actor.map(|a|&a.user_id),"orderId":o.id,
        "proofId":actor.and_then(|a|a.financial_proof_id.as_ref()),"evidence":reason});
    let inserted = c.execute("INSERT INTO market_financial_risk_events(id,kind,subject_id,object_id,details_json,created_at)
        VALUES(?1,?2,?3,?4,?5,?6)",params![id(),kind,o.buyer,object,details.to_string(),time]);
    if inserted.is_err() && kind == PAYMENT_REVERSED && c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_financial_risk_events WHERE kind=?1 AND subject_id=?2 AND object_id=?3)",
        params![kind,o.buyer,object], |r| r.get::<_,bool>(0)).storage()? {
        return Err(AppError::coded_conflict("VOUCHER_REVERSAL_REPORTED",
            "A payment reversal was already reported for this order", json!({})));
    }
    changed(inserted.storage()?, 1)
}

fn close_reversal(
    c: &Connection,
    o: &Order,
    a: &AuthSession,
    reason: &str,
    time: &str,
) -> Result<(), AppError> {
    let report = o.reversal.as_deref().ok_or_else(missing)?;
    risk(c, o, trust::REVERSAL_CLOSED, report, Some(a), reason, time)?;
    bump(c, o)
}
pub(super) fn restriction(c: &Connection, order: &str) -> Result<Option<String>, AppError> {
    c.query_row(
        &format!(
            "SELECT {} FROM market_voucher_orders o WHERE o.id=?1",
            restriction_sql()
        ),
        params![order],
        |r| r.get(0),
    )
    .storage()
}
fn independent_order(
    c: &Connection,
    a: &AuthSession,
    id: &str,
    version: i64,
) -> Result<Order, AppError> {
    let o = order(c, id)?;
    if o.buyer == a.user_id || o.seller == a.user_id {
        return Err(AppError::Forbidden(
            "An independent dispute handler is required".into(),
        ));
    }
    if o.version != version {
        return Err(conflict("Order changed; review the evidence"));
    }
    Ok(o)
}

pub(super) fn ask(
    c: &Connection,
    a: &AuthSession,
    id: &str,
    version: i64,
    target: dispute::Target,
    question: &str,
    time: &str,
) -> Result<Value, AppError> {
    let o = independent_order(c, a, id, version)?;
    if !o.open_case() {
        return Err(conflict("This action is unavailable for the current order"));
    }
    let question = bounded(question, 800)?;
    if dispute::question_count(c, id)? >= 10 {
        return Err(AppError::coded_conflict(
            "VOUCHER_QUESTION_LIMIT",
            "This order already has 10 questions",
            json!({}),
        ));
    }
    bump(c, &o)?;
    updated(c, id, target.event(), Some(a), &question, time)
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
    let o = independent_order(c, a, id, version)?;
    let reason = bounded(reason, 800)?;
    let event = if decision == Decision::CloseLate && o.late.as_deref() == Some("open") {
        c.execute(
            "UPDATE market_voucher_orders SET late_state='closed',version=version+1 WHERE id=?1",
            params![id],
        )
        .storage()?;
        "lateClosed"
    } else if matches!(
        decision,
        Decision::ReversalConfirmed | Decision::ReversalDismissed
    ) {
        if o.reversal.is_none() {
            return Err(conflict("This action is unavailable for the current order"));
        }
        let confirmed = decision == Decision::ReversalConfirmed;
        if confirmed {
            dispute::summary(c, id, time)?
                .ok_or_else(missing)?
                .check_decision(decision)?;
            risk(c, &o, FALSE_PAYMENT, id, Some(a), &reason, time)?;
        }
        close_reversal(c, &o, a, &reason, time)?;
        if confirmed {
            "reversalConfirmed"
        } else {
            "reversalDismissed"
        }
    } else if decision == Decision::ClearRestriction {
        let original = restriction(c, id)?
            .ok_or_else(|| conflict("There is no active restriction for this order"))?;
        risk(
            c,
            &o,
            trust::FALSE_PAYMENT_CLEARED,
            &original,
            Some(a),
            &reason,
            time,
        )?;
        bump(c, &o)?;
        "clearRestriction"
    } else if decision == Decision::Uphold
        && restriction(c, id)?.is_some()
        && dispute::summary(c, id, time)?.is_some_and(|case| case.pending())
    {
        bump(c, &o)?;
        "upheld"
    } else if o.state == "disputed"
        && matches!(
            decision,
            Decision::Deliver | Decision::Return | Decision::FalsePayment
        )
    {
        dispute::summary(c, id, time)?
            .ok_or_else(missing)?
            .check_decision(decision)?;
        let next = if decision == Decision::Deliver {
            "delivered"
        } else {
            "returned"
        };
        finish(c, &o, next, Closer::Handler, time)?;
        if decision == Decision::FalsePayment {
            risk(c, &o, FALSE_PAYMENT, id, Some(a), &reason, time)?;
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
    // Use the original payment window, even if the owner has changed it.
    let due = c
        .prepare(
            "SELECT id FROM market_voucher_orders o WHERE state='awaiting_payment'
         AND julianday(deadline)>julianday(?1)
         AND round((julianday(deadline)-julianday(created_at))*1440)>=15
         AND round((julianday(deadline)-julianday(?1))*86400000)*3
             <=round((julianday(deadline)-julianday(created_at))*86400000)
         AND NOT EXISTS(SELECT 1 FROM market_notification_outbox WHERE dedupe_key=?2||o.id)
         ORDER BY deadline LIMIT 100",
        )
        .storage()?
        .query_map(params![time, PAYMENT_REMINDER_KEY], |r| {
            r.get::<_, String>(0)
        })
        .storage()?
        .collect::<crate::db::Result<Vec<_>>>()
        .storage()?;
    for id in due {
        notice(c, &order(c, &id)?, "paymentReminder", None, 0, time)?;
    }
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
        risk(c, &o, trust::UNPAID_STRIKE, &o.id, None, "", time)?;
        updated(c, &id, "expired", None, "", time)?;
    }
    // The two recipients have independent durable keys. Never backfill this
    // notice once the existing seller reminder is due.
    let reminder_cutoff = after(time, -REMINDER_MINUTES)?;
    let overdue = c.prepare(&format!(
        "SELECT o.id FROM market_voucher_orders o INDEXED BY market_voucher_orders_due
         WHERE o.state='paid' AND {} AND julianday(o.paid_at)>julianday(?2)
           AND (NOT EXISTS(SELECT 1 FROM market_notification_outbox WHERE dedupe_key=?3||o.id||':buyer')
             OR NOT EXISTS(SELECT 1 FROM market_notification_outbox WHERE dedupe_key=?3||o.id||':seller'))
         ORDER BY o.paid_at LIMIT 100",check_expired_sql("?1")
    )).storage()?.query_map(params![time,reminder_cutoff,OVERDUE_KEY],|r|r.get::<_,String>(0))
        .storage()?.collect::<crate::db::Result<Vec<_>>>().storage()?;
    for id in overdue {
        notice(c, &order(c, &id)?, "overdue", None, 0, time)?;
    }
    // Skip already reminded orders before the batch limit, but always escalate overdue ones.
    let paid = c.prepare(
        "SELECT id, julianday(paid_at)<=julianday(?1) AS overdue
         FROM market_voucher_orders o
         WHERE state='paid' AND julianday(paid_at)<=julianday(?2)
           AND (overdue OR NOT EXISTS(SELECT 1 FROM market_notification_outbox WHERE dedupe_key=?3||o.id))
         ORDER BY overdue DESC, paid_at LIMIT 100",
    ).storage()?.query_map(
        params![after(time, -ESCALATION_MINUTES)?, reminder_cutoff, REMINDER_KEY],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
    ).storage()?.collect::<crate::db::Result<Vec<_>>>().storage()?;
    for (id, overdue) in paid {
        if !overdue {
            notice(c, &order(c, &id)?, "reminder", None, 0, time)?;
            continue;
        }
        // A missing seller cannot release cards or forfeit the buyer's claim.
        c.execute("UPDATE market_voucher_orders SET state='disputed',version=version+1 WHERE id=?1 AND state='paid'",params![id]).storage()?;
        updated(c, &id, "escalated", None, "", time)?;
    }
    Ok(())
}
