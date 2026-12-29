use super::*;
use std::sync::LazyLock;
static WAKE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

pub(super) struct Local {
    pub id: String,
    pub user: String,
    pub channel: String,
    pub number: String,
    pub gateway: Option<String>,
    pub merchant: String,
    pub minor: i64,
    pub fen: i64,
    pub body: String,
    pub status: String,
    pub stopped: bool,
    pub notified: i64,
    pub verified: i64,
    pub snapshot: Option<String>,
    pub review: Option<String>,
    pub resolved: i64,
    pub attempts: i64,
    pub created: String,
    pub expires: Option<String>,
    pub close_requested: bool,
    pub never_created: bool,
    pub disputed: bool,
    pub refund_seen: bool,
    pub refunded: bool,
    pub correction: Option<String>,
    pub rate_micros: i64,
    pub fee_bps: i64,
}
impl Local {
    pub fn target(&self) -> &str {
        self.correction.as_deref().unwrap_or(&self.id)
    }
    pub fn credited(&self) -> bool {
        self.status == "credited" || self.correction.is_some()
    }
}
pub(super) fn load(c: &Connection, id: &str) -> Result<Local, AppError> {
    c.query_row("SELECT t.user_id,t.channel_id,t.merchant_order_id,t.gateway_order_id,t.merchant_fingerprint,
        t.amount_minor,q.cny_fen,t.create_request_body,t.status,t.buyer_abandoned_at IS NOT NULL OR t.cancel_requested_at IS NOT NULL,
        p.notified_version,p.verified_version,p.snapshot_hash,p.review_reason,p.resolved_version,t.create_attempts,t.created_at,t.gateway_expires_at,t.cancel_requested_at IS NOT NULL, t.local_close_reason IS NOT NULL, p.payment_status IS 'DISPUTED',
        p.refund_status IS NOT NULL AND p.refund_status!='NONE',t.refunded_at IS NOT NULL,
        (SELECT id FROM market_topup_orders WHERE corrects_order_id=t.id),q.rate_micros,t.platform_fee_rate_bps
        FROM market_topup_orders t JOIN market_perpay_orders p ON p.order_id=t.id
        JOIN market_perpay_quotes q ON q.quote_id=t.quote_id JOIN market_payment_channels c ON c.id=t.channel_id AND c.gateway_kind='perpay'
        WHERE t.id=?1",
        params![id],
        |r| Ok(Local {
            id:id.into(), user:r.get(0)?, channel:r.get(1)?, number:r.get(2)?, gateway:r.get(3)?,
            merchant:r.get(4)?, minor:r.get(5)?, fen:r.get(6)?, body:r.get(7)?, status:r.get(8)?,
            stopped:r.get(9)?, notified:r.get(10)?, verified:r.get(11)?, snapshot:r.get(12)?,
            review:r.get(13)?, resolved:r.get(14)?, attempts:r.get(15)?, created:r.get(16)?,
            expires:r.get(17)?, close_requested:r.get(18)?, never_created:r.get(19)?, disputed:r.get(20)?,
            refund_seen:r.get(21)?, refunded:r.get(22)?, correction:r.get(23)?,rate_micros:r.get(24)?,fee_bps:r.get(25)?,
        })
    ).optional().map_err(db_error("load PerPay order"))?
      .ok_or_else(||AppError::NotFound("top-up not found".into()))
}

