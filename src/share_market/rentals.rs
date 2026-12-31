use super::*;
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Plan {
    pub name: String,
    pub addon: Option<Addon>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Addon {
    /// Same unit as the seat (tokens or micro-USD).
    pub amount: String,
    pub price_minor: i64,
    pub per_period: u32,
    pub share_capacity: u32,
}
impl Plan {
    pub(super) fn validate(&mut self, input: &SeatInput) -> Result<(), AppError> {
        self.name = self.name.trim().to_owned();
        if self.name.chars().count() > 40 || self.name.chars().any(char::is_control) {
            return Err(AppError::BadRequest("invalid plan name".into()));
        }
        if let Some(a) = &self.addon {
            let amount = a.amount.parse::<u64>().unwrap_or_default();
            if input.cycle_price_minor.is_none()
                || (input.token_limit.is_none() && input.value_quota.is_none())
                || !matches!(
                    input.token_period,
                    ShareTokenPeriod::Day | ShareTokenPeriod::Week | ShareTokenPeriod::BillingMonth
                )
                || !(1..=9_000_000_000_000).contains(&amount)
                || amount.to_string() != a.amount
                || !(1..=1_000_000).contains(&a.price_minor)
                || !(1..=20).contains(&a.per_period)
                || !(a.per_period..=400).contains(&a.share_capacity)
            {
                return Err(AppError::BadRequest(
                    "invalid monthly Share add-on terms".into(),
                ));
            }
        }
        Ok(())
    }
}
pub(super) fn plan(c: &Connection, id: &str, sub: bool) -> Result<Plan, AppError> {
    let sql = if sub {
        "SELECT plan_json FROM share_market_subscriptions WHERE id=?1"
    } else {
        "SELECT plan_json FROM share_market_seats WHERE id=?1"
    };
    let raw: String = c
        .query_row(sql, params![id], |r| r.get(0))
        .map_err(map_db("read Share plan"))?;
    serde_json::from_str(&raw).map_err(|_| AppError::Internal("invalid stored Share plan".into()))
}
pub(super) fn supported(c: &Connection, share: &str) -> Result<bool, AppError> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM shares s,json_each(s.supported_user_token_periods_json) p WHERE s.share_id=?1 AND p.value='billingMonth')",params![share],|r|r.get(0)).map_err(map_db("read rental capabilities"))
}
pub(super) fn global_limit(c: &Connection, id: &str) -> Result<Option<u32>, AppError> {
    c.query_row(
        "SELECT NULLIF(parallel_limit,-1) FROM shares WHERE share_id=?1",
        params![id],
        |r| r.get(0),
    )
    .optional()
    .map(|v| v.flatten())
    .map_err(map_db("read Share capacity"))
}
pub(super) fn parallel(seat: Option<u32>, usd: bool, total: Option<u32>) -> Option<u32> {
    seat.into_iter().chain(usd.then_some(4)).chain(total).min()
}
pub(super) fn terms_version(offer: &RentQuoteSnapshot, seconds: i64) -> Result<String, AppError> {
    let mut terms = offer.clone();
    terms.service.share_tokens_used = 0;
    let bytes =
        serde_json::to_vec(&(terms, seconds)).map_err(|e| AppError::Internal(e.to_string()))?;
    Ok(crate::api::sha256_hex(&bytes))
}
pub(super) fn non_resetting(period: ShareTokenPeriod, limited: bool) -> bool {
    limited && period == ShareTokenPeriod::Lifetime
}
pub(crate) const RENEWAL_BLOCKED: &str = "EXISTS(SELECT 1 FROM share_market_subscriptions s
    WHERE rental.product_kind='share' AND rental.product_ref=s.id AND (s.renewal_blocked=1 OR
    (json_extract(s.token_period_json,'$')='lifetime' AND (s.token_limit IS NOT NULL OR s.value_limit_usd_micros IS NOT NULL))))";

pub(crate) fn blocked(c: &Connection, contract: &str) -> Result<bool, AppError> {
    c.query_row(&format!("SELECT EXISTS(SELECT 1 FROM market_platform_contracts rental WHERE rental.id=?1 AND {RENEWAL_BLOCKED})"),params![contract],|r|r.get(0)).map_err(map_db("check Share renewal terms"))
}
pub(super) fn router() -> Router<ServerState> {
    Router::new()
        .route(
            "/v1/share-market/subscriptions/:id/activate",
            post(activate),
        )
        .route("/v1/share-market/me/quotas", get(summaries))
        .route(
            "/v1/share-market/subscriptions/:id/seller-renewal",
            post(stop_renewal),
        )
        .route(
            "/v1/share-market/subscriptions/:id/change-plan",
            post(change),
        )
        .route("/v1/share-market/subscriptions/:id/addons", post(buy))
}

fn owned(c: &Connection, user: &AuthSession, id: &str) -> Result<SubscriptionRecord, AppError> {
    subscription_record(c, id)?
        .filter(|s| s.renter_user_id == user.user_id)
        .ok_or_else(|| AppError::NotFound("Share rental not found".into()))
}
async fn activate(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let user = require_session(&state, &headers).await?;
    let online = state.proxy.active_subdomains().await;
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_db("begin paid Share activation"))?;
    activate_tx(&tx, &user, &id, &online.into_iter().collect())?;
    tx.commit().map_err(map_db("activate Share trial"))?;
    Ok(Json(json!({"ok":true})))
}

