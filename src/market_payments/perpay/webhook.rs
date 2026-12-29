use super::*;
use hmac::Mac;
use std::sync::atomic::{AtomicU64, Ordering};

static REJECTED: AtomicU64 = AtomicU64::new(0);
pub(super) fn rejected() -> u64 {
    REJECTED.load(Ordering::Relaxed)
}

fn denied() -> AppError {
    AppError::Unauthorized("invalid PerPay notification".into())
}
fn field<'a>(h: &'a HeaderMap, key: &str) -> Result<&'a str, AppError> {
    let mut values = h.get_all(key).iter();
    let v = values
        .next()
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty() && v.len() <= 128)
        .ok_or_else(denied)?;
    if values.next().is_some() {
        return Err(denied());
    }
    Ok(v)
}
pub(super) struct Signed<'a> {
    pub delivery: &'a str,
    pub event: &'a str,
    pub digest: String,
}
pub(super) fn verify<'a>(
    h: &'a HeaderMap,
    body: &[u8],
    key_id: &str,
    secret: &str,
    ms: i64,
) -> Result<Signed<'a>, AppError> {
    let ts = field(h, "x-perpay-webhook-timestamp")?;
    let delivery = field(h, "x-perpay-webhook-delivery-id")?;
    let event = field(h, "x-perpay-webhook-event-id")?;
    let attempt = field(h, "x-perpay-webhook-attempt")?;
    let sig = field(h, "x-perpay-webhook-signature")?
        .strip_prefix("v1=")
        .ok_or_else(denied)?;
    if field(h, "x-perpay-webhook-version")? != "1"
        || field(h, "x-perpay-webhook-key-id")? != key_id
        || ts.parse::<i64>().map_err(|_| denied())?.abs_diff(ms) > 300_000
        || attempt.parse::<u32>().unwrap_or(0) == 0
        || Uuid::parse_str(delivery).is_err()
        || Uuid::parse_str(event).is_err()
        || sig.len() != 64
        || sig.bytes().any(|b| b.is_ascii_uppercase())
    {
        return Err(denied());
    }
    let digest = sha(body);
    let canonical =
        format!("perpay:webhook:v1\n{key_id}\n{ts}\n{delivery}\n{event}\n{attempt}\n{digest}");
    client::mac(&client::secret(secret)?, &canonical)
        .verify_slice(&hex::decode(sig).map_err(|_| denied())?)
        .map_err(|_| denied())?;
    Ok(Signed {
        delivery,
        event,
        digest,
    })
}