pub(super) fn bound(
    c: &Connection,
    runtime: &MarketPaymentsRuntime,
    id: &str,
) -> Result<(Local, Client), AppError> {
    let o = load(c, id)?;
    let cl = Client::current(c, runtime, &o.channel)?;
    if cl.merchant != o.merchant {
        return Err(conflict());
    }
    Ok((o, cl))
}
pub(in crate::market_payments) fn wake_tx(c: &Connection, id: &str) -> Result<(), AppError> {
    c.execute(
        "UPDATE market_perpay_orders SET next_check=?2 WHERE order_id=?1",
        params![id, Utc::now().timestamp()],
    )
    .map_err(db_error("queue PerPay lookup"))?;
    WAKE.notify_one();
    Ok(())
}
fn refusal(code: &str, retry: i64) -> AppError {
    let (code, message) = match code {
        "amount_slots_exhausted" => (
            "PERPAY_AMOUNT_BUSY",
            "This exact Alipay amount is busy. Wait or choose another amount or method.",
        ),
        "api_rate_limited" => (
            "PERPAY_RATE_LIMIT",
            "Too many payment requests. Try again later.",
        ),
        _ => ("PERPAY_UNAVAILABLE", "Alipay is temporarily unavailable."),
    };
    AppError::Coded {
        status: if code == "PERPAY_RATE_LIMIT" {
            StatusCode::TOO_MANY_REQUESTS
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        code,
        message: message.into(),
        details: json!({"retryAfterSeconds":retry}),
    }
}
pub(super) enum Prepared {
    Existing(TopupView),
    New(Local, Client),
}
pub(super) struct Intent<'a> {
    pub user: &'a str,
    pub owner: bool,
    pub ip: IpAddr,
    pub idem: &'a str,
    pub router_origin: &'a str,
    pub request: &'a CreateTopupRequest,
}
pub(super) fn prepare(
    c: &Connection,
    runtime: &MarketPaymentsRuntime,
    intent: Intent<'_>,
) -> Result<Prepared, AppError> {
    let Intent {
        user,
        owner,
        ip,
        idem,
        router_origin,
        request: input,
    } = intent;
    let q = quotes::read_quote_tx(c, user, &input.quote_id)?;
    let fx = q.perpay.as_ref().ok_or_else(quotes::stale_quote)?;
    if input.channel_id != q.channel_id
        || input.amount_minor != q.pay_minor
        || input.token_id.is_some()
    {
        return Err(quotes::stale_quote());
    }
    let fp = sha(json!([
        KIND,
        q.channel_id,
        q.channel_revision,
        q.channel_settings_version,
        q.policy_version,
        q.credit_minor,
        q.fee_minor,
        q.pay_minor,
        fx.cny_amount_fen,
        fx.rate_micros,
        fx.rate_source_timestamp
    ])
    .to_string());
    let original=c.query_row("SELECT id,request_fingerprint,create_last_error_code FROM market_topup_orders WHERE user_id=?1 AND (idempotency_key=?2 OR quote_id=?3) ORDER BY idempotency_key=?2 DESC LIMIT 1",params![user,idem,q.id],|r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?))).optional().map_err(db_error("replay PerPay request"))?;
    if let Some((id, f, code)) = original {
        if f != fp {
            return Err(conflict());
        }
        let view = read_topup(c, &id, user)?;
        if view.local_close_reason.is_some()
            && let Some(code) = code
        {
            let retry = c
                .query_row(
                    "SELECT COALESCE(retry_after,5) FROM market_perpay_orders WHERE order_id=?1",
                    params![id],
                    |r| r.get(0),
                )
                .map_err(db_error("read retry window"))?;
            return Err(refusal(&code, retry));
        }
        return Ok(Prepared::Existing(view));
    }
    let (mode, approved): (String, bool) = c
        .query_row(
            "SELECT mode,cutover_approved_at IS NOT NULL FROM market_finance_control WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(db_error("PerPay finance mode"))?;
    if !user_topup_allowed(&mode, owner, approved) {
        return Err(unavailable());
    }
    require_new_topups_open_tx(c)?;
    crate::market_reconcile::ensure_finance_scopes_safe_tx(
        c,
        &[crate::market_reconcile::FinanceScope::User(user)],
    )?;
    let settings = topup_channel_tx(c, &q.channel_id, owner)?;
    let at = Utc::now();
    let time = at.to_rfc3339();
    quotes::validate_current_tx(c, &q, &settings, &time)?;
    if !fx.fresh(at.timestamp()) || settings.order_mode != "cashier" {
        return Err(quotes::stale_quote());
    }
    if let Some((id, ..)) = active_matching_topup_tx(c, user, &fp)? {
        let mut view = read_topup(c, &id, user)?;
        if view.buyer_view.can_pay || matches!(view.status.as_str(), "creating" | "create_unknown")
        {
            view.reused = true;
            return Ok(Prepared::Existing(view));
        }
    }
    // Re-opening the page or changing the idempotency key does not bypass
    // Retry-After. A busy amount only limits that buyer at that exact price.
    let throttle:Option<(String,i64)>=c.query_row(
        "SELECT t.create_last_error_code,unixepoch(t.updated_at)+p.retry_after-?4 AS remaining
         FROM market_topup_orders t JOIN market_perpay_orders p ON p.order_id=t.id
         JOIN market_perpay_quotes q ON q.quote_id=t.quote_id
         WHERE t.channel_id=?1 AND t.channel_revision=?5 AND t.user_id=?2 AND t.local_close_reason='never_created'
           AND p.retry_after IS NOT NULL AND unixepoch(t.updated_at)+p.retry_after>?4
           AND (t.create_last_error_code!='amount_slots_exhausted' OR q.cny_fen=?3)
         ORDER BY remaining DESC LIMIT 1",
        params![q.channel_id,user,fx.cny_amount_fen,at.timestamp(),q.channel_revision],|r|Ok((r.get(0)?,r.get(1)?))
    ).optional().map_err(db_error("read PerPay backoff"))?;
    if let Some((code, remaining)) = throttle {
        return Err(refusal(&code, remaining));
    }
    ensure_pending_topup_capacity_tx(c, user)?;
    let recent:i64=c.query_row("SELECT COUNT(*) FROM market_topup_orders WHERE user_id=?1 AND julianday(created_at)>=julianday(?2)-1.0/24",params![user,time],|r|r.get(0)).map_err(db_error("PerPay rate limit"))?;
    if recent >= MAX_TOPUPS_PER_HOUR || !runtime.allow_topup_ip(ip) {
        return Err(AppError::TooManyRequests(
            "top-up rate limit reached".into(),
        ));
    }
    crate::market_risk::require_topup_admission_tx(c, user, &q.channel_id, q.pay_minor, &time)?;
    let cl = Client::current(c, runtime, &q.channel_id)?;
    let id = Uuid::new_v4().to_string();
    let number = format!("router-{}", Uuid::new_v4().simple());
    let body = json!({"idempotency_key":format!("topup-{id}"),"merchant_order_no":number,
        (client::AMOUNT_FIELD):fx.cny_amount_fen,"product_name":"TokenSwitch 钱包充值",
        "notify_url":format!("{router_origin}/v1/payment-webhooks/perpay/{}",q.channel_id),
        "return_url":topup_return_urls(router_origin,&id).0})
    .to_string();
    c.execute("INSERT INTO market_topup_orders(id,user_id,channel_id,channel_revision,merchant_fingerprint,merchant_order_id,idempotency_key,
        request_fingerprint,amount_minor,status,created_at,updated_at,auto_close_at,create_request_body,order_mode,credit_amount_minor,platform_fee_minor,
        platform_fee_rate_bps,wallet_policy_version,gateway_cost_minor,quote_id,create_attempts,cost_rate_bps,fixed_cost_minor)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'creating',?10,?10,?11,?12,'cashier',?13,?14,?15,?16,?17,?18,1,?19,?20)",
        params![id,user,q.channel_id,q.channel_revision,cl.merchant,number,idem,fp,q.pay_minor,time,topup_auto_close_deadline(at),body,q.credit_minor,q.fee_minor,q.fee_bps,q.policy_version,q.gateway_cost_minor,q.id,settings.cost_rate_bps,settings.fixed_cost_minor]).map_err(db_error("reserve PerPay order"))?;
    c.execute(
        "INSERT INTO market_perpay_orders(order_id,next_check,lease_until) VALUES(?1,?2,?2)",
        params![id, at.timestamp() + 20],
    )
    .map_err(db_error("schedule PerPay recovery"))?;
    Ok(Prepared::New(load(c, &id)?, cl))
}
pub(in crate::market_payments) async fn create(
    state: &ServerState,
    session: &AuthSession,
    owner: bool,
    ip: IpAddr,
    idem: &str,
    input: CreateTopupRequest,
) -> Result<TopupView, AppError> {
    let prepared = {
        let c = state.store.conn.lock().await;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error("begin PerPay order"))?;
        crate::market_finance_auth::require_live_session_tx(&tx, session, &now())?;
        let result = prepare(
            &tx,
            &state.market_payments,
            Intent {
                user: &session.user_id,
                owner,
                ip,
                idem,
                router_origin: &client::origin(&topup_base_url(state))?,
                request: &input,
            },
        )?;
        tx.commit().map_err(db_error("commit PerPay order"))?;
        result
    };
    let (local, cl) = match prepared {
        Prepared::Existing(view) => return Ok(view),
        Prepared::New(o, cl) => (o, cl),
    };
    let response = cl.create(&local.body).await;
    let c = state.store.conn.lock().await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("bind PerPay response"))?;
    let refused = finish_create(&tx, &local.id, &cl, response)?;
    let view = read_topup(&tx, &local.id, &local.user)?;
    tx.commit().map_err(db_error("commit PerPay response"))?;
    if let Some(err) = refused {
        return Err(err);
    }
    Ok(view)
}