pub(super) fn activate_tx(
    tx: &Connection,
    user: &AuthSession,
    id: &str,
    online: &HashSet<String>,
) -> Result<(), AppError> {
    let s = owned(tx, user, id)?;
    let now = Utc::now().to_rfc3339();
    let (contract,phase,price):(String,String,i64)=tx.query_row("SELECT c.id,t.phase,COALESCE(c.cycle_price_minor,c.daily_rate_minor) FROM market_platform_contracts c JOIN market_share_trial_contracts t ON t.contract_id=c.id WHERE c.product_kind='share' AND c.product_ref=?1 AND c.status IN ('trialing','active')", params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(map_db("read trial"))?.ok_or_else(|| AppError::Conflict("trial no longer active".into()))?;
    if phase == "trial" {
        if !v2(tx, id)? || !supported(tx, &s.share_id)? {
            return Err(AppError::Conflict(
                "paid activation requires a compatible Client".into(),
            ));
        }
        if service(tx, &s, online.contains(&s.subdomain), Utc::now())?.is_some()
            || s.has_active_control_work
        {
            return Err(AppError::Conflict("Share unavailable".into()));
        }
        crate::market_payments::require_new_wallet_orders_open_tx(tx)?;
        crate::market_wallet::require_order_funding_tx(tx, &user.user_id, price, &now)?;
        tx.execute(
            "UPDATE market_platform_contracts SET after_trial='continue' WHERE id=?1",
            params![contract],
        )
        .map_err(map_db("continue Share trial"))?;
        crate::market_share_trials::request_conversion_tx(tx, &contract, "manual", &now)?;
        let ok: bool = tx
            .query_row(
                "SELECT phase='activating' FROM market_share_trial_contracts WHERE contract_id=?1",
                params![contract],
                |r| r.get(0),
            )
            .map_err(map_db("verify conversion"))?;
        if !ok {
            return Err(AppError::Conflict("paid activation unavailable".into()));
        }
    } else if !matches!(phase.as_str(), "activating" | "paid") {
        return Err(AppError::Conflict("trial no longer active".into()));
    }
    Ok(())
}

use crate::market_wallet as wallet;
use crate::models::{ShareAllowance, ShareMarketEntitlement, ShareMarketPhase};
pub(super) fn v2(c: &Connection, id: &str) -> Result<bool, AppError> {
    c.query_row(
        "SELECT rental_v2 FROM share_market_subscriptions WHERE id=?1",
        params![id],
        |r| r.get(0),
    )
    .optional()
    .map(|v| v.unwrap_or(false))
    .map_err(map_db("read rental version"))
}
fn base(s: &SubscriptionRecord) -> Option<i128> {
    if let Some(m) = &s.value_limit_usd_micros {
        return m.parse::<i128>().ok()?.checked_mul(1_000_000);
    }
    s.token_limit.map(i128::from)
}
fn stamp(ms: i64) -> Result<String, AppError> {
    DateTime::from_timestamp_millis(ms)
        .map(|v| v.to_rfc3339())
        .ok_or_else(|| AppError::Internal("invalid add-on time".into()))
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Period {
    id: String,
    contract: String,
    start_ms: i64,
    end_ms: i64,
    auto_renew: bool,
}
fn period(c: &Connection, id: &str) -> Result<Option<Period>, AppError> {
    let row:Option<(String,String,String,String,bool)>=c.query_row("SELECT p.id,c.id,p.period_start,p.period_end,c.renewal_policy='automatic' FROM market_platform_contracts c JOIN market_platform_periods p ON c.id=p.contract_id AND p.sequence=c.current_period_sequence WHERE c.product_kind='share' AND c.product_ref=?1 AND c.status='active' AND p.status='open'",params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional().map_err(map_db("read paid month"))?;
    row.map(|(id, contract, start, end, auto_renew)| {
        Ok(Period {
            id,
            contract,
            start_ms: parse_time(&start)?.timestamp_millis(),
            end_ms: parse_time(&end)?.timestamp_millis(),
            auto_renew,
        })
    })
    .transpose()
}

fn service(
    c: &Connection,
    s: &SubscriptionRecord,
    online: bool,
    now: DateTime<Utc>,
) -> Result<Option<String>, AppError> {
    if !online {
        return Ok(Some("offline".into()));
    }
    if !matches!(
        s.status.as_str(),
        SUB_ACTIVE_PREPAID | SUB_ACTIVE_POSTPAID | SUB_ACTIVE_FREE
    ) {
        return Ok(Some(s.status.clone()));
    }
    service_health(c, s, now)
}

fn service_health(
    c: &Connection,
    s: &SubscriptionRecord,
    now: DateTime<Utc>,
) -> Result<Option<String>, AppError> {
    let (raw,full):(String,bool)=c.query_row("SELECT sub.service_snapshot_json,COALESCE(sh.token_limit>=0 AND sh.tokens_used>=sh.token_limit,0) FROM share_market_subscriptions sub JOIN shares sh ON sh.share_id=sub.share_id WHERE sub.id=?1",params![s.id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(map_db("read rented service"))?;
    if full {
        return Ok(Some("share_exhausted".into()));
    }
    let Some(snapshot) = serde_json::from_str::<RentServiceSnapshot>(&raw).ok() else {
        return Ok(Some("unknown_service".into()));
    };
    for app in &snapshot.supported_apps {
        let a = evaluate_share_market_service_availability_tx(
            c,
            &s.share_id,
            app,
            Some(true),
            Some(&s.integrity_state),
            Some(&snapshot),
            now,
        )?;
        if !a.available() {
            return Ok(a.blocking_reason.or_else(|| Some("unavailable".into())));
        }
    }
    Ok(None)
}

fn consumption(
    c: &Connection,
    s: &SubscriptionRecord,
    now: DateTime<Utc>,
) -> Result<Option<(i128, i128, i64, Option<i64>, Option<i64>)>, AppError> {
    let row:Option<(String,String,String)>=c.query_row("SELECT COALESCE(user_grants_json,'{}'),updated_at,COALESCE(market_entitlements_json,'{}') FROM shares WHERE share_id=?1",params![s.share_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(map_db("read Client quota"))?;
    let Some((raw, synced, states)) = row else {
        return Ok(None);
    };
    let Some(g) = active_entitlement_grant(Some(&raw), &s.entitlement_id) else {
        return Ok(None);
    };
    if !g.email.eq_ignore_ascii_case(&s.renter_email) || g.policy != contract_policy(s)? {
        return Ok(None);
    }
    if v2(c, &s.id)? && s.cycle_price_minor.or(s.daily_rate_minor).is_some() {
        let states = serde_json::from_str::<BTreeMap<String, ShareMarketEntitlement>>(&states)
            .unwrap_or_default();
        if states.get(&s.entitlement_id).is_none_or(|e| {
            !e.rental_v2
                || !e.active
                || e.usage_uncertain
                || !e.email.eq_ignore_ascii_case(&s.renter_email)
        }) {
            return Ok(None);
        }
    }
    let Ok((start, end)) = crate::store::grant_quota_window(&g, now) else {
        return Ok(None);
    };
    let (used, pending, at) = if g.policy.value_quota.is_some() {
        let payload:Option<String>=c.query_row("SELECT payload_json FROM share_value_quota_projections WHERE installation_id=?1 AND share_id=?2 AND email=?3 AND window_id=?4",params![s.installation_id,s.share_id,s.renter_email,crate::store::share_value_quotas::natural_window_id(g.policy.token_period,start.map_or(0,|v|v.timestamp_millis()),end.map(|v|v.timestamp_millis()))],|r|r.get(0)).optional().map_err(map_db("read USD projection"))?;
        let Some(status) = payload.and_then(|raw| {
            serde_json::from_str::<crate::share_value_pricing::ValueQuotaStatus>(&raw).ok()
        }) else {
            return Ok(None);
        };
        if status.metering_status == "blocked"
            || crate::store::share_value_quotas::current_projection(&g, &status, now).is_err()
        {
            return Ok(None);
        }
        (
            crate::share_value_pricing::unsigned_decimal(&status.used_picos)
                .map_err(|_| AppError::Internal("invalid USD usage".into()))?,
            crate::share_value_pricing::unsigned_decimal(&status.pending_risk_picos)
                .map_err(|_| AppError::Internal("invalid USD reservation".into()))?,
            status.synced_at_ms,
        )
    } else {
        (
            i128::from(crate::store::grant_usage_tokens(&g, start.as_ref())),
            0,
            parse_time(&synced)?.timestamp_millis(),
        )
    };
    Ok(Some((
        used,
        pending,
        at,
        start.map(|v| v.timestamp_millis()),
        end.map(|v| v.timestamp_millis()),
    )))
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderView {
    id: String,
    status: String,
    amount: String,
    used: String,
    end_ms: i64,
    price_minor: i64,
    refunded_units: Option<i64>,
    created_at: String,
    unit: String,
}

pub(super) fn orders(c: &Connection, subscription: &str) -> Result<Vec<OrderView>, AppError> {
    // Include every open liability even when a single rental has a long history.
    let mut query = c
        .prepare(
            "SELECT id,status,amount,used,end_ms,price_minor,refunded_units,created_at,unit
         FROM share_addon_orders WHERE subscription_id=?1
           AND (status IN ('pending','active') OR id IN (
             SELECT id FROM share_addon_orders WHERE subscription_id=?1
             ORDER BY created_at DESC,id DESC LIMIT 40
           )) ORDER BY created_at DESC,id DESC",
        )
        .map_err(map_db("prepare rental add-on orders"))?;
    query
        .query_map(params![subscription], |r| {
            Ok(OrderView {
                id: r.get(0)?,
                status: r.get(1)?,
                amount: r.get(2)?,
                used: r.get(3)?,
                end_ms: r.get(4)?,
                price_minor: r.get(5)?,
                refunded_units: r.get(6)?,
                created_at: r.get(7)?,
                unit: r.get(8)?,
            })
        })
        .map_err(map_db("list rental add-on orders"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_db("read rental add-on orders"))
}

pub(super) fn summary(
    c: &Connection,
    s: &SubscriptionRecord,
    online: bool,
    now: DateTime<Utc>,
) -> Result<Value, AppError> {
    let p = period(c, &s.id)?;
    let plan = plan(c, &s.id, true)?;
    let issue = service(c, s, online, now)?;
    let trial = crate::market_share_trials::view_tx(c, &s.id)?;
    let phase = trial
        .as_ref()
        .map(|t| t.phase.as_str())
        .unwrap_or(if p.is_some() { "paid" } else { "standard" });
    let (used, pending, synced, from, reset) = consumption(c, s, now)?.unwrap_or_default();
    let fresh = (0..=300_000).contains(&(now.timestamp_millis() - synced))
        || (synced > now.timestamp_millis() && synced <= now.timestamp_millis() + 5000);
    let limit = base(s);
    let orders = orders(c, &s.id)?;
    let buying = orders.iter().any(|o| o.status == "pending");
    let mut extra = 0i128;
    for order in orders
        .iter()
        .filter(|o| o.status == "active" && o.end_ms > now.timestamp_millis())
    {
        let available = order
            .amount
            .parse::<i128>()
            .ok()
            .zip(order.used.parse::<i128>().ok())
            .filter(|&(amount, used)| (0..=amount).contains(&used))
            .map(|(amount, used)| amount - used)
            .ok_or_else(|| AppError::Internal("invalid stored pack usage".into()))?;
        extra = extra
            .checked_add(available)
            .ok_or_else(|| AppError::Internal("pack total overflow".into()))?;
    }
    let remaining = limit.map(|v| ((v - used).max(0) + extra - pending).max(0));
    let mut slots = 0;
    if let (Some(p), Some(a)) = (&p, &plan.addon)
        && phase == "paid"
        && issue.is_none()
        && fresh
        && !buying
        && pending == 0
        && !s.has_active_control_work
        && v2(c, &s.id)?
        && supported(c, &s.share_id)?
        && p.start_ms <= now.timestamp_millis()
        && p.end_ms > now.timestamp_millis() + 60_000
    {
        // A cap is shared across all plans. A higher-cap plan must not
        // oversubscribe the lower cap promised to an existing pack buyer.
        let (mine, all, cap): (u32, u32, Option<u32>) = c
            .query_row(
                "SELECT COUNT(CASE WHEN o.subscription_id=?1 AND o.period_id=?2 THEN 1 END),
             COUNT(*), MIN(json_extract(s.plan_json,'$.addon.shareCapacity'))
             FROM share_addon_orders o JOIN share_market_subscriptions s ON s.id=o.subscription_id
             WHERE o.share_id=?3 AND o.end_ms>?4 AND o.status IN ('pending','active')",
                params![s.id, p.id, s.share_id, now.timestamp_millis()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(map_db("remaining add-ons"))?;
        let capacity = a.share_capacity.min(cap.unwrap_or(a.share_capacity));
        slots = a
            .per_period
            .saturating_sub(mine)
            .min(capacity.saturating_sub(all));
    }
    // Two tabs seeing the same offer share one key. A new purchase becomes
    // possible only after the previous order is visible to the buyer.
    let purchase_key = if let Some(p) = &p
        && slots > 0
    {
        let count: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM share_addon_orders WHERE subscription_id=?1 AND period_id=?2",
                params![s.id, p.id],
                |r| r.get(0),
            )
            .map_err(map_db("read purchase sequence"))?;
        let fingerprint =
            crate::api::sha256_hex(format!("addon:{}:{}:{count}", s.id, p.id).as_bytes());
        Some(fingerprint[..32].to_string())
    } else {
        None
    };
    let mut state = "ready";
    if issue.is_some() {
        state = "unavailable"
    } else if buying || phase == "activating" {
        state = "applying"
    } else if !fresh {
        state = "stale"
    } else if phase == "trial" {
        state = "trial"
    } else if remaining == Some(0) {
        state = if pending > 0 { "busy" } else { "exhausted" }
    } else if let (Some(r), Some(l)) = (remaining, limit)
        && r <= l / 5
    {
        state = "low"
    }
    let change = change_view(c, s, &p)?;
    let can_activate = phase == "trial"
        && v2(c, &s.id)?
        && supported(c, &s.share_id)?
        && issue.is_none()
        && !s.has_active_control_work;
    Ok(json!({
        "id":s.id, "shareId":s.share_id, "canActivate":can_activate,
        "phase":phase, "state":state, "issue":issue, "fresh":fresh, "syncedAtMs":synced,
        "fromMs":from, "resetMs":reset, "unit":if s.value_limit_usd_micros.is_some(){"picos"}else{"tokens"},
        "limit":limit.map(|v|v.to_string()), "used":fresh.then(||used.to_string()),
        "pending":fresh.then(||pending.to_string()), "extra":extra.to_string(),
        "remaining":remaining.filter(|_|fresh).map(|v|v.to_string()), "period":p,
        "trial":trial,"plan":plan,"slots":slots,"orders":orders,"change":change,"purchaseKey":purchase_key
    }))
}
async fn summaries(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let user = require_session(&state, &headers).await?;
    let online = state.proxy.active_subdomains().await;
    let conn = state.store.conn.lock().await;
    let now = Utc::now();
    let ids=conn.prepare("SELECT id FROM share_market_subscriptions WHERE renter_user_id=?1 AND status NOT IN ('released','grant_failed')").map_err(map_db("list rented Shares"))?.query_map(params![user.user_id],|r|r.get::<_,String>(0)).map_err(map_db("list rented Shares"))?.collect::<Result<Vec<_>,_>>().map_err(map_db("list rented Shares"))?;
    let mut rows = Vec::new();
    for id in ids {
        let s = owned(&conn, &user, &id)?;
        rows.push(summary(&conn,&s,online.contains(&s.subdomain),now).unwrap_or_else(|_|json!({"id":s.id,"shareId":s.share_id,"state":"stale","fresh":false,"slots":0,"orders":[]})));
    }
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(rows)).into_response())
}

pub(super) fn operation(c: &Connection, id: &str) -> Result<Option<ShareAllowance>, AppError> {
    let raw: Option<String> = c
        .query_row(
            "SELECT request_json FROM share_addon_orders WHERE operation_id=?1",
            params![id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_db("read add-on operation"))?;
    raw.map(|v| serde_json::from_str(&v).map_err(|e| AppError::Internal(e.to_string())))
        .transpose()
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Buy {
    period_id: String,
    request_key: String,
    price_minor: i64,
    amount: String,
}
async fn buy(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<Buy>,
) -> Result<Json<Value>, AppError> {
    let user = require_session(&state, &headers).await?;
    let online = state.proxy.active_subdomains().await;
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_db("begin Share add-on"))?;
    let result = buy_tx(&tx, &user, &id, &b, &online.into_iter().collect())?;
    tx.commit().map_err(map_db("commit Share add-on"))?;
    Ok(Json(result))
}
pub(super) fn buy_tx(
    tx: &Connection,
    user: &AuthSession,
    id: &str,
    b: &Buy,
    online: &HashSet<String>,
) -> Result<Value, AppError> {
    if Uuid::parse_str(&b.request_key).is_err() {
        return Err(AppError::BadRequest("invalid purchase key".into()));
    }
    if let Some((order,sub,period,price,amount))=tx.query_row("SELECT id,subscription_id,period_id,price_minor,json_extract(request_json,'$.amount') FROM share_addon_orders WHERE buyer_id=?1 AND request_key=?2",params![user.user_id,b.request_key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,String>(4)?))).optional().map_err(map_db("replay Share add-on"))?{
        if sub!=id||period!=b.period_id||price!=b.price_minor||amount!=b.amount{return Err(AppError::Conflict("different add-on purchase".into()))}
        return Ok(json!({"id":order,"replayed":true}))
    }
    let s = owned(tx, &user, id)?;
    let at = Utc::now();
    let now = at.to_rfc3339();
    let unavailable = || AppError::Conflict("Share add-on unavailable, refresh the rental".into());
    let p = period(tx, id)?
        .filter(|p| p.id == b.period_id)
        .ok_or_else(unavailable)?;
    let a = plan(tx, id, true)?.addon.ok_or_else(unavailable)?;
    let value = s.value_limit_usd_micros.is_some();
    let amount = if value {
        format!("{}000000", a.amount)
    } else {
        a.amount.clone()
    };
    if a.price_minor != b.price_minor
        || amount != b.amount
        || summary(tx, &s, online.contains(&s.subdomain), at)?["purchaseKey"].as_str()
            != Some(b.request_key.as_str())
        || crate::share_market_termination::for_subscription_tx(tx, id)?.is_some()
    {
        return Err(unavailable());
    }
    crate::market_payments::require_new_wallet_orders_open_tx(&tx)?;
    crate::market_reconcile::ensure_contract_finance_safe_tx(tx, &p.contract)?;
    wallet::require_order_funding_tx(tx, &user.user_id, a.price_minor, &now)?;
    let order = Uuid::new_v4().to_string();
    let units = wallet::units_from_minor(a.price_minor)?;
    let hold = wallet::reserve_wallet_tx(
        tx,
        &user.user_id,
        "share_addon",
        &order,
        "activation",
        units,
        None,
        &now,
    )?;
    let policy = contract_policy(&s)?;
    let patch = ShareAllowance {
        id: order.clone(),
        unit: if value { "picos" } else { "tokens" }.into(),
        amount,
        base: base(&s).ok_or_else(unavailable)?.to_string(),
        period: policy.token_period,
        period_start_ms: p.start_ms,
        end_ms: p.end_ms,
        used: "0".into(),
        applied_ms: 0,
        settled: false,
    };
    let operation = enqueue_control_operation_tx(
        tx,
        &s.share_id,
        &id,
        &s.entitlement_id,
        "upsert",
        &s.renter_email,
        Some(&policy),
        &now,
    )?;
    tx.execute("INSERT INTO share_addon_orders(id,subscription_id,share_id,entitlement_id,buyer_id,request_key,contract_id,period_id,operation_id,hold_id,request_json,price_minor,amount,unit,period_start_ms,end_ms,status,created_at,updated_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,'pending',?17,?17)",params![order,id,s.share_id,s.entitlement_id,user.user_id,b.request_key,p.contract,p.id,operation,hold,json!(patch).to_string(),a.price_minor,patch.amount,patch.unit,p.start_ms,p.end_ms,now]).map_err(map_db("purchase add-on"))?;
    event_tx(
        tx,
        Some(&s.listing_id),
        Some(&s.seat_id),
        Some(id),
        Some(user),
        "addon_reserved",
        json!({"order":order,"amount":patch.amount,"unit":patch.unit,"priceMinor":a.price_minor}),
        &now,
    )?;
    Ok(json!({"id":order}))
}
pub(super) fn reject(c: &Connection, op: &str, now: &str) -> Result<(), AppError> {
    if let Some(hold) = c
        .query_row(
            "SELECT hold_id FROM share_addon_orders WHERE operation_id=?1 AND status='pending'",
            params![op],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(map_db("read add-on hold"))?
    {
        wallet::release_hold_tx(c, &hold, now)?;
        c.execute(
            "UPDATE share_addon_orders SET status='failed',updated_at=?2 WHERE operation_id=?1",
            params![op, now],
        )
        .map_err(map_db("cancel Share add-on"))?;
    }
    Ok(())
}

/// Apply signed pack evidence. Every pack has its own savepoint: a frozen
/// wallet or one bad receipt must not reject the Share sync that carries it,
/// or hold up the other packs in the same snapshot.
pub(crate) fn observe(
    c: &Connection,
    share: &str,
    states: &BTreeMap<String, ShareMarketEntitlement>,
    at: &str,
) -> Result<(), AppError> {
    let now = parse_time(at)?.timestamp_millis();
    for (eid, e) in states {
        if e.phase != ShareMarketPhase::Paid || !e.rental_v2 || e.usage_uncertain {
            continue;
        }
        for pack in &e.addons {
            isolated(c, &pack.id, || {
                observe_pack(c, share, eid, e, pack, now, at)
            })?;
        }
    }
    release_unapplied(c, share, states, now, at)
}

/// Undo a failed pack completely and keep going. Only a broken transaction
/// is an error here. The order stays open, so the next pass tries it again.
fn isolated(
    c: &Connection,
    id: &str,
    run: impl FnOnce() -> Result<(), AppError>,
) -> Result<bool, AppError> {
    c.execute_batch("SAVEPOINT share_addon")
        .map_err(map_db("begin add-on savepoint"))?;
    match run() {
        Ok(()) => {
            c.execute_batch("RELEASE SAVEPOINT share_addon")
                .map_err(map_db("commit add-on savepoint"))?;
            Ok(true)
        }
        Err(error) => {
            c.execute_batch("ROLLBACK TO SAVEPOINT share_addon; RELEASE SAVEPOINT share_addon")
                .map_err(map_db("roll back add-on savepoint"))?;
            if crate::market_reconcile::is_finance_hold(&error) {
                tracing::debug!(addon_id = %id, "Share add-on waits for its finance hold");
            } else {
                tracing::warn!(addon_id = %id, %error, "Share add-on evidence deferred");
            }
            Ok(false)
        }
    }
}

fn observe_pack(
    c: &Connection,
    share: &str,
    eid: &str,
    e: &ShareMarketEntitlement,
    pack: &ShareAllowance,
    now: i64,
    at: &str,
) -> Result<(), AppError> {
    let row=c.query_row("SELECT request_json,hold_id,price_minor,status,applied_ms,created_at FROM share_addon_orders o WHERE id=?1 AND share_id=?2 AND entitlement_id=?3 AND status IN ('pending','active')
     AND EXISTS(SELECT 1 FROM share_market_subscriptions s JOIN market_platform_periods p ON p.contract_id=o.contract_id
      WHERE s.id=o.subscription_id AND s.rental_v2=1 AND s.renter_user_id=o.buyer_id AND s.entitlement_id=o.entitlement_id AND s.share_id=o.share_id
        AND lower(s.renter_email)=lower(?4) AND p.id=o.period_id
        AND s.installation_id=(SELECT installation_id FROM shares WHERE share_id=o.share_id)
        AND EXISTS(SELECT 1 FROM market_share_trial_contracts trial WHERE trial.contract_id=o.contract_id
            AND trial.phase IN ('paid','revoking') AND trial.usage_revision<=?5))",params![pack.id,share,eid,e.email,e.usage_revision],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?,r.get::<_,Option<i64>>(4)?,r.get::<_,String>(5)?))).optional().map_err(map_db("read signed add-on evidence"))?;
    let Some((raw, hold, price, status, applied, created)) = row else {
        return Ok(());
    };
    let mut expected: ShareAllowance =
        serde_json::from_str(&raw).map_err(|e| AppError::Internal(e.to_string()))?;
    expected.applied_ms = applied.unwrap_or(pack.applied_ms);
    expected.used = pack.used.clone();
    expected.settled = pack.settled;
    let used = crate::share_value_pricing::unsigned_decimal(&pack.used).unwrap_or(-1);
    let amount = expected.amount.parse::<i128>().unwrap_or_default();
    if pack.applied_ms < pack.period_start_ms
        || expected != *pack
        || amount <= 0
        || !(0..=amount).contains(&used)
        || pack.applied_ms < parse_time(&created)?.timestamp_millis() - 5000
        || pack.applied_ms >= pack.end_ms
        || pack.applied_ms > now + 5000
    {
        return Err(AppError::Conflict("invalid add-on evidence".into()));
    }
    if status == "pending" {
        let debit = wallet::capture_hold_tx(
            c,
            &hold,
            wallet::units_from_minor(price)?,
            "unfulfilled",
            &pack.id,
            "share_addon",
            &pack.id,
            at,
        )?;
        c.execute("UPDATE share_addon_orders SET status='active',applied_ms=?2,debit_journal=?3 WHERE id=?1",params![pack.id,pack.applied_ms,debit.id]).map_err(map_db("confirm Share add-on"))?;
    }
    c.execute(
        "UPDATE share_addon_orders SET used=?2,updated_at=?3 WHERE id=?1 AND used!=?2",
        params![pack.id, pack.used, at],
    )
    .map_err(map_db("sync add-on usage"))?;
    if pack.settled && now >= pack.end_ms {
        // Usage above stays recorded while a finance hold delays the money.
        isolated(c, &pack.id, || settle(c, &pack.id, pack.end_ms, at))?;
    }
    Ok(())
}

/// Pay for the used share of an active pack and return the rest to the wallet.
fn settle(c: &Connection, id: &str, end_ms: i64, at: &str) -> Result<(), AppError> {
    let (contract,buyer,price,amount,used,applied):(String,String,i64,String,String,i64)=c.query_row("SELECT contract_id,buyer_id,price_minor,amount,used,applied_ms FROM share_addon_orders WHERE id=?1 AND status='active'",params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).map_err(map_db("read settling add-on"))?;
    crate::market_reconcile::ensure_contract_finance_safe_tx(c, &contract)?;
    let units = wallet::units_from_minor(price)?;
    let (used, amount) = used
        .parse::<i128>()
        .ok()
        .zip(amount.parse::<i128>().ok())
        .filter(|(used, amount)| *amount > 0 && (0..=*amount).contains(used))
        .ok_or_else(|| AppError::Internal("invalid stored pack usage".into()))?;
    let earned = (i128::from(units) * used / amount) as i64;
    let refund = units - earned;
    if earned > 0 {
        crate::market_finance::addon_delivery(
            c,
            id,
            earned,
            &stamp(applied)?,
            &stamp(end_ms)?,
            at,
        )?;
    }
    if refund > 0 {
        wallet::credit_wallet_from_liability_tx(
            c,
            &buyer,
            refund,
            "unfulfilled",
            id,
            "share_addon",
            id,
            "refund",
            at,
        )?;
    }
    c.execute("UPDATE share_addon_orders SET status='settled',refunded_units=?2,updated_at=?3 WHERE id=?1",params![id,refund,at]).map_err(map_db("close Share add-on"))?;
    Ok(())
}

/// A lost reply alone proves nothing, so the hold survives it. It ends when a
/// signed snapshot, taken after the last delivery could still have been
/// processed, shows the renter's entitlement without the pack. An entitlement
/// the Client no longer reports counts only after the pack itself has ended:
/// the Client refuses an expired pack.
fn release_unapplied(
    c: &Connection,
    share: &str,
    states: &BTreeMap<String, ShareMarketEntitlement>,
    now: i64,
    at: &str,
) -> Result<(), AppError> {
    let rows=c.prepare("SELECT o.id,o.operation_id,o.entitlement_id,o.end_ms,op.updated_at,s.renter_email FROM share_addon_orders o
        JOIN share_control_operations op ON op.id=o.operation_id AND op.status IN ('applied','rejected')
        JOIN share_market_subscriptions s ON s.id=o.subscription_id
        JOIN shares h ON h.share_id=o.share_id AND h.installation_id=s.installation_id
        WHERE o.share_id=?1 AND o.status='pending'").map_err(map_db("prepare unconfirmed packs"))?
        .query_map(params![share],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?)))
        .map_err(map_db("query unconfirmed packs"))?.collect::<Result<Vec<_>,_>>().map_err(map_db("read unconfirmed packs"))?;
    let grace = CONTROL_EDIT_TTL_SECS * 1000;
    for (id, operation, entitlement, end_ms, closed, email) in rows {
        let absent = match states.get(&entitlement) {
            Some(e) => {
                e.rental_v2
                    && e.email.eq_ignore_ascii_case(&email)
                    && e.addons.iter().all(|pack| pack.id != id)
            }
            None => now >= end_ms + grace,
        };
        if absent && now >= parse_time(&closed)?.timestamp_millis() + grace {
            isolated(c, &id, || reject(c, &operation, at))?;
        }
    }
    Ok(())
}

/// Close packs whose Share is gone (deleted, or its Client was replaced). No
/// further evidence can arrive: return unconfirmed holds in full and settle
/// active packs on the last signed usage. Runs from the control worker, so a
/// finance hold only postpones it.
pub(super) fn settle_retired(c: &Connection, now: DateTime<Utc>) -> Result<(), AppError> {
    let rows=c.prepare("SELECT o.id,o.status,o.operation_id,o.applied_ms,o.end_ms FROM share_addon_orders o JOIN share_market_subscriptions s ON s.id=o.subscription_id
        WHERE o.status IN ('pending','active') AND s.status IN ('released','grant_failed')
          AND NOT EXISTS(SELECT 1 FROM shares h WHERE h.share_id=o.share_id AND h.installation_id=s.installation_id)
        ORDER BY o.updated_at LIMIT 100").map_err(map_db("prepare retired packs"))?
        .query_map(params![],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,i64>(4)?)))
        .map_err(map_db("query retired packs"))?.collect::<Result<Vec<_>,_>>().map_err(map_db("read retired packs"))?;
    let at = now.to_rfc3339();
    for (id, status, operation, applied, end_ms) in rows {
        let closed = isolated(c, &id, || {
            if status == "pending" {
                c.execute("UPDATE share_control_operations SET status='rejected',last_error_code='share_retired',updated_at=?2 WHERE id=?1 AND status IN ('pending','dispatched')",params![operation,at]).map_err(map_db("retire add-on operation"))?;
                return reject(c, &operation, &at);
            }
            // Delivery stopped with the Share, not at the end of the month.
            let start = applied.unwrap_or_default();
            let end = end_ms.min(now.timestamp_millis().max(start + 1000));
            settle(c, &id, end, &at)
        })?;
        if !closed {
            // Let the packs behind a held one have their turn.
            c.execute(
                "UPDATE share_addon_orders SET updated_at=?2 WHERE id=?1",
                params![id, at],
            )
            .map_err(map_db("postpone retired pack"))?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Change {
    seat_id: Option<String>,
    revision: Option<i64>,
    period_id: String,
}
fn change_view(
    c: &Connection,
    s: &SubscriptionRecord,
    p: &Option<Period>,
) -> Result<Value, AppError> {
    let Some(p) = p else { return Ok(Value::Null) };
    let selected: Option<String> = c
        .query_row(
            "SELECT seat_id FROM share_plan_changes WHERE subscription_id=?1",
            params![s.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_db("scheduled plan"))?;
    let mut options = Vec::new();
    if p.auto_renew
        && matches!(
            s.status.as_str(),
            SUB_ACTIVE_PREPAID | SUB_BILLING_SUSPENDED
        )
        && contract_policy(s)?.token_period == ShareTokenPeriod::BillingMonth
        && v2(c, &s.id)?
        && supported(c, &s.share_id)?
        && !blocked(c, &p.contract)?
    {
        let mut q=c.prepare("SELECT a.id,a.offer_revision,a.cycle_price_minor,a.token_limit,a.value_limit_usd_micros,a.parallel_limit,a.plan_json FROM share_market_seats a
            JOIN share_market_listings l ON a.listing_id=l.id AND l.status='active'
            JOIN share_termination_contract_terms t ON t.contract_id=?2 AND t.early_termination=a.early_termination
            WHERE a.listing_id=?1 AND a.retired_at IS NULL AND a.current_subscription_id IS NULL
              AND (a.status='available' OR (a.id=?3 AND a.status='reserved')) AND a.cycle_price_minor IS NOT NULL AND a.token_period_json=?4
              AND (a.value_limit_usd_micros IS NULL)=(?5 IS NULL) AND a.value_tariff_policy_id IS ?6
              AND a.currency='USD' ORDER BY a.position").map_err(map_db("list alternative plans"))?;
        for row in q
            .query_map(
                params![
                    s.listing_id,
                    p.contract,
                    selected,
                    s.token_period_json,
                    s.value_limit_usd_micros,
                    s.value_tariff_policy_id
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<u32>>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .map_err(map_db("plan choices"))?
        {
            let (id, revision, price, tokens, usd, cap, raw) =
                row.map_err(map_db("alternative plan"))?;
            let terms = crate::share_market_termination::seat_policy_tx(c, &id)?;
            let compatible: bool = c
                .query_row(
                    "SELECT rate_bps=?2 FROM share_termination_contract_terms WHERE contract_id=?1",
                    params![p.contract, terms.rate_bps],
                    |r| r.get(0),
                )
                .map_err(map_db("compare termination policy"))?;
            if !compatible
                || (s.token_limit == tokens
                    && s.value_limit_usd_micros == usd
                    && s.parallel_limit == cap.map(i64::from)
                    && s.cycle_price_minor == Some(price))
            {
                continue;
            }
            let plan: Plan = serde_json::from_str(&raw).unwrap_or_default();
            options.push(json!({"id":id,"revision":revision,"price":price,"tokens":tokens,"usd":usd,"parallel":parallel(cap,usd.is_some(),global_limit(c,&s.share_id)?),"plan":plan}));
        }
    }
    Ok(json!({"selected":selected,"options":options}))
}

async fn change(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<Change>,
) -> Result<Json<Value>, AppError> {
    let user = require_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_db("schedule Share plan"))?;
    change_tx(&tx, &user, &id, &b)?;
    tx.commit().map_err(map_db("schedule plan change"))?;
    Ok(Json(json!({"ok":true})))
}

pub(super) fn change_tx(
    tx: &Connection,
    user: &AuthSession,
    id: &str,
    b: &Change,
) -> Result<(), AppError> {
    let s = owned(tx, user, &id)?;
    let p = period(tx, &id)?
        .filter(|p| p.id == b.period_id && p.end_ms > Utc::now().timestamp_millis())
        .ok_or_else(|| AppError::Conflict("paid month changed".into()))?;
    tx.execute(
        "DELETE FROM share_plan_changes WHERE subscription_id=?1",
        params![id],
    )
    .map_err(map_db("release previous plan"))?;
    let now = Utc::now().to_rfc3339();
    if let Some(seat) = &b.seat_id {
        let choices = change_view(tx, &s, &Some(p))?;
        if !choices["options"].as_array().is_some_and(|opts| {
            opts.iter()
                .any(|o| o["id"] == *seat && o["revision"].as_i64() == b.revision)
        }) {
            return Err(AppError::Conflict("target plan changed".into()));
        }
        tx.execute(
            "INSERT INTO share_plan_changes VALUES(?1,?2,?3,?4,?5)",
            params![id, seat, b.revision, b.period_id, now],
        )
        .map_err(map_db("save plan change"))?;
        if tx.execute("UPDATE share_market_seats SET status='reserved' WHERE id=?1 AND status='available' AND current_subscription_id IS NULL",params![seat]).map_err(map_db("reserve next plan"))?!=1{return Err(AppError::Conflict("plan sold out".into()))}
    }
    tx.execute(
        "UPDATE share_market_subscriptions SET updated_at=?2 WHERE id=?1",
        params![id, now],
    )
    .map_err(map_db("refresh scheduled renewal"))?;
    event_tx(
        tx,
        Some(&s.listing_id),
        Some(&s.seat_id),
        Some(id),
        Some(user),
        "plan_change",
        json!({"targetSeatId":b.seat_id,"offerRevision":b.revision}),
        &now,
    )?;
    Ok(())
}

pub(crate) enum RenewalPrice {
    Ready(i64),
    /// Nothing is wrong with the terms; ask again on the next pass.
    Wait,
    Invalid,
}

/// How long an unpaid month may wait for the service to recover before a
/// scheduled plan change ends the rental.
const RENEWAL_WAIT_HOURS: i64 = 24;

/// Validate a reservation again inside the wallet transaction. Never charge
/// the old price or fall back to the old plan after a failed switch.
pub(crate) fn renewal_price(
    c: &Connection,
    contract: &str,
    price: i64,
    now: DateTime<Utc>,
) -> Result<RenewalPrice, AppError> {
    let row=c.query_row("SELECT x.subscription_id,x.seat_id,x.offer_revision,x.period_id FROM share_plan_changes x JOIN market_platform_contracts c ON c.product_ref=x.subscription_id AND c.product_kind='share' WHERE c.id=?1",params![contract],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?))).optional().map_err(map_db("check scheduled renewal"))?;
    let Some((id, target, revision, period)) = row else {
        return Ok(RenewalPrice::Ready(price));
    };
    let Some(s) = subscription_record(c, &id)? else {
        return Ok(RenewalPrice::Invalid);
    };
    // A funding suspension temporarily removes the grant. Keep the reserved
    // seat until the revoke is acknowledged, even if funds arrive meanwhile.
    if s.status == SUB_BILLING_SUSPEND_PENDING {
        return Ok(RenewalPrice::Wait);
    }
    let boundary:Option<(String,String)>=c.query_row("SELECT c.status,p.period_end FROM market_platform_contracts c JOIN market_platform_periods p ON p.contract_id=c.id AND p.sequence=c.current_period_sequence WHERE c.id=?1 AND p.id=?2 AND c.renewal_policy='automatic'",params![contract,period],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(map_db("check selected billing period"))?;
    let Some((status, ended)) = boundary else {
        return Ok(RenewalPrice::Invalid);
    };
    // An unfinished control reply or a short outage says nothing about the
    // chosen plan. Charge once it clears: the new month starts at that moment.
    // A suspended contract is already bounded by the suspension deadline.
    if s.has_active_control_work
        || !supported(c, &s.share_id)?
        || service_health(c, &s, now)?.is_some()
    {
        let waiting = status == "suspended"
            || now - parse_time(&ended)? < Duration::hours(RENEWAL_WAIT_HOURS);
        return Ok(if waiting {
            RenewalPrice::Wait
        } else {
            RenewalPrice::Invalid
        });
    }
    let p = Period {
        id: period,
        contract: contract.into(),
        start_ms: 0,
        end_ms: 0,
        auto_renew: true,
    };
    let options = change_view(c, &s, &Some(p))?;
    let Some(next) = options["options"]
        .as_array()
        .and_then(|a| {
            a.iter()
                .find(|o| o["id"] == target && o["revision"].as_i64() == Some(revision))
        })
        .and_then(|o| o["price"].as_i64())
    else {
        return Ok(RenewalPrice::Invalid);
    };
    if !crate::market_access::market_eligibility_tx(
        c,
        &s.owner_user_id,
        &s.renter_user_id,
        &s.renter_email,
        crate::market_access::PRODUCT_SHARE,
        Some(next),
        Some("USD"),
    )?
    .allowed
    {
        return Ok(RenewalPrice::Invalid);
    }
    Ok(RenewalPrice::Ready(next))
}
pub(crate) fn renew(
    c: &Connection,
    contract: &str,
    reset: bool,
    start: &str,
    now: &str,
) -> Result<(), AppError> {
    let row=c.query_row("SELECT s.id,s.seat_id,x.seat_id FROM share_market_subscriptions s JOIN market_platform_contracts c ON c.product_ref=s.id AND c.product_kind='share' LEFT JOIN share_plan_changes x ON x.subscription_id=s.id WHERE c.id=?1 AND s.rental_v2=1 AND json_extract(s.token_period_json,'$')='billingMonth'",params![contract],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?))).optional().map_err(map_db("read renewing subscription"))?;
    let Some((id, old, next)) = row else {
        return Ok(());
    };
    if next.is_none() && !reset {
        return Ok(());
    }
    if let Some(target) = next {
        let n=c.execute("UPDATE share_market_seats SET status='occupied',current_subscription_id=?2,updated_at=?3 WHERE id=?1 AND status='reserved' AND current_subscription_id IS NULL",params![target,id,now]).map_err(map_db("activate reserved plan"))?;
        if n != 1 {
            return Err(AppError::Conflict(
                "reserved plan no longer available".into(),
            ));
        }
        c.execute("UPDATE share_market_seats SET status='available',current_subscription_id=NULL,updated_at=?3 WHERE id=?1 AND current_subscription_id=?2",params![old,id,now]).map_err(map_db("return previous plan"))?;
        c.execute("UPDATE share_market_subscriptions SET (seat_id,parallel_limit,token_limit,value_limit_usd_micros,offer_revision,cycle_price_minor,plan_json)=(SELECT id,parallel_limit,token_limit,value_limit_usd_micros,offer_revision,cycle_price_minor,plan_json FROM share_market_seats WHERE id=?1) WHERE id=?2",params![target,id]).map_err(map_db("switch paid plan"))?;
        c.execute("UPDATE market_platform_contracts SET cycle_price_minor=(SELECT cycle_price_minor FROM share_market_seats WHERE id=?1) WHERE id=?2",params![target,contract]).map_err(map_db("switch monthly price"))?;
        c.execute(
            "DELETE FROM share_plan_changes WHERE subscription_id=?1",
            params![id],
        )
        .map_err(map_db("finish plan switch"))?;
        event_tx(
            c,
            None,
            Some(&target),
            Some(&id),
            None,
            "plan_changed",
            json!({"previousSeat":old,"seat":target}),
            now,
        )?;
    }
    if reset {
        c.execute(
            "UPDATE share_market_subscriptions SET quota_anchor=?2 WHERE id=?1",
            params![id, start],
        )
        .map_err(map_db("reset paid quota anchor"))?;
    }
    let s = subscription_record(c, &id)?
        .ok_or_else(|| AppError::Conflict("missing renewing Share".into()))?;
    if s.status == SUB_ACTIVE_PREPAID {
        enqueue_control_operation_tx(
            c,
            &s.share_id,
            &id,
            &s.entitlement_id,
            "upsert",
            &s.renter_email,
            Some(&contract_policy(&s)?),
            now,
        )?;
        c.execute("UPDATE share_market_subscriptions SET status='billing_resume_pending',updated_at=?2 WHERE id=?1",params![id,now]).map_err(map_db("refresh paid allowance"))?;
    }
    Ok(())
}
#[derive(Deserialize)]
struct StopRenewal {
    blocked: bool,
}
async fn stop_renewal(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<StopRenewal>,
) -> Result<Json<Value>, AppError> {
    let user = require_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_db("change seller renewal"))?;
    let now = Utc::now().to_rfc3339();
    if tx.execute("UPDATE share_market_subscriptions SET renewal_blocked=?2 WHERE id=?1 AND owner_user_id=?3 AND cycle_price_minor IS NOT NULL AND status='active_prepaid'",params![id,b.blocked,user.user_id]).map_err(map_db("block renewal"))?!=1{return Err(AppError::NotFound("Share rental not found".into()))}
    if b.blocked {
        tx.execute("UPDATE market_platform_contracts SET renewal_policy='manual',updated_at=?2 WHERE product_kind='share' AND product_ref=?1",params![id,now]).map_err(map_db("end renewal"))?;
    }
    event_tx(
        &tx,
        None,
        None,
        Some(&id),
        Some(&user),
        "seller_renewal_policy",
        json!({"blocked":b.blocked}),
        &now,
    )?;
    tx.commit().map_err(map_db("commit seller renewal"))?;
    Ok(Json(json!({"ok":true})))
}

pub(super) fn notify(
    c: &Connection,
    s: &SubscriptionRecord,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    if s.status != SUB_ACTIVE_PREPAID || !v2(c, &s.id)? || base(s).is_none() {
        return Ok(());
    }
    let Some(p) = period(c, &s.id)? else {
        return Ok(());
    };
    let Some((used, pending, at, start, _)) = consumption(c, s, now)? else {
        return Ok(());
    };
    if pending > 0 || !(0..=300000).contains(&(now.timestamp_millis() - at)) {
        return Ok(());
    }
    let cap = base(s).unwrap_or_default();
    if used < cap - cap / 5 {
        return Ok(());
    }
    let has_pack:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM share_addon_orders WHERE period_id=?1 AND (status='pending' OR (status='active' AND amount!=used)))",params![p.id],|r|r.get(0)).map_err(map_db("check usable packs"))?;
    if has_pack {
        return Ok(());
    }
    let key = format!("{}-{}", p.id, start.unwrap_or_default());
    let kind = if used >= cap {
        "share_quota_exhausted"
    } else {
        "share_quota_low"
    };
    let date = now.to_rfc3339();
    if c.execute(
        "INSERT OR IGNORE INTO share_rental_alerts VALUES(?1,?2,?3,?4)",
        params![s.id, key, kind, date],
    )
    .map_err(map_db("deduplicate Share quota notice"))?
        == 1
    {
        if let Err(err) = crate::market_notifications::enqueue_user_notification_tx(
            c,
            "buyer",
            &s.renter_user_id,
            kind,
            "share_subscription",
            &s.id,
            &format!("{}:{key}:{kind}", s.id),
            json!({"share":s.subdomain,"subscriptionId":s.id}),
            &date,
        ) {
            c.execute("DELETE FROM share_rental_alerts WHERE subscription_id=?1 AND window_id=?2 AND kind=?3",params![s.id,key,kind]).map_err(map_db("retry failed quota notice"))?;
            return Err(err);
        }
    }
    Ok(())
}

/// Sum each ledger separately. Joining periods to orders and slices directly
/// would multiply revenue for customers with multiple purchases.
pub(super) fn seller_stats(c: &Connection, listing: &str) -> Result<Value, AppError> {
    c.query_row("WITH leases AS (SELECT id FROM share_market_subscriptions WHERE listing_id=?1),
        contracts AS (SELECT id FROM market_platform_contracts WHERE product_kind='share' AND product_ref IN leases),
        addons AS (SELECT * FROM share_addon_orders WHERE subscription_id IN leases AND status IN ('active','settled')),
        lots AS (SELECT l.* FROM market_provider_earning_lots l JOIN market_delivery_slices d ON d.id=l.delivery_slice_id WHERE d.contract_id IN contracts)
        SELECT (SELECT COUNT(*) FROM market_platform_periods WHERE contract_id IN contracts),
            (SELECT COUNT(*) FROM addons),
            (SELECT COALESCE(SUM(price_minor),0) FROM addons),
            (SELECT COALESCE(SUM(refunded_units),0) FROM addons)+(SELECT COALESCE(SUM(refunded_units),0) FROM market_platform_periods WHERE contract_id IN contracts),
            (SELECT COALESCE(SUM(amount_units-reversed_units),0) FROM lots),
            (SELECT COALESCE(SUM(commission_units-commission_reversed_units),0) FROM lots)",
        params![listing],|row|Ok(json!({
            "months":row.get::<_,i64>(0)?,"packs":row.get::<_,i64>(1)?,"packSalesMinor":row.get::<_,i64>(2)?,
            "refundUnits":row.get::<_,i64>(3)?.to_string(),"deliveredUnits":row.get::<_,i64>(4)?.to_string(),
            "commissionUnits":row.get::<_,i64>(5)?.to_string()
        }))).map_err(map_db("read Share seller summary"))
}

/// Never release a dispatched purchase based only on a timeout. An operation
/// with zero attempts is known not to have reached the Client.
pub(super) fn expire_undispatched(c: &Connection, now: DateTime<Utc>) -> Result<(), AppError> {
    let ids=c.prepare("SELECT a.operation_id FROM share_addon_orders a JOIN share_control_operations op ON op.id=a.operation_id
        WHERE a.status='pending' AND op.attempts=0 AND (a.end_ms<=?1 OR op.status='rejected') LIMIT 100")
        .map_err(map_db("prepare expired packs"))?.query_map(params![now.timestamp_millis()],|r|r.get::<_,String>(0))
        .map_err(map_db("query expired packs"))?.collect::<Result<Vec<_>,_>>().map_err(map_db("read expired packs"))?;
    let at = now.to_rfc3339();
    for id in ids {
        c.execute("UPDATE share_control_operations SET status='rejected',last_error_code='addon_expired',updated_at=?2 WHERE id=?1 AND status='pending'",params![id,at]).map_err(map_db("expire add-on operation"))?;
        reject(c, &id, &at)?;
    }
    Ok(())
}