#[derive(Deserialize)]
struct Event {
    schema: String,
    event_id: String,
    event_type: String,
    order_id: String,
    merchant_order_no: String,
    requested_amount_cents: i64,
    payable_amount_cents: i64,
    received_amount_cents: i64,
    currency: String,
    payment_status: String,
    payment_basis: String,
    refund_status: String,
    order_version: i64,
}
pub(super) fn record(
    c: &Connection,
    cl: &Client,
    signed: &Signed<'_>,
    body: &[u8],
    current: bool,
) -> Result<Value, AppError> {
    let envelope: Value = serde_json::from_slice(body).map_err(|_| denied())?;
    if envelope["event_id"] != signed.event {
        return Err(denied());
    }
    let ack = json!({"schema":"perpay:webhook-ack:v1","ack":true,"delivery_id":signed.delivery,"event_id":signed.event});
    if envelope["schema"] != "perpay:outbox-event:v2"
        || !matches!(
            envelope["event_type"].as_str(),
            Some("PAYMENT_CONFIRMED" | "PAYMENT_DISPUTED")
        )
    {
        c.execute("INSERT OR IGNORE INTO market_perpay_deliveries(channel_id,delivery_id,event_id,event_type,key_revision,merchant_order_no,gateway_id,order_version,digest,outcome,received_at)
            VALUES(?1,?2,?3,'unknown',?4,'','',0,?5,'ignored',?6)",params![cl.channel,signed.delivery,signed.event,cl.revision,signed.digest,now()]).map_err(db_error("save unknown PerPay delivery"))?;
        return Ok(ack);
    }
    let e: Event = serde_json::from_slice(body).map_err(|_| denied())?;
    if e.schema != "perpay:outbox-event:v2"
        || e.event_id != signed.event
        || e.order_version < 1
        || e.merchant_order_no.len() > 64
        || Uuid::parse_str(&e.order_id).is_err()
    {
        return Err(denied());
    }
    let id=c.query_row("SELECT id FROM market_topup_orders WHERE merchant_order_id=?1 AND channel_id=?2 AND merchant_fingerprint=?3",
        params![e.merchant_order_no,cl.channel,cl.merchant],|r|r.get::<_,String>(0)).optional().map_err(db_error("find PerPay notification order"))?;
    let previous:Option<(String,String,Option<String>)>=c.query_row("SELECT event_id,digest,order_id FROM market_perpay_deliveries
        WHERE channel_id=?1 AND (delivery_id=?2 OR event_id=?3) AND (event_id!=?3 OR digest!=?4) LIMIT 1",
        params![cl.channel,signed.delivery,e.event_id,signed.digest],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(db_error("read PerPay delivery"))?;
    let clash = previous.is_some();
    if let Some((_, _, Some(prior))) = previous
        && Some(&prior) != id.as_ref()
    {
        settle::hold(c, &load(c, &prior)?, "perpay_event_conflict")?;
        wake_tx(c, &prior)?;
    }
    let time = now();
    let mut outcome = if clash { "conflict" } else { "orphan" };
    if let Some(id) = &id {
        let o = load(c, id)?;
        let dispute = e.event_type == "PAYMENT_DISPUTED";
        let inconsistent:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM market_perpay_deliveries WHERE order_id=?1 AND outcome='accepted'
                AND (gateway_id!=?2 OR (order_version=?3 AND digest!=?4)))
            OR EXISTS(SELECT 1 FROM market_perpay_orders WHERE order_id=?1 AND verified_version=?3
                AND (payment_status IS NOT ?5 OR basis IS NOT ?6 OR received_fen IS NOT ?7))",
            params![id,e.order_id,e.order_version,signed.digest,e.payment_status,e.payment_basis,e.received_amount_cents],|r|r.get(0)).map_err(db_error("verify PerPay event facts"))?;
        if clash
            || inconsistent
            || o.gateway.as_ref().is_some_and(|g| g != &e.order_id)
            || e.currency != "CNY"
            || e.requested_amount_cents != o.fen
            || e.payable_amount_cents != o.fen
            || e.received_amount_cents <= 0
            || e.refund_status != "NONE"
            || !matches!(e.payment_basis.as_str(), "INFERRED" | "MANUAL")
            || (e.payment_basis == "INFERRED" && e.received_amount_cents != o.fen)
            || e.payment_status != if dispute { "DISPUTED" } else { "CONFIRMED" }
        {
            outcome = "conflict";
            settle::hold(c, &o, "perpay_event_conflict")?;
            if e.payable_amount_cents != o.fen {
                settle::pause(c, cl, "perpay_price_mismatch")?;
            }
            wake_tx(c, id)?;
        } else {
            let added=c.execute("INSERT OR IGNORE INTO market_topup_events(id,order_id,merchant_fingerprint,gateway_event_id,event_type,raw_body_sha256,status,created_at)
                VALUES(?1,?2,?3,?4,?5,?6,'pending',?7)",params![Uuid::new_v4().to_string(),id,cl.merchant,e.event_id,e.event_type,signed.digest,time]).map_err(db_error("persist PerPay event"))?;
            outcome = if added == 1 { "accepted" } else { "duplicate" };
            if added == 1 {
                // Bind only the assertion. An unbound order is looked up by the original merchant number.
                c.execute("UPDATE market_perpay_orders SET notified_version=MAX(notified_version,?2) WHERE order_id=?1",params![id,e.order_version]).map_err(db_error("advance PerPay notification version"))?;
                if dispute
                    && e.order_version > o.resolved
                    && !o.disputed
                    && !o.refunded
                    && (o.resolved == 0 || o.credited())
                {
                    settle::hold(c, &o, "perpay_disputed")?;
                }
                wake_tx(c, id)?;
            }
            if current {
                mark_channel_webhook_verified_tx(c, &cl.channel, cl.revision, &time)?;
            }
        }
    }
    c.execute("INSERT OR IGNORE INTO market_perpay_deliveries(channel_id,delivery_id,event_id,event_type,order_id,merchant_order_no,gateway_id,order_version,digest,outcome,received_at,key_revision,payment_basis,received_fen)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",params![cl.channel,signed.delivery,signed.event,e.event_type,id,e.merchant_order_no,e.order_id,e.order_version,signed.digest,outcome,time,cl.revision,e.payment_basis,e.received_amount_cents]).map_err(db_error("store PerPay delivery"))?;
    if matches!(outcome, "orphan" | "conflict") {
        enqueue_owner_signal_tx(
            c,
            "topup_reconcile_failing",
            "perpay_event",
            signed.event,
            json!({"summary":format!("PerPay {outcome} event {}",signed.event)}),
            &time,
        )?;
    }
    Ok(ack)
}
pub(super) async fn receive(
    State(state): State<ServerState>,
    Path(channel): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, AppError> {
    receive_verified(&state, &channel, &headers, &body)
        .await
        .inspect_err(|err| {
            if matches!(err, AppError::Unauthorized(_)) {
                REJECTED.fetch_add(1, Ordering::Relaxed);
            }
        })
}

async fn receive_verified(
    state: &ServerState,
    channel: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Json<Value>, AppError> {
    let key = field(headers, "x-perpay-webhook-key-id")?;
    if channel.len() > 80 || Uuid::parse_str(key).is_err() {
        return Err(denied());
    }
    let c = state.store.conn.lock().await;
    let mut cl = Client::current(&c, &state.market_payments, channel).map_err(|_| denied())?;
    let current = key == cl.key_id;
    if !current {
        let prev:i64=c.query_row("SELECT previous_webhook_revision FROM market_payment_channels WHERE id=?1 AND julianday(previous_webhook_valid_until)>julianday('now')",params![channel],|r|r.get(0)).map_err(|_|denied())?;
        cl = Client::load(&c, &state.market_payments, channel, prev).map_err(|_| denied())?;
    }
    let signed = verify(
        headers,
        body,
        &cl.key_id,
        cl.credentials.webhook_secret.as_ref().ok_or_else(denied)?,
        Utc::now().timestamp_millis(),
    )?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| unavailable())?;
    let ack = record(&tx, &cl, &signed, body, current).map_err(|err| match err {
        AppError::Unauthorized(_) => err,
        _ => unavailable(),
    })?;
    tx.commit().map_err(|_| unavailable())?;
    Ok(Json(ack))
}