pub(super) fn finish_create(
    c: &Connection,
    id: &str,
    cl: &Client,
    result: Result<Order, client::Failure>,
) -> Result<Option<AppError>, AppError> {
    let o = load(c, id)?;
    c.execute(
        "UPDATE market_perpay_orders SET lease_until=0 WHERE order_id=?1",
        params![id],
    )
    .map_err(db_error("release PerPay creation"))?;
    match result {
        Ok(order) => {
            // A create / replay response can bind the checkout. Credit only a fresh authenticated GET.
            settle::apply(c, &o, cl, &order, false)?;
            wake_tx(c, id)?;
        }
        Err(f) if o.gateway.is_none() && o.notified == 0 && o.review.is_none() => {
            let time = now();
            let counted = matches!(f.status, 0 | 500..=599)
                && !matches!(
                    f.code.as_str(),
                    "amount_slots_exhausted"
                        | "site_order_limit_exceeded"
                        | "api_rate_limited"
                        | "idempotency_conflict"
                        | "merchant_order_no_conflict"
                        | "site_revision_conflict"
                );
            channel_health::failed_tx(c, id, counted, &time)?;
            c.execute("UPDATE market_topup_orders SET create_last_error_code=?2,status='create_unknown',updated_at=?3 WHERE id=?1 AND status IN ('creating','create_unknown')",params![id,f.code,time]).map_err(db_error("PerPay create failure"))?;
            if f.status == 409
                && matches!(
                    f.code.as_str(),
                    "idempotency_conflict" | "merchant_order_no_conflict"
                )
            {
                settle::hold(c, &o, "perpay_create_conflict")?;
                wake_tx(c, id)?;
                return Ok(None);
            }
            if f.rejected()
                && o.attempts == 1
                && !o.stopped
                && close_never_created_tx(c, id, &now())?
            {
                c.execute("UPDATE market_perpay_orders SET next_check=NULL,retry_after=?2 WHERE order_id=?1",params![id,f.retry]).map_err(db_error("record PerPay rejection"))?;
                if matches!(
                    f.code.as_str(),
                    "alipay_accounts_unavailable" | "site_paused" | "system_not_configured"
                ) {
                    settle::pause(c, cl, &f.code)?;
                } else if matches!(f.status, 401 | 422) {
                    settle::pause(
                        c,
                        cl,
                        if f.status == 401 {
                            "perpay_auth_failed"
                        } else {
                            "perpay_configuration"
                        },
                    )?;
                }
                return Ok(Some(refusal(&f.code, f.retry)));
            }
            schedule(c, id, f.retry)?;
        }
        _ => wake_tx(c, id)?,
    }
    Ok(None)
}
fn schedule(c: &Connection, id: &str, delay: i64) -> Result<(), AppError> {
    c.execute(
        "UPDATE market_perpay_orders SET lease_until=0,next_check=?2 WHERE order_id=?1",
        params![id, Utc::now().timestamp() + delay],
    )
    .map_err(db_error("schedule PerPay check"))?;
    Ok(())
}

pub(in crate::market_payments) async fn preflight(
    state: &ServerState,
    id: &str,
    user: &str,
) -> Result<TopupGatewayStatusView, AppError> {
    let (o, cl) = {
        let c = state.store.conn.lock().await;
        let v = read_topup(&c, id, user)?;
        if !v.buyer_view.can_pay {
            return Err(conflict());
        }
        if !state.market_payments.allow_instruction_lookup(id) {
            return Err(AppError::RateLimited {
                message: "Please retry in five seconds".into(),
                retry_after_secs: 5,
            });
        }
        bound(&c, &state.market_payments, id)?
    };
    let order = cl.lookup(&o).await.map_err(|_| unavailable())?;
    let c = state.store.conn.lock().await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("PerPay preflight"))?;
    let fresh = settle::apply(&tx, &load(&tx, id)?, &cl, &order, true)?;
    let view = read_topup(&tx, id, user)?;
    let payable = fresh
        && view.buyer_view.can_pay
        && order.checkout.status == "OPEN"
        && order.payment.status == "UNPAID"
        && client::valid_checkout(&cl.origin, &order.checkout.checkout_url);
    tx.commit().map_err(db_error("commit PerPay preflight"))?;
    Ok(TopupGatewayStatusView {
        gateway_status: order.checkout.status,
        can_pay: payable,
        can_cancel: false,
        can_abandon: payable,
        payability_reason: if payable { "payable" } else { "order_changed" },
        selection_deadline: None,
        expires_at: Some(order.checkout.expires_at),
        server_now: now(),
        checkout_url: payable.then_some(order.checkout.checkout_url),
        checkout_origin: payable.then_some(cl.origin),
    })
}

pub(super) fn claim(c: &Connection) -> Result<Option<String>, AppError> {
    let ts = Utc::now().timestamp();
    c.query_row(
        "UPDATE market_perpay_orders SET lease_until=?2,next_check=?2 WHERE order_id=(
        SELECT order_id FROM market_perpay_orders WHERE next_check<=?1 AND lease_until<=?1
        ORDER BY next_check,order_id LIMIT 1) RETURNING order_id",
        params![ts, ts + 75],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_error("lease PerPay lookup"))
}
pub(super) fn finish(c: &Connection, id: &str, retry: Option<i64>) -> Result<(), AppError> {
    let ts = Utc::now().timestamp();
    let o = load(c, id)?;
    let age = ts
        - chrono::DateTime::parse_from_rfc3339(&o.created)
            .map_err(|_| conflict())?
            .timestamp();
    let terminal = is_final_topup_status(&o.status);
    let delay = if let Some(retry) = retry {
        let n: i64 = c
            .query_row(
                "SELECT failures FROM market_perpay_orders WHERE order_id=?1",
                params![id],
                |r| r.get(0),
            )
            .map_err(db_error("count PerPay lookup errors"))?;
        if n == 4 {
            enqueue_owner_signal_tx(
                c,
                "topup_reconcile_failing",
                "topup",
                id,
                json!({"summary":format!("PerPay lookup repeatedly failed for {}",o.number)}),
                &now(),
            )?;
        }
        Some(retry.max(5 << n.clamp(0, 7)))
    } else if o.verified < o.notified {
        Some(10)
    } else if o.review.is_some() {
        Some(3600)
    } else if terminal && age > 90 * 86400 {
        None
    } else if age > 7 * 86400 {
        Some(86400)
    } else if age > 86400 {
        Some(3600)
    } else if terminal {
        Some(if o.status == "credited" { 3600 } else { 300 })
    } else {
        Some(30)
    };
    c.execute("UPDATE market_perpay_orders SET next_check=CASE WHEN next_check=lease_until THEN ?2 ELSE next_check END,
        lease_until=0,failures=CASE WHEN ?3 THEN failures+1 ELSE 0 END WHERE order_id=?1",
        params![id,delay.map(|d|ts+d),retry.is_some()]).map_err(db_error("finish PerPay lease"))?;
    c.execute("UPDATE market_topup_orders SET reconcile_hint_pending=0 WHERE id=?1 AND reconcile_hint_pending!=0",params![id]).map_err(db_error("complete PerPay lookup hint"))?;
    if retry.is_some() {
        finish_buyer_recheck_tx(c, id, None)?;
    } else {
        finish_buyer_recheck_from_order_tx(c, id)?;
    }
    Ok(())
}
pub(super) fn retry_eligible_tx(
    c: &Connection,
    id: &str,
    revision: i64,
    owner_email: Option<&str>,
) -> Result<bool, AppError> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM market_topup_orders t
            JOIN market_topup_quotes q ON q.id=t.quote_id JOIN market_payment_channels c ON c.id=t.channel_id
            JOIN market_perpay_quotes fx ON fx.quote_id=q.id JOIN users u ON u.id=t.user_id AND u.status='active'
            JOIN market_payment_channel_settings s ON s.channel_id=c.id
            JOIN market_wallet_policy w ON w.id=1 JOIN market_finance_control f ON f.id=1
            JOIN market_financial_risk_policy risk ON risk.id=1
            WHERE t.id=?1 AND c.current_revision=t.channel_revision AND c.current_revision=?2 AND c.archived_at IS NULL AND c.enabled=1
            AND (c.rollout_state='live' OR (c.rollout_state='canary' AND u.email_normalized=?3))
            AND ((f.mode='enabled' AND f.cutover_approved_at IS NOT NULL) OR (f.mode='shadow' AND u.email_normalized=?3))
            AND fx.source_timestamp>=unixepoch()-172800 AND fx.fetched_at>=unixepoch()-3600
            AND c.api_reverify_required=0 AND f.mode!='disabled' AND f.new_topups_paused=0 AND risk.topup_circuit_open=0
            AND w.version=q.policy_version AND s.version=q.channel_settings_version AND julianday(q.expires_at)>julianday('now')
            AND NOT EXISTS(SELECT 1 FROM market_topup_orders newer WHERE newer.user_id=t.user_id AND newer.rowid>t.rowid))",params![id,revision,owner_email],|r|r.get(0)).map_err(db_error("verify PerPay retry intent"))
}

async fn missing(state: &ServerState, cl: &Client, id: &str) -> Result<(), AppError> {
    // Never retry a POST after database loss or a known payment. Confirm the
    // rotating credential still identifies the original site first.
    let status = cl.status().await?;
    let body = {
        let c = state.store.conn.lock().await;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error("check missing PerPay order"))?;
        let o = load(&tx, id)?;
        if o.gateway.is_some()
            || o.notified != 0
            || o.review.is_some()
            || !matches!(o.status.as_str(), "creating" | "create_unknown")
        {
            settle::hold(&tx, &o, "perpay_order_missing")?;
            finish(&tx, id, None)?;
            tx.commit().map_err(db_error("hold missing PerPay order"))?;
            return Ok(());
        }
        let eligible = retry_eligible_tx(
            &tx,
            id,
            cl.revision,
            state.config.router_owner_email.as_deref(),
        )?;
        if !eligible
            || o.stopped
            || o.attempts >= 2
            || status.status != "ready"
            || !status.accepting_orders
            || !status.notifications_enabled
        {
            if close_never_created_tx(&tx, id, &now())? {
                tx.execute("UPDATE market_perpay_orders SET next_check=NULL,lease_until=0 WHERE order_id=?1",params![id]).map_err(db_error("retire PerPay request"))?;
            }
            tx.commit().map_err(db_error("close absent PerPay order"))?;
            return Ok(());
        }
        crate::market_reconcile::ensure_finance_scopes_safe_tx(
            &tx,
            &[crate::market_reconcile::FinanceScope::User(&o.user)],
        )?;
        tx.execute(
            "UPDATE market_topup_orders SET create_attempts=create_attempts+1 WHERE id=?1",
            params![id],
        )
        .map_err(db_error("retry PerPay create"))?;
        tx.commit().map_err(db_error("reserve PerPay retry"))?;
        o.body
    };
    let result = cl.create(&body).await;
    let c = state.store.conn.lock().await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin PerPay retry"))?;
    finish_create(&tx, id, cl, result)?;
    tx.commit().map_err(db_error("commit PerPay retry"))
}

async fn reconcile(state: &ServerState, id: &str) -> Result<(), AppError> {
    let (o, cl) = {
        let c = state.store.conn.lock().await;
        bound(&c, &state.market_payments, id)?
    };
    let order = match cl.lookup(&o).await {
        Ok(v) => v,
        Err(f) if f.absent() => return missing(state, &cl, id).await,
        Err(f) => {
            let c = state.store.conn.lock().await;
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_error("PerPay retry"))?;
            if f.status == 401 {
                settle::pause(&tx, &cl, "perpay_auth_failed")?;
            }
            finish(&tx, id, Some(f.retry))?;
            return tx.commit().map_err(db_error("save PerPay failure"));
        }
    };
    let close = {
        let c = state.store.conn.lock().await;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error("begin PerPay verification"))?;
        let current = load(&tx, id)?;
        let fresh = settle::apply(&tx, &current, &cl, &order, true)?;
        let updated = load(&tx, id)?;
        let close = fresh
            && (updated.stopped || updated.review.as_deref() == Some("perpay_price_mismatch"))
            && !updated.close_requested
            && order.checkout.status == "OPEN"
            && order.payment.status == "UNPAID"
            && order.received_amount_cents.is_none()
            && updated.notified == 0
            && updated.gateway.as_deref() == Some(&order.order_id);
        if close {
            tx.execute(
                "UPDATE market_topup_orders SET cancel_requested_at=?2 WHERE id=?1",
                params![id, now()],
            )
            .map_err(db_error("record PerPay close request"))?;
            audit_tx(
                &tx,
                "system",
                "perpay_close_requested",
                "topup",
                id,
                None,
                &now(),
            )?;
        }
        finish(&tx, id, None)?;
        tx.commit()
            .map_err(db_error("commit PerPay verification"))?;
        close
    };
    if close {
        let _ = cl
            .close(Uuid::parse_str(&order.order_id).map_err(|_| conflict())?)
            .await;
        wake_tx(&*state.store.conn.lock().await, id)?;
    }
    Ok(())
}
pub(in crate::market_payments) async fn run(
    state: ServerState,
    mut shutdown: watch::Receiver<bool>,
) {
    use futures_util::{StreamExt, stream};
    loop {
        tokio::select! {
            _=tokio::time::sleep(StdDuration::from_secs(3))=>{},
            _=WAKE.notified()=>{},
            _=shutdown.changed()=>break,
        }
        let mut ids = Vec::new();
        {
            let c = state.store.conn.lock().await;
            for _ in 0..4 {
                match claim(&c) {
                    Ok(Some(id)) => ids.push(id),
                    Ok(None) => break,
                    Err(e) => {
                        tracing::warn!(error=%e,"PerPay worker lease");
                        break;
                    }
                }
            }
        }
        let full = ids.len() == 4;
        let state = &state;
        stream::iter(ids)
            .for_each_concurrent(4, |id| async move {
                if let Err(e) = reconcile(state, &id).await {
                    tracing::warn!(order=%id,error=%e,"PerPay lookup deferred");
                    let _ = finish(&*state.store.conn.lock().await, &id, Some(30));
                }
            })
            .await;
        if full {
            tokio::time::sleep(StdDuration::from_millis(400)).await;
            WAKE.notify_one();
        }
    }
}
