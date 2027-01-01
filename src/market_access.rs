use std::collections::HashMap;

use crate::db::{Connection, OptionalExtension, TransactionBehavior, params};
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ServerState;
use crate::error::AppError;
#[cfg(test)]
use crate::models::AuthSession;
use crate::store::AppStore;

pub const PRODUCT_SHARE: &str = "share";
pub const PRODUCT_CLIENT_HOST: &str = "client_host";
pub const PRICING_FREE: &str = "free";
pub const PRICING_PAID: &str = "paid";
pub const MODE_WHITELIST: &str = "whitelist";
pub const MODE_BLACKLIST: &str = "blacklist";
pub const DECISION_INHERIT: &str = "inherit";
pub const DECISION_ALLOW: &str = "allow";
pub const DECISION_DENY: &str = "deny";
pub const ACCESS_REQUEST_REQUESTED: &str = "requested";
pub const ACCESS_REQUEST_APPROVED: &str = "approved";
pub const ACCESS_REQUEST_REJECTED: &str = "rejected";
pub const ACCESS_REQUEST_CANCELLED: &str = "cancelled";
pub const TARGET_SHARE_SEAT: &str = "share_seat";
const TARGET_DAILY_OFFER: &str = "share_daily_offer";
const TARGET_DAILY_POOL: &str = "share_daily_pool";
pub const TARGET_CLIENT_HOST: &str = "client_host";
pub const ERROR_MARKET_ACCESS_REQUIRED: &str = "MARKET_ACCESS_REQUIRED";

const ACCESS_REQUEST_REAPPLY_COOLDOWN_HOURS: i64 = 24;

#[derive(Debug, Clone)]
pub struct MarketAccessActor {
    pub user_id: String,
    pub email: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessPolicyView {
    pub product_kind: String,
    pub pricing_kind: String,
    pub mode: String,
    pub revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_acknowledged_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CounterpartyAccessRuleView {
    pub product_kind: String,
    pub pricing_kind: String,
    pub decision: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CounterpartyView {
    pub id: String,
    pub buyer_email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buyer_user_id: Option<String>,
    pub status: String,
    pub revision: i64,
    pub access_rules: Vec<CounterpartyAccessRuleView>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessRequestView {
    pub id: String,
    pub supplier_user_id: String,
    pub supplier_email: String,
    pub buyer_user_id: String,
    pub buyer_email: String,
    pub product_kind: String,
    pub pricing_kind: String,
    pub target_kind: String,
    pub target_id: String,
    pub target_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_rate_minor: Option<i64>,
    pub pricing_model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle_price_minor: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billing_interval: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub status: String,
    pub revision: i64,
    pub requested_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_by_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessRequestSummaryView {
    pub id: String,
    pub status: String,
    pub revision: i64,
    pub requested_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketEligibilityView {
    pub allowed: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<AccessRequestSummaryView>,
}

impl MarketEligibilityView {
    pub(crate) fn allowed() -> Self {
        Self {
            allowed: true,
            status: "allowed".into(),
            request: None,
        }
    }

    pub(crate) fn login_required() -> Self {
        Self {
            allowed: false,
            status: "login_required".into(),
            request: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketAccessDashboardView {
    pub show_free_share: bool,
    pub show_old_seat_warning: bool,
    pub policies: Vec<AccessPolicyView>,
    pub counterparties: Vec<CounterpartyView>,
    pub access_requests: Vec<AccessRequestView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketAccessInboxSummaryView {
    pub pending_requests: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CreateAccessRequest {
    pub(crate) target_kind: String,
    pub(crate) target_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResolveAccessRequest {
    expected_revision: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApproveAccessRequest {
    expected_revision: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RejectAccessRequest {
    expected_revision: i64,
    reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UpdatePolicyRequest {
    pub(crate) mode: String,
    #[serde(default)]
    pub(crate) risk_acknowledged: bool,
    pub(crate) expected_revision: i64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessRuleInput {
    pub product_kind: String,
    pub pricing_kind: String,
    pub decision: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpsertCounterpartyRequest {
    email: String,
    #[serde(default)]
    access_rules: Vec<AccessRuleInput>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateCounterpartyRequest {
    #[serde(default)]
    access_rules: Vec<AccessRuleInput>,
    #[serde(default)]
    status: Option<String>,
    expected_revision: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BatchCounterpartyUpdate {
    id: String,
    expected_revision: i64,
    #[serde(default)]
    access_rules: Vec<AccessRuleInput>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BatchCounterpartyUpdateRequest {
    updates: Vec<BatchCounterpartyUpdate>,
}

pub fn router() -> Router<ServerState> {
    Router::new()
        .route("/v1/market-access/dashboard", get(get_dashboard))
        .route("/v1/market-access/inbox-summary", get(get_inbox_summary))
        .route(
            "/v1/market-access/policies/:product_kind/:pricing_kind",
            put(update_policy),
        )
        .route(
            "/v1/market-access/counterparties",
            post(upsert_counterparty),
        )
        .route(
            "/v1/market-access/counterparties/batch",
            put(update_counterparties_batch),
        )
        .route(
            "/v1/market-access/counterparties/:id",
            put(update_counterparty),
        )
        .route("/v1/market-access/requests", post(create_access_request))
        .route(
            "/v1/market-access/requests/:id/approve",
            post(approve_access_request),
        )
        .route(
            "/v1/market-access/requests/:id/reject",
            post(reject_access_request),
        )
        .route(
            "/v1/market-access/requests/:id/cancel",
            post(cancel_access_request),
        )
}

fn map_db(context: &'static str) -> impl FnOnce(crate::db::Error) -> AppError {
    move |error| AppError::Internal(format!("{context} failed: {error}"))
}

fn normalize_product_kind(value: &str) -> Result<String, AppError> {
    match value.trim().to_ascii_lowercase().as_str() {
        PRODUCT_SHARE => Ok(PRODUCT_SHARE.into()),
        PRODUCT_CLIENT_HOST => Ok(PRODUCT_CLIENT_HOST.into()),
        _ => Err(AppError::BadRequest(
            "productKind must be share or client_host".into(),
        )),
    }
}

fn normalize_pricing_kind(value: &str) -> Result<String, AppError> {
    match value.trim().to_ascii_lowercase().as_str() {
        PRICING_FREE => Ok(PRICING_FREE.into()),
        PRICING_PAID => Ok(PRICING_PAID.into()),
        _ => Err(AppError::BadRequest(
            "pricingKind must be free or paid".into(),
        )),
    }
}

fn default_access_mode(product_kind: &str, pricing_kind: &str) -> &'static str {
    if pricing_kind == PRICING_FREE || product_kind == PRODUCT_CLIENT_HOST {
        MODE_BLACKLIST
    } else {
        MODE_WHITELIST
    }
}

pub(crate) fn pricing_kind_for_rate(daily_rate_minor: Option<i64>) -> &'static str {
    if daily_rate_minor.is_some() {
        PRICING_PAID
    } else {
        PRICING_FREE
    }
}

fn normalize_mode(value: &str) -> Result<String, AppError> {
    match value.trim().to_ascii_lowercase().as_str() {
        MODE_WHITELIST => Ok(MODE_WHITELIST.into()),
        MODE_BLACKLIST => Ok(MODE_BLACKLIST.into()),
        _ => Err(AppError::BadRequest(
            "mode must be whitelist or blacklist".into(),
        )),
    }
}

fn validate_policy_transition(
    current_mode: &str,
    requested_mode: &str,
    risk_acknowledged: bool,
) -> Result<(), AppError> {
    if current_mode != requested_mode && requested_mode == MODE_BLACKLIST && !risk_acknowledged {
        return Err(AppError::BadRequest(
            "switching to blacklist mode requires riskAcknowledged=true".into(),
        ));
    }
    Ok(())
}

fn normalize_decision(value: &str) -> Result<String, AppError> {
    match value.trim().to_ascii_lowercase().as_str() {
        DECISION_INHERIT => Ok(DECISION_INHERIT.into()),
        DECISION_ALLOW => Ok(DECISION_ALLOW.into()),
        DECISION_DENY => Ok(DECISION_DENY.into()),
        _ => Err(AppError::BadRequest(
            "decision must be inherit, allow, or deny".into(),
        )),
    }
}

fn normalize_email(value: &str) -> Result<String, AppError> {
    let email = value.trim().to_ascii_lowercase();
    if !crate::notifications::is_basic_email(&email) {
        return Err(AppError::BadRequest("invalid account email".into()));
    }
    Ok(email)
}

fn clean_resolution_note(value: &str) -> Result<String, AppError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::BadRequest("rejection reason is required".into()));
    }
    if value.len() > 2_000
        || value
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(AppError::BadRequest(
            "rejection reason must be at most 2000 characters".into(),
        ));
    }
    Ok(value.to_string())
}

async fn require_actor(
    state: &ServerState,
    headers: &HeaderMap,
    required_scope: &str,
) -> Result<MarketAccessActor, AppError> {
    if let Some(session) = crate::api::resolve_router_session(state, headers).await? {
        return Ok(MarketAccessActor {
            user_id: session.user_id,
            email: session.email,
        });
    }
    let token = crate::api::extract_router_api_token(headers)
        .ok_or_else(|| AppError::Unauthorized("authenticated user token required".into()))?;
    let principal = state
        .store
        .resolve_user_api_token(token, required_scope)
        .await?
        .ok_or_else(|| AppError::Unauthorized("invalid user api token".into()))?;
    Ok(MarketAccessActor {
        user_id: principal.user_id,
        email: principal.email,
    })
}

fn record_event_tx(
    tx: &Connection,
    supplier_user_id: &str,
    counterparty_id: Option<&str>,
    actor_user_id: &str,
    event_type: &str,
    detail: serde_json::Value,
    now: &str,
) -> Result<(), AppError> {
    tx.execute(
        "INSERT INTO market_access_events (
            id, supplier_user_id, counterparty_id, actor_user_id,
            event_type, detail_json, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            Uuid::new_v4().to_string(),
            supplier_user_id,
            counterparty_id,
            actor_user_id,
            event_type,
            detail.to_string(),
            now,
        ],
    )
    .map_err(map_db("record market access event"))?;
    Ok(())
}

fn query_value(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn access_request_link(
    audience: &str,
    request: &AccessRequestView,
    offer: Option<(i64, bool)>,
) -> String {
    let id = query_value(&request.target_id);
    if request.product_kind == PRODUCT_CLIENT_HOST {
        if audience == "provider" {
            "/client-market/?view=selling".into()
        } else {
            format!("/client-market/?focus={id}")
        }
    } else if audience == "provider" {
        format!(
            "/account/provider-settings/?tab=access#access-request-{}",
            query_value(&request.id)
        )
    } else if request.target_kind == TARGET_DAILY_POOL {
        format!("/share-market/?view=pools&pool={id}")
    } else if let Some((daily, whole)) = offer {
        if whole {
            format!("/share-market/?offer={id}&whole=1")
        } else {
            format!("/share-market/?offer={id}&dailyUsd={daily}")
        }
    } else {
        format!(
            "/share-market/?focus={}",
            query_value(&request.target_label)
        )
    }
}

/// An approval records the seller's decision. It does not reserve stock.
pub(crate) fn approved_rental_tx(
    c: &Connection,
    user: &str,
    p: &serde_json::Value,
    ts: i64,
) -> Option<bool> {
    let target = p["targetKind"].as_str()?;
    let id = p["targetId"].as_str().filter(|id| !id.is_empty())?;
    match target {
        TARGET_CLIENT_HOST => {
            if crate::market_payments::rentals_paused_tx(c).ok()? {
                return Some(false);
            }
            c.batch_scalar(crate::db::By::Client,
                "SELECT availability='available' FROM online_client_supply WHERE installation_id=?1",
                params![id]).ok()
        }
        TARGET_DAILY_OFFER | TARGET_DAILY_POOL => {
            let buyer = crate::share_daily::orders::Buyer {
                id: user.to_owned(),
                email: c
                    .cached_row(
                        "SELECT email_normalized FROM users WHERE id=?1",
                        params![user],
                        |r| r.get(0),
                    )
                    .ok()?,
            };
            let check = if target == TARGET_DAILY_OFFER {
                crate::share_daily::orders::can_rent
            } else {
                crate::share_daily::can_join
            };
            match check(c, &buyer, id, ts) {
                Ok(available) => Some(available),
                Err(AppError::Coded { .. }) => Some(false),
                Err(_) => None,
            }
        }
        _ => None,
    }
}

fn access_request_payload(
    tx: &Connection,
    audience: &str,
    request: &AccessRequestView,
    resolution_note: Option<&str>,
) -> Result<serde_json::Value, AppError> {
    // Keep the original destination even after the seller closes the offer.
    let offer = if request.target_kind == TARGET_DAILY_OFFER {
        Some(tx.query_row(
            "SELECT CASE WHEN o.whole THEN o.min_daily_usd
                         ELSE max(p.min_daily_usd,coalesce(o.min_daily_usd,0)) END,
                    coalesce(o.whole,0)
             FROM share_daily_policy p LEFT JOIN share_daily_offers o ON o.id=?1 WHERE p.id=1",
            params![request.target_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    } else {
        None
    };
    let mut payload = serde_json::json!({
        "link": access_request_link(audience, request, offer),
        "requestId": request.id,
        "productKind": request.product_kind,
        "pricingKind": request.pricing_kind,
        "targetKind": request.target_kind,
        "targetId": request.target_id,
        "targetLabel": request.target_label,
        "buyerEmail": request.buyer_email,
        "supplierEmail": request.supplier_email,
        "pricingModel": request.pricing_model,
        "dailyRateMinor": request.daily_rate_minor,
        "cyclePriceMinor": request.cycle_price_minor,
        "billingInterval": request.billing_interval,
        "currency": request.currency,
    });
    if let Some((daily, whole)) = offer {
        payload["dailyUsd"] = daily.into();
        payload["whole"] = whole.into();
    }
    if let Some(reason) = resolution_note {
        payload["reason"] = serde_json::json!(reason);
    }
    Ok(payload)
}

fn enqueue_access_resolution_notification_tx(
    tx: &Connection,
    request: &AccessRequestView,
    status: &str,
    resolution_note: Option<&str>,
    now: &str,
) -> Result<(), AppError> {
    let event_kind = match status {
        ACCESS_REQUEST_APPROVED => "market_access_approved",
        ACCESS_REQUEST_REJECTED => "market_access_rejected",
        _ => {
            return Err(AppError::Internal(
                "unsupported market access notification status".into(),
            ));
        }
    };
    let payload = access_request_payload(tx, "buyer", request, resolution_note)?;
    crate::market_notifications::enqueue_user_notification_tx(
        tx,
        "buyer",
        &request.buyer_user_id,
        event_kind,
        "market_access_request",
        &request.id,
        &format!("market_access:{}:{status}", request.id),
        payload,
        now,
    )
}

fn enqueue_opened_access_notification_tx(
    tx: &Connection,
    request: &AccessRequestView,
    now: &str,
) -> Result<(), AppError> {
    let mut payload = access_request_payload(tx, "buyer", request, None)?;
    payload["opened"] = serde_json::json!(true);
    crate::market_notifications::enqueue_user_notification_tx(
        tx,
        "buyer",
        &request.buyer_user_id,
        "market_access_approved",
        "market_access_request",
        &request.id,
        &format!("market_access:{}:opened", request.id),
        payload,
        now,
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_matching_access_requests_tx(
    tx: &Connection,
    supplier_user_id: &str,
    buyer_user_id: Option<&str>,
    buyer_email: &str,
    product_kind: &str,
    pricing_kind: &str,
    status: &str,
    actor_user_id: &str,
    reason: &str,
    now: &str,
) -> Result<usize, AppError> {
    if !matches!(status, ACCESS_REQUEST_APPROVED | ACCESS_REQUEST_CANCELLED) {
        return Err(AppError::Internal(
            "unsupported automatic market access request resolution".into(),
        ));
    }
    let buyer_email = normalize_email(buyer_email)?;
    let product_kind = normalize_product_kind(product_kind)?;
    let pricing_kind = normalize_pricing_kind(pricing_kind)?;
    let ids = tx
        .prepare(
            "SELECT id FROM market_access_requests
             WHERE supplier_user_id = ?1 AND status = 'requested'
               AND product_kind = ?4 AND pricing_kind = ?5
               AND ((?2 IS NOT NULL AND buyer_user_id = ?2) OR buyer_email = ?3)",
        )
        .and_then(|mut statement| {
            statement
                .query_map(
                    params![
                        supplier_user_id,
                        buyer_user_id,
                        buyer_email,
                        product_kind,
                        pricing_kind
                    ],
                    |row| row.get::<_, String>(0),
                )?
                .collect::<crate::db::Result<Vec<_>>>()
        })
        .map_err(map_db("read matching market access requests"))?;
    let changed = tx
        .execute(
            "UPDATE market_access_requests
             SET status = ?6, revision = revision + 1, resolved_at = ?7,
                 resolved_by_user_id = ?8, resolution_reason = ?9
             WHERE supplier_user_id = ?1 AND status = 'requested'
               AND product_kind = ?4 AND pricing_kind = ?5
               AND ((?2 IS NOT NULL AND buyer_user_id = ?2) OR buyer_email = ?3)",
            params![
                supplier_user_id,
                buyer_user_id,
                buyer_email,
                product_kind,
                pricing_kind,
                status,
                now,
                actor_user_id,
                reason,
            ],
        )
        .map_err(map_db("resolve matching market access requests"))?;
    if status == ACCESS_REQUEST_APPROVED {
        for id in ids {
            let request = access_request_view_tx(tx, &id)?;
            enqueue_access_resolution_notification_tx(
                tx,
                &request,
                ACCESS_REQUEST_APPROVED,
                None,
                now,
            )?;
        }
    }
    Ok(changed)
}

fn policy_view_tx(
    conn: &Connection,
    supplier_user_id: &str,
    product_kind: &str,
    pricing_kind: &str,
    daily_sales: bool,
) -> Result<AccessPolicyView, AppError> {
    conn.query_row(
        "SELECT mode, revision, risk_acknowledged_at, updated_at
         FROM market_supplier_access_policies
         WHERE supplier_user_id = ?1 AND product_kind = ?2 AND pricing_kind = ?3",
        params![supplier_user_id, product_kind, pricing_kind],
        |row| {
            Ok(AccessPolicyView {
                product_kind: product_kind.to_string(),
                pricing_kind: pricing_kind.to_string(),
                mode: row.get(0)?,
                revision: row.get(1)?,
                risk_acknowledged_at: row.get(2)?,
                updated_at: row.get(3)?,
            })
        },
    )
    .optional()
    .map_err(map_db("read market access policy"))?
    .map(Ok)
    .unwrap_or_else(|| {
        Ok(AccessPolicyView {
            product_kind: product_kind.to_string(),
            pricing_kind: pricing_kind.to_string(),
            mode: if daily_sales && product_kind == PRODUCT_SHARE && pricing_kind == PRICING_PAID {
                MODE_BLACKLIST
            } else {
                default_access_mode(product_kind, pricing_kind)
            }
            .into(),
            revision: 0,
            risk_acknowledged_at: None,
            updated_at: String::new(),
        })
    })
}

fn counterparty_view_tx(conn: &Connection, id: &str) -> Result<CounterpartyView, AppError> {
    let mut view = conn
        .query_row(
            "SELECT id, buyer_email, buyer_user_id, status, revision, created_at, updated_at
             FROM market_counterparties WHERE id = ?1",
            params![id],
            |row| {
                Ok(CounterpartyView {
                    id: row.get(0)?,
                    buyer_email: row.get(1)?,
                    buyer_user_id: row.get(2)?,
                    status: row.get(3)?,
                    revision: row.get(4)?,
                    access_rules: Vec::new(),

                    created_at: row.get(5)?,
                    updated_at: row.get(6)?,
                })
            },
        )
        .optional()
        .map_err(map_db("read market counterparty"))?
        .ok_or_else(|| AppError::NotFound("market counterparty not found".into()))?;
    view.access_rules = conn
        .prepare(
            "SELECT product_kind, pricing_kind, decision FROM market_counterparty_access_rules
             WHERE counterparty_id = ?1 ORDER BY product_kind, pricing_kind",
        )
        .and_then(|mut statement| {
            statement
                .query_map(params![id], |row| {
                    Ok(CounterpartyAccessRuleView {
                        product_kind: row.get(0)?,
                        pricing_kind: row.get(1)?,
                        decision: row.get(2)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(map_db("read counterparty access rules"))?;
    Ok(view)
}

fn access_request_view_tx(conn: &Connection, id: &str) -> Result<AccessRequestView, AppError> {
    conn.query_row(
        "SELECT id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
                product_kind, pricing_kind, target_kind, target_id, target_label,
                daily_rate_minor, pricing_model, cycle_price_minor, billing_interval,
                currency, status, revision, requested_at, resolved_at,
                resolved_by_user_id, resolution_reason, resolution_note
         FROM market_access_requests WHERE id = ?1",
        params![id],
        |row| {
            Ok(AccessRequestView {
                id: row.get(0)?,
                supplier_user_id: row.get(1)?,
                supplier_email: row.get(2)?,
                buyer_user_id: row.get(3)?,
                buyer_email: row.get(4)?,
                product_kind: row.get(5)?,
                pricing_kind: row.get(6)?,
                target_kind: row.get(7)?,
                target_id: row.get(8)?,
                target_label: row.get(9)?,
                daily_rate_minor: row.get(10)?,
                pricing_model: row.get(11)?,
                cycle_price_minor: row.get(12)?,
                billing_interval: row.get(13)?,
                currency: row.get(14)?,
                status: row.get(15)?,
                revision: row.get(16)?,
                requested_at: row.get(17)?,
                resolved_at: row.get(18)?,
                resolved_by_user_id: row.get(19)?,
                resolution_reason: row.get(20)?,
                resolution_note: row.get(21)?,
            })
        },
    )
    .optional()
    .map_err(map_db("read market access request"))?
    .ok_or_else(|| AppError::NotFound("market access request not found".into()))
}

pub(crate) fn requested_access_request_tx(
    conn: &Connection,
    supplier_user_id: &str,
    buyer_user_id: &str,
    product_kind: &str,
    pricing_kind: &str,
) -> Result<Option<AccessRequestSummaryView>, AppError> {
    conn.batch_row(
        crate::db::By::Seller,
        "SELECT id, status, revision, requested_at,supplier_user_id FROM market_access_requests
         WHERE supplier_user_id IN (SELECT value FROM json_each(?1)) AND buyer_user_id = ?2
           AND product_kind = ?3 AND pricing_kind = ?4 AND status = 'requested'
         ORDER BY requested_at DESC",
        params![
            supplier_user_id,
            buyer_user_id,
            normalize_product_kind(product_kind)?,
            normalize_pricing_kind(pricing_kind)?,
        ],
        |row| {
            Ok(AccessRequestSummaryView {
                id: row.get(0)?,
                status: row.get(1)?,
                revision: row.get(2)?,
                requested_at: row.get(3)?,
            })
        },
    )
    .optional()
    .map_err(map_db("read requested market access application"))
}

impl AppStore {
    pub async fn market_access_dashboard(
        &self,
        actor: &MarketAccessActor,
    ) -> Result<MarketAccessDashboardView, AppError> {
        let conn = self.conn.lock().await;
        let daily_sales = crate::share_daily::policy(&conn)?.sales_enabled;
        let mut policies = Vec::with_capacity(4);
        for product in [PRODUCT_SHARE, PRODUCT_CLIENT_HOST] {
            for pricing in [PRICING_FREE, PRICING_PAID] {
                policies.push(policy_view_tx(
                    &conn,
                    &actor.user_id,
                    product,
                    pricing,
                    daily_sales,
                )?);
            }
        }
        let configured = |pricing: &str| {
            policies.iter().any(|p| {
                p.product_kind == PRODUCT_SHARE && p.pricing_kind == pricing && p.revision > 0
            })
        };
        let (has_seats, selling_seats): (bool, bool) = conn.query_row(
            "SELECT count(*) > 0, count(CASE WHEN status='active' THEN 1 END) > 0
             FROM share_market_listings WHERE owner_user_id=?1 AND deleted_at IS NULL",
            params![actor.user_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let show_old_seat_warning = daily_sales && selling_seats && !configured(PRICING_PAID);
        let mut show_free_share = !daily_sales || has_seats || configured(PRICING_FREE);

        let mut counterparties = conn
            .prepare(
                "SELECT id, buyer_email, buyer_user_id, status, revision, created_at, updated_at
                 FROM market_counterparties WHERE supplier_user_id = ?1
                 ORDER BY updated_at DESC, id",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![actor.user_id], |row| {
                        Ok(CounterpartyView {
                            id: row.get(0)?,
                            buyer_email: row.get(1)?,
                            buyer_user_id: row.get(2)?,
                            status: row.get(3)?,
                            revision: row.get(4)?,
                            access_rules: Vec::new(),

                            created_at: row.get(5)?,
                            updated_at: row.get(6)?,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(map_db("list market counterparties"))?;
        let mut access_rules = conn
            .prepare(
                "SELECT rule.counterparty_id, rule.product_kind,
                        rule.pricing_kind, rule.decision
                 FROM market_counterparty_access_rules rule
                 JOIN market_counterparties counterparty ON counterparty.id = rule.counterparty_id
                 WHERE counterparty.supplier_user_id = ?1
                 ORDER BY rule.counterparty_id, rule.product_kind, rule.pricing_kind",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![actor.user_id], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            CounterpartyAccessRuleView {
                                product_kind: row.get(1)?,
                                pricing_kind: row.get(2)?,
                                decision: row.get(3)?,
                            },
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(map_db("list market counterparty access rules"))?
            .into_iter()
            .fold(HashMap::<String, Vec<_>>::new(), |mut map, (id, rule)| {
                map.entry(id).or_default().push(rule);
                map
            });
        for counterparty in &mut counterparties {
            counterparty.access_rules = access_rules.remove(&counterparty.id).unwrap_or_default();
            show_free_share |= counterparty
                .access_rules
                .iter()
                .any(|r| r.product_kind == PRODUCT_SHARE && r.pricing_kind == PRICING_FREE);
        }

        let access_requests = conn
            .prepare(
                "SELECT id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
                        product_kind, pricing_kind, target_kind, target_id, target_label,
                        daily_rate_minor, pricing_model, cycle_price_minor, billing_interval,
                        currency, status, revision, requested_at, resolved_at,
                        resolved_by_user_id, resolution_reason, resolution_note
                 FROM market_access_requests
                 WHERE supplier_user_id = ?1 AND status = 'requested'
                 ORDER BY requested_at DESC, id",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![actor.user_id], |row| {
                        Ok(AccessRequestView {
                            id: row.get(0)?,
                            supplier_user_id: row.get(1)?,
                            supplier_email: row.get(2)?,
                            buyer_user_id: row.get(3)?,
                            buyer_email: row.get(4)?,
                            product_kind: row.get(5)?,
                            pricing_kind: row.get(6)?,
                            target_kind: row.get(7)?,
                            target_id: row.get(8)?,
                            target_label: row.get(9)?,
                            daily_rate_minor: row.get(10)?,
                            pricing_model: row.get(11)?,
                            cycle_price_minor: row.get(12)?,
                            billing_interval: row.get(13)?,
                            currency: row.get(14)?,
                            status: row.get(15)?,
                            revision: row.get(16)?,
                            requested_at: row.get(17)?,
                            resolved_at: row.get(18)?,
                            resolved_by_user_id: row.get(19)?,
                            resolution_reason: row.get(20)?,
                            resolution_note: row.get(21)?,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(map_db("list market access requests"))?;
        let mut actionable_requests = Vec::with_capacity(access_requests.len());
        for request in access_requests {
            if !product_access_allowed_tx(
                &conn,
                &request.supplier_user_id,
                &request.buyer_user_id,
                &request.buyer_email,
                &request.product_kind,
                &request.pricing_kind,
            )? {
                actionable_requests.push(request);
            }
        }
        let access_requests = actionable_requests;
        Ok(MarketAccessDashboardView {
            show_free_share,
            show_old_seat_warning,
            policies,
            counterparties,
            access_requests,
        })
    }
}

async fn get_dashboard(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<MarketAccessDashboardView>, AppError> {
    let actor = require_actor(&state, &headers, "market:access:read").await?;
    Ok(Json(state.store.market_access_dashboard(&actor).await?))
}

async fn get_inbox_summary(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<MarketAccessInboxSummaryView>, AppError> {
    let actor = require_actor(&state, &headers, "market:access:read").await?;
    let conn = state.store.conn.lock().await;
    let pending_requests = pending_requests_tx(&conn, &actor.user_id)?.len() as i64;
    Ok(Json(MarketAccessInboxSummaryView { pending_requests }))
}

// The inbox and bell both exclude requests the current policy already allows.
// Like relationship_for_buyer_tx, prefer a bound user over an email invitation.
pub(crate) fn pending_requests_tx(
    conn: &Connection,
    supplier: &str,
) -> Result<Vec<(String, bool, String)>, AppError> {
    let mut query = conn.prepare(
        "SELECT r.id,r.product_kind,r.pricing_kind,r.buyer_user_id,p.mode,
                coalesce(u.status,e.status),d.decision,
                CASE WHEN r.target_kind='share_seat' THEN h.subdomain ELSE r.target_label END
         FROM market_access_requests r
         LEFT JOIN market_supplier_access_policies p ON p.supplier_user_id=r.supplier_user_id
            AND p.product_kind=r.product_kind AND p.pricing_kind=r.pricing_kind
         LEFT JOIN market_counterparties u ON u.supplier_user_id=r.supplier_user_id AND u.buyer_user_id=r.buyer_user_id
         LEFT JOIN market_counterparties e ON u.id IS NULL AND e.supplier_user_id=r.supplier_user_id AND e.buyer_email=r.buyer_email
         LEFT JOIN market_counterparty_access_rules d ON d.counterparty_id=coalesce(u.id,e.id)
            AND d.product_kind=r.product_kind AND d.pricing_kind=r.pricing_kind
         LEFT JOIN shares h ON r.target_kind='share_seat' AND h.share_id=r.target_label
         WHERE r.supplier_user_id=?1 AND r.status='requested'")?;
    let mut pending = vec![];
    for row in query.query_map(params![supplier], |r| {
        let product: String = r.get(1)?;
        let pricing: String = r.get(2)?;
        let mode: Option<String> = r.get(4)?;
        let status: Option<String> = r.get(5)?;
        let decision: Option<String> = r.get(6)?;
        if !own_host(supplier, &r.get::<_, String>(3)?, &product)
            && !relationship_allows(
                mode.as_deref()
                    .unwrap_or_else(|| default_access_mode(&product, &pricing)),
                status.as_deref(),
                decision.as_deref(),
            )
        {
            return Ok(Some((
                r.get(0)?,
                product == PRODUCT_CLIENT_HOST,
                r.get::<_, Option<String>>(7)?.unwrap_or_default(),
            )));
        }
        Ok(None)
    })? {
        if let Some(request) = row? {
            pending.push(request);
        }
    }
    Ok(pending)
}

#[derive(Debug)]
struct ResolvedAccessTarget {
    supplier_user_id: String,
    supplier_email: String,
    product_kind: String,
    pricing_kind: String,
    target_kind: String,
    target_id: String,
    target_label: String,
    daily_rate_minor: Option<i64>,
    pricing_model: String,
    cycle_price_minor: Option<i64>,
    billing_interval: Option<String>,
    currency: Option<String>,
}

fn resolve_access_target_tx(
    conn: &Connection,
    target_kind: &str,
    target_id: &str,
    now_ms: i64,
) -> Result<ResolvedAccessTarget, AppError> {
    let target_kind = target_kind.trim().to_ascii_lowercase();
    let target_id = target_id.trim();
    if target_id.is_empty() {
        return Err(AppError::BadRequest("targetId is required".into()));
    }
    match target_kind.as_str() {
        TARGET_DAILY_OFFER | TARGET_DAILY_POOL => {
            let is_pool = target_kind == TARGET_DAILY_POOL;
            let (sql, args) = if is_pool {
                ("SELECT provider_user_id,provider_email,plan FROM share_daily_pools
                 WHERE id=?1 AND ((status='open' AND closes_ms>?2)
                               OR (status='reached' AND bind_by_ms>?2))",params![target_id, now_ms])
            } else {
                ("SELECT o.provider_user_id,o.provider_email,s.subdomain
                 FROM share_daily_offers o JOIN shares s ON s.share_id=o.share_id
                 WHERE o.id=?1 AND o.status='active'",params![target_id])
            };
            conn.query_row(sql, args, |row| {
                let name: String = row.get(2)?;
                Ok(ResolvedAccessTarget {
                    supplier_user_id: row.get(0)?,
                    supplier_email: row.get(1)?,
                    product_kind: PRODUCT_SHARE.into(),
                    pricing_kind: PRICING_PAID.into(),
                    target_kind: target_kind.clone(),
                    target_id: target_id.into(),
                    target_label: if is_pool { crate::share_daily::pool_name(&name).into() } else { name },
                    daily_rate_minor: None,
                    pricing_model: "daily_quota".into(),
                    cycle_price_minor: None,
                    billing_interval: None,
                    currency: None,
                })
            }).optional()?.ok_or_else(|| AppError::NotFound("Share listing not found".into()))
        }
        TARGET_SHARE_SEAT => conn
            .query_row(
                "SELECT listing.owner_user_id, listing.owner_email, listing.share_id,
                        seat.daily_rate_minor, seat.pricing_model,
                        seat.cycle_price_minor, seat.billing_interval,
                        CASE WHEN seat.daily_rate_minor IS NULL AND seat.cycle_price_minor IS NULL THEN NULL
                             ELSE COALESCE(NULLIF(TRIM(seat.currency), ''), 'USD') END
                 FROM share_market_seats seat
                 JOIN share_market_listings listing ON listing.id = seat.listing_id
                 WHERE seat.id = ?1 AND listing.deleted_at IS NULL
                   AND listing.status = 'active' AND seat.status = 'available'",
                params![target_id],
                |row| {
                    let daily_rate_minor = row.get::<_, Option<i64>>(3)?;
                    let cycle_price_minor = row.get::<_, Option<i64>>(5)?;
                    Ok(ResolvedAccessTarget {
                        supplier_user_id: row.get(0)?,
                        supplier_email: row.get(1)?,
                        product_kind: PRODUCT_SHARE.into(),
                        pricing_kind: pricing_kind_for_rate(
                            cycle_price_minor.or(daily_rate_minor),
                        )
                        .into(),
                        target_kind: TARGET_SHARE_SEAT.into(),
                        target_id: target_id.into(),
                        target_label: row.get(2)?,
                        daily_rate_minor,
                        pricing_model: row.get(4)?,
                        cycle_price_minor,
                        billing_interval: row.get(6)?,
                        currency: row
                            .get::<_, Option<String>>(7)?
                            .map(|value| value.to_ascii_uppercase()),
                    })
                },
            )
            .optional()
            .map_err(map_db("resolve Share seat access target"))?
            .ok_or_else(|| AppError::NotFound("Share seat not found".into())),
        TARGET_CLIENT_HOST => {
            let target = conn
                .query_row(
                    "SELECT l.seller_id,l.owner_email,t.subdomain,NULL,
                            CASE WHEN l.cycle_price_minor>0 THEN 'prepaid_calendar_month' ELSE 'free' END,
                            NULLIF(l.cycle_price_minor,0),CASE WHEN l.cycle_price_minor>0 THEN 'calendar_month' END,
                            CASE WHEN l.cycle_price_minor>0 THEN 'USD' END
                     FROM online_client_supply l JOIN installation_client_tunnels t ON t.installation_id=l.installation_id
                     WHERE l.installation_id=?1 AND l.availability='available'",
                    params![target_id],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, Option<i64>>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, Option<i64>>(5)?,
                            row.get::<_, Option<String>>(6)?,
                            row.get::<_, Option<String>>(7)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_db("resolve Client Host access target"))?
                .ok_or_else(|| AppError::NotFound("Client Host not found".into()))?;
            let supplier_user_id = target.0.ok_or_else(|| {
                AppError::Conflict("Client Host is not attached to a market Provider".into())
            })?;
            Ok(ResolvedAccessTarget {
                supplier_user_id,
                supplier_email: target.1,
                product_kind: PRODUCT_CLIENT_HOST.into(),
                pricing_kind: pricing_kind_for_rate(target.5.or(target.3)).into(),
                target_kind: TARGET_CLIENT_HOST.into(),
                target_id: target_id.into(),
                target_label: target.2,
                daily_rate_minor: target.3,
                pricing_model: target.4,
                cycle_price_minor: target.5,
                billing_interval: target.6,
                currency: target.7.map(|value| value.to_ascii_uppercase()),
            })
        }
        _ => Err(AppError::BadRequest(
            "unknown market access target".into(),
        )),
    }
}

pub(crate) fn create_access_request_tx(
    tx: &Connection,
    actor: &MarketAccessActor,
    input: &CreateAccessRequest,
    now: chrono::DateTime<Utc>,
) -> Result<AccessRequestView, AppError> {
    let target = resolve_access_target_tx(
        tx,
        &input.target_kind,
        &input.target_id,
        now.timestamp_millis(),
    )?;
    if target.supplier_user_id == actor.user_id {
        return Err(AppError::BadRequest(
            "cannot request access to your own market service".into(),
        ));
    }
    let allowed = if matches!(
        target.target_kind.as_str(),
        TARGET_DAILY_OFFER | TARGET_DAILY_POOL
    ) {
        listed_share_allowed_tx(tx, &target.supplier_user_id, &actor.user_id, &actor.email)?
    } else {
        product_access_allowed_tx(
            tx,
            &target.supplier_user_id,
            &actor.user_id,
            &actor.email,
            &target.product_kind,
            &target.pricing_kind,
        )?
    };
    if allowed {
        return Err(AppError::Conflict(
            "this account already has access to the requested market scope".into(),
        ));
    }
    if product_access_explicitly_blocked_tx(
        tx,
        &target.supplier_user_id,
        &actor.user_id,
        &actor.email,
        &target.product_kind,
        &target.pricing_kind,
    )? {
        return Err(AppError::Conflict(
            "the supplier has denied access to this market scope".into(),
        ));
    }
    if let Some(existing) = requested_access_request_tx(
        tx,
        &target.supplier_user_id,
        &actor.user_id,
        &target.product_kind,
        &target.pricing_kind,
    )? {
        return access_request_view_tx(tx, &existing.id);
    }
    if let Some(available_at) = reapply_at_tx(
        tx,
        &target.supplier_user_id,
        &actor.user_id,
        &target.product_kind,
        &target.pricing_kind,
    )? && available_at > now
    {
        return Err(AppError::RateLimited {
            message: "wait before submitting another access application to this supplier".into(),
            retry_after_secs: (available_at - now).num_seconds().max(1) as u64,
        });
    }
    let id = Uuid::new_v4().to_string();
    let requested_at = now.to_rfc3339();
    tx.execute(
        "INSERT INTO market_access_requests (
            id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
            product_kind, pricing_kind, target_kind, target_id, target_label,
            daily_rate_minor, pricing_model, cycle_price_minor, billing_interval,
            currency, status, revision, requested_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                   ?13, ?14, ?15, 'requested', 1, ?16)",
        params![
            id,
            target.supplier_user_id,
            normalize_email(&target.supplier_email)?,
            actor.user_id,
            normalize_email(&actor.email)?,
            target.product_kind,
            target.pricing_kind,
            target.target_kind,
            target.target_id,
            target.target_label,
            target.daily_rate_minor,
            target.pricing_model,
            target.cycle_price_minor,
            target.billing_interval,
            target.currency,
            requested_at,
        ],
    )
    .map_err(map_db("create market access application"))?;
    record_event_tx(
        tx,
        &target.supplier_user_id,
        None,
        &actor.user_id,
        "access_requested",
        serde_json::json!({
            "requestId": id,
            "buyerEmail": actor.email,
            "productKind": target.product_kind,
            "pricingKind": target.pricing_kind,
            "pricingModel": target.pricing_model,
            "cyclePriceMinor": target.cycle_price_minor,
            "targetKind": target.target_kind,
            "targetId": target.target_id,
        }),
        &requested_at,
    )?;
    let view = access_request_view_tx(tx, &id)?;
    let payload = access_request_payload(tx, "provider", &view, None)?;
    crate::market_notifications::enqueue_user_notification_tx(
        tx,
        "provider",
        &view.supplier_user_id,
        "market_access_requested",
        "market_access_request",
        &id,
        &format!("market_access:{id}:requested"),
        payload,
        &requested_at,
    )?;
    Ok(view)
}

async fn create_access_request(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<CreateAccessRequest>,
) -> Result<Json<AccessRequestView>, AppError> {
    let actor = require_actor(&state, &headers, "market:access:write").await?;
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_db("begin market access application"))?;
    let view = create_access_request_tx(&tx, &actor, &input, Utc::now())?;
    tx.commit()
        .map_err(map_db("commit market access application"))?;
    Ok(Json(view))
}

fn approve_access_request_tx(
    tx: &Connection,
    actor: &MarketAccessActor,
    request: &AccessRequestView,
    now: &str,
) -> Result<String, AppError> {
    let existing = relationship_for_buyer_tx(
        tx,
        &request.supplier_user_id,
        &request.buyer_user_id,
        &request.buyer_email,
    )?;
    let relationship_id = existing
        .as_ref()
        .map(|relationship| relationship.0.clone())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    if let Some((_, bound_user_id, status)) = existing {
        if bound_user_id.is_some_and(|bound| bound != request.buyer_user_id) {
            return Err(AppError::Conflict(
                "this buyer email is bound to another Router account".into(),
            ));
        }
        if status == "revoked" {
            tx.execute(
                "DELETE FROM market_counterparty_access_rules WHERE counterparty_id = ?1",
                params![relationship_id],
            )
            .map_err(map_db("clear revoked market access rules"))?;
        }
        tx.execute(
            "UPDATE market_counterparties
             SET supplier_email = ?2, buyer_user_id = ?3, buyer_email = ?4,
                 status = 'active', revision = revision + 1, updated_at = ?5, revoked_at = NULL
             WHERE id = ?1",
            params![
                relationship_id,
                actor.email,
                request.buyer_user_id,
                request.buyer_email,
                now,
            ],
        )
        .map_err(map_db("activate requested market counterparty"))?;
    } else {
        tx.execute(
            "INSERT INTO market_counterparties (
                id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
                status, revision, created_at, updated_at, revoked_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, 'active', 1, ?6, ?6, NULL)",
            params![
                relationship_id,
                actor.user_id,
                actor.email,
                request.buyer_user_id,
                request.buyer_email,
                now,
            ],
        )
        .map_err(map_db("create requested market counterparty"))?;
    }
    upsert_access_rule_tx(
        tx,
        &relationship_id,
        &AccessRuleInput {
            product_kind: request.product_kind.clone(),
            pricing_kind: request.pricing_kind.clone(),
            decision: DECISION_ALLOW.into(),
        },
        now,
    )?;
    record_event_tx(
        tx,
        &actor.user_id,
        Some(&relationship_id),
        &actor.user_id,
        "access_request_approved",
        serde_json::json!({
            "requestId": request.id,
            "buyerEmail": request.buyer_email,
            "productKind": request.product_kind,
            "pricingKind": request.pricing_kind,
        }),
        now,
    )?;
    Ok(relationship_id)
}

pub(crate) fn approve_access_request_for_actor_tx(
    tx: &Connection,
    actor: &MarketAccessActor,
    id: &str,
    expected_revision: i64,
    now: &str,
) -> Result<(), AppError> {
    let request = access_request_view_tx(tx, id)?;
    if request.supplier_user_id != actor.user_id {
        return Err(AppError::Forbidden(
            "market access request belongs to another supplier".into(),
        ));
    }
    if request.status == ACCESS_REQUEST_APPROVED {
        return Ok(());
    }
    if request.status != ACCESS_REQUEST_REQUESTED {
        return Err(AppError::Conflict(format!(
            "market access request is {} and cannot be approved",
            request.status
        )));
    }
    if request.revision != expected_revision {
        return Err(AppError::Conflict(
            "market access request revision changed; reload before approving".into(),
        ));
    }
    approve_access_request_tx(tx, actor, &request, now)?;
    let changed = tx
        .execute(
            "UPDATE market_access_requests
             SET status = 'approved', revision = revision + 1, resolved_at = ?2,
                 resolved_by_user_id = ?3, resolution_reason = 'supplier_approved'
             WHERE id = ?1 AND status = 'requested' AND revision = ?4",
            params![id, now, actor.user_id, expected_revision],
        )
        .map_err(map_db("approve market access request"))?;
    if changed != 1 {
        return Err(AppError::Conflict(
            "market access request changed; reload before approving".into(),
        ));
    }
    enqueue_access_resolution_notification_tx(tx, &request, ACCESS_REQUEST_APPROVED, None, now)
}

async fn approve_access_request(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ApproveAccessRequest>,
) -> Result<Json<MarketAccessDashboardView>, AppError> {
    let actor = require_actor(&state, &headers, "market:access:write").await?;
    {
        let now = Utc::now().to_rfc3339();
        let conn = state.store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_db("begin market access approval"))?;
        approve_access_request_for_actor_tx(&tx, &actor, &id, input.expected_revision, &now)?;
        tx.commit()
            .map_err(map_db("commit market access approval"))?;
    }
    Ok(Json(state.store.market_access_dashboard(&actor).await?))
}

pub(crate) fn reject_access_request_for_actor_tx(
    tx: &Connection,
    actor: &MarketAccessActor,
    id: &str,
    expected_revision: i64,
    resolution_note: &str,
    now: &str,
) -> Result<(), AppError> {
    let request = access_request_view_tx(tx, id)?;
    if request.supplier_user_id != actor.user_id {
        return Err(AppError::Forbidden(
            "market access request belongs to another supplier".into(),
        ));
    }
    if request.status == ACCESS_REQUEST_REJECTED {
        return Ok(());
    }
    if request.status != ACCESS_REQUEST_REQUESTED {
        return Err(AppError::Conflict(format!(
            "market access request is {} and cannot be rejected",
            request.status
        )));
    }
    if request.revision != expected_revision {
        return Err(AppError::Conflict(
            "market access request revision changed; reload before rejecting".into(),
        ));
    }
    let resolution_note = clean_resolution_note(resolution_note)?;
    let changed = tx
        .execute(
            "UPDATE market_access_requests
             SET status = 'rejected', revision = revision + 1, resolved_at = ?2,
                 resolved_by_user_id = ?3, resolution_reason = 'supplier_rejected',
                 resolution_note = ?5
             WHERE id = ?1 AND status = 'requested' AND revision = ?4",
            params![id, now, actor.user_id, expected_revision, resolution_note],
        )
        .map_err(map_db("reject market access request"))?;
    if changed != 1 {
        return Err(AppError::Conflict(
            "market access request changed; reload before rejecting".into(),
        ));
    }
    enqueue_access_resolution_notification_tx(
        tx,
        &request,
        ACCESS_REQUEST_REJECTED,
        Some(&resolution_note),
        now,
    )?;
    record_event_tx(
        tx,
        &actor.user_id,
        None,
        &actor.user_id,
        "access_request_rejected",
        serde_json::json!({
            "requestId": request.id,
            "buyerEmail": request.buyer_email,
            "productKind": request.product_kind,
            "pricingKind": request.pricing_kind,
            "reason": resolution_note,
        }),
        now,
    )?;
    Ok(())
}

async fn reject_access_request(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<RejectAccessRequest>,
) -> Result<Json<MarketAccessDashboardView>, AppError> {
    let actor = require_actor(&state, &headers, "market:access:write").await?;
    {
        let now = Utc::now().to_rfc3339();
        let conn = state.store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_db("begin market access rejection"))?;
        reject_access_request_for_actor_tx(
            &tx,
            &actor,
            &id,
            input.expected_revision,
            &input.reason,
            &now,
        )?;
        tx.commit()
            .map_err(map_db("commit market access rejection"))?;
    }
    Ok(Json(state.store.market_access_dashboard(&actor).await?))
}

pub(crate) fn cancel_access_request_for_actor_tx(
    tx: &Connection,
    actor: &MarketAccessActor,
    id: &str,
    expected_revision: i64,
    now: &str,
) -> Result<AccessRequestView, AppError> {
    let request = access_request_view_tx(tx, id)?;
    if request.buyer_user_id != actor.user_id {
        return Err(AppError::Forbidden(
            "market access request belongs to another buyer".into(),
        ));
    }
    if request.status == ACCESS_REQUEST_CANCELLED {
        return Ok(request);
    }
    if request.status != ACCESS_REQUEST_REQUESTED {
        return Err(AppError::Conflict(format!(
            "market access request is {} and cannot be cancelled",
            request.status
        )));
    }
    if request.revision != expected_revision {
        return Err(AppError::Conflict(
            "market access request revision changed; reload before cancelling".into(),
        ));
    }
    let changed = tx
        .execute(
            "UPDATE market_access_requests
             SET status = 'cancelled', revision = revision + 1, resolved_at = ?2,
                 resolved_by_user_id = ?3, resolution_reason = 'buyer_cancelled'
             WHERE id = ?1 AND status = 'requested' AND revision = ?4",
            params![id, now, actor.user_id, expected_revision],
        )
        .map_err(map_db("cancel market access request"))?;
    if changed != 1 {
        return Err(AppError::Conflict(
            "market access request changed; reload before cancelling".into(),
        ));
    }
    record_event_tx(
        tx,
        &request.supplier_user_id,
        None,
        &actor.user_id,
        "access_request_cancelled",
        serde_json::json!({ "requestId": request.id }),
        now,
    )?;
    access_request_view_tx(tx, id)
}

async fn cancel_access_request(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ResolveAccessRequest>,
) -> Result<Json<AccessRequestView>, AppError> {
    let actor = require_actor(&state, &headers, "market:access:write").await?;
    let now = Utc::now().to_rfc3339();
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_db("begin market access cancellation"))?;
    let view = cancel_access_request_for_actor_tx(&tx, &actor, &id, input.expected_revision, &now)?;
    tx.commit()
        .map_err(map_db("commit market access cancellation"))?;
    Ok(Json(view))
}

pub(crate) fn product_policy_mode_tx(
    conn: &Connection,
    supplier_user_id: &str,
    product_kind: &str,
    pricing_kind: &str,
) -> Result<String, AppError> {
    Ok(
        chosen_access_mode_tx(conn, supplier_user_id, product_kind, pricing_kind)?
            .unwrap_or_else(|| default_access_mode(product_kind, pricing_kind).into()),
    )
}

fn cancel_access_requests_for_scope_tx(
    tx: &Connection,
    supplier_user_id: &str,
    product_kind: &str,
    pricing_kind: &str,
    actor_user_id: &str,
    now: &str,
) -> Result<usize, AppError> {
    let product_kind = normalize_product_kind(product_kind)?;
    let pricing_kind = normalize_pricing_kind(pricing_kind)?;
    let ids = tx
        .prepare(
            "SELECT id FROM market_access_requests
             WHERE supplier_user_id = ?1 AND product_kind = ?2 AND pricing_kind = ?3
               AND status = 'requested'",
        )
        .and_then(|mut statement| {
            statement
                .query_map(
                    params![supplier_user_id, product_kind, pricing_kind],
                    |row| row.get::<_, String>(0),
                )?
                .collect::<crate::db::Result<Vec<_>>>()
        })
        .map_err(map_db("read applications before opening access policy"))?;
    let changed = tx
        .execute(
            "UPDATE market_access_requests
             SET status = 'cancelled', revision = revision + 1, resolved_at = ?5,
                 resolved_by_user_id = ?4, resolution_reason = 'access_policy_opened'
             WHERE supplier_user_id = ?1 AND product_kind = ?2 AND pricing_kind = ?3
               AND status = 'requested'",
            params![
                supplier_user_id,
                product_kind,
                pricing_kind,
                actor_user_id,
                now
            ],
        )
        .map_err(map_db("cancel applications after opening access policy"))?;
    for id in ids {
        let request = access_request_view_tx(tx, &id)?;
        // An explicit deny or revoked relationship still wins over the open
        // default; that buyer must not receive a false "you can rent" notice.
        if product_access_allowed_tx(
            tx,
            supplier_user_id,
            &request.buyer_user_id,
            &request.buyer_email,
            &request.product_kind,
            &request.pricing_kind,
        )? {
            enqueue_opened_access_notification_tx(tx, &request, now)?;
        }
    }
    Ok(changed)
}

pub(crate) fn update_policy_tx(
    tx: &Connection,
    actor: &MarketAccessActor,
    product_kind: &str,
    pricing_kind: &str,
    input: &UpdatePolicyRequest,
    now: &str,
) -> Result<(), AppError> {
    let mode = normalize_mode(&input.mode)?;
    let current = policy_view_tx(
        tx,
        &actor.user_id,
        product_kind,
        pricing_kind,
        crate::share_daily::policy(tx)?.sales_enabled,
    )?;
    if input.expected_revision != current.revision {
        return Err(AppError::Conflict(
            "market access policy revision changed; reload before saving".into(),
        ));
    }
    if current.mode != mode {
        validate_policy_transition(&current.mode, &mode, input.risk_acknowledged)?;
        tx.execute(
            "INSERT INTO market_supplier_access_policies (
            supplier_user_id, supplier_email, product_kind, pricing_kind, mode, revision,
            risk_acknowledged_at, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?7, ?7)
         ON CONFLICT(supplier_user_id, product_kind, pricing_kind) DO UPDATE SET
            supplier_email = excluded.supplier_email,
            mode = excluded.mode,
            revision = market_supplier_access_policies.revision + 1,
            risk_acknowledged_at = excluded.risk_acknowledged_at,
            updated_at = excluded.updated_at",
            params![
                actor.user_id,
                actor.email,
                product_kind,
                pricing_kind,
                mode,
                if mode == MODE_BLACKLIST {
                    Some(now)
                } else {
                    None
                },
                now,
            ],
        )
        .map_err(map_db("upsert market access policy"))?;
        record_event_tx(
            tx,
            &actor.user_id,
            None,
            &actor.user_id,
            "access_policy_updated",
            serde_json::json!({
                "productKind": product_kind,
                "pricingKind": pricing_kind,
                "mode": mode,
            }),
            now,
        )?;
        if mode == MODE_BLACKLIST {
            cancel_access_requests_for_scope_tx(
                tx,
                &actor.user_id,
                product_kind,
                pricing_kind,
                &actor.user_id,
                now,
            )?;
        }
    }
    Ok(())
}

async fn update_policy(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path((product_kind, pricing_kind)): Path<(String, String)>,
    Json(input): Json<UpdatePolicyRequest>,
) -> Result<Json<MarketAccessDashboardView>, AppError> {
    let actor = require_actor(&state, &headers, "market:access:write").await?;
    let product_kind = normalize_product_kind(&product_kind)?;
    let pricing_kind = normalize_pricing_kind(&pricing_kind)?;
    {
        let now = Utc::now().to_rfc3339();
        let conn = state.store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_db("begin access policy update"))?;
        update_policy_tx(&tx, &actor, &product_kind, &pricing_kind, &input, &now)?;
        tx.commit().map_err(map_db("commit access policy update"))?;
    }
    Ok(Json(state.store.market_access_dashboard(&actor).await?))
}

fn upsert_access_rule_tx(
    tx: &Connection,
    counterparty_id: &str,
    input: &AccessRuleInput,
    now: &str,
) -> Result<(), AppError> {
    let product_kind = normalize_product_kind(&input.product_kind)?;
    let pricing_kind = normalize_pricing_kind(&input.pricing_kind)?;
    let decision = normalize_decision(&input.decision)?;
    tx.execute(
        "INSERT INTO market_counterparty_access_rules (
            counterparty_id, product_kind, pricing_kind, decision, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT(counterparty_id, product_kind, pricing_kind) DO UPDATE SET
            decision = excluded.decision, updated_at = excluded.updated_at",
        params![counterparty_id, product_kind, pricing_kind, decision, now],
    )
    .map_err(map_db("upsert counterparty access rule"))?;
    Ok(())
}

async fn upsert_counterparty(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<UpsertCounterpartyRequest>,
) -> Result<Json<CounterpartyView>, AppError> {
    let actor = require_actor(&state, &headers, "market:access:write").await?;
    let email = normalize_email(&input.email)?;
    if email == actor.email.trim().to_ascii_lowercase() {
        return Err(AppError::BadRequest(
            "cannot add your own account as a market counterparty".into(),
        ));
    }
    let id = {
        let now = Utc::now().to_rfc3339();
        let conn = state.store.conn.lock().await;
        let buyer_user_id = conn
            .query_row(
                "SELECT id FROM users WHERE email_normalized = ?1",
                params![email],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(map_db("resolve counterparty account"))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_db("begin counterparty upsert"))?;
        let existing = tx
            .query_row(
                "SELECT id FROM market_counterparties
             WHERE supplier_user_id = ?1 AND buyer_email = ?2",
                params![actor.user_id, email],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(map_db("read existing counterparty"))?;
        let id = existing.unwrap_or_else(|| Uuid::new_v4().to_string());
        tx.execute(
            "INSERT INTO market_counterparties (
            id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
            status, revision, created_at, updated_at, revoked_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, 'active', 1, ?6, ?6, NULL)
         ON CONFLICT(supplier_user_id, buyer_email) DO UPDATE SET
            supplier_email = excluded.supplier_email,
            buyer_user_id = COALESCE(market_counterparties.buyer_user_id, excluded.buyer_user_id),
            status = 'active', revision = market_counterparties.revision + 1,
            updated_at = excluded.updated_at, revoked_at = NULL",
            params![id, actor.user_id, actor.email, buyer_user_id, email, now],
        )
        .map_err(map_db("upsert market counterparty"))?;
        for rule in &input.access_rules {
            upsert_access_rule_tx(&tx, &id, rule, &now)?;
            if rule.decision.trim().eq_ignore_ascii_case(DECISION_ALLOW) {
                resolve_matching_access_requests_tx(
                    &tx,
                    &actor.user_id,
                    buyer_user_id.as_deref(),
                    &email,
                    &rule.product_kind,
                    &rule.pricing_kind,
                    ACCESS_REQUEST_APPROVED,
                    &actor.user_id,
                    "supplier_allowed_scope",
                    &now,
                )?;
            }
        }
        record_event_tx(
            &tx,
            &actor.user_id,
            Some(&id),
            &actor.user_id,
            "counterparty_upserted",
            serde_json::json!({ "buyerEmail": email }),
            &now,
        )?;
        tx.commit().map_err(map_db("commit counterparty upsert"))?;
        id
    };
    let conn = state.store.conn.lock().await;
    Ok(Json(counterparty_view_tx(&conn, &id)?))
}

fn update_counterparty_tx(
    tx: &Connection,
    actor: &MarketAccessActor,
    id: &str,
    expected_revision: i64,
    requested_status: Option<&str>,
    access_rules: &[AccessRuleInput],
    now: &str,
) -> Result<(), AppError> {
    let current: (String, i64, String, Option<String>, String) = tx
        .query_row(
            "SELECT supplier_user_id, revision, status, buyer_user_id, buyer_email
             FROM market_counterparties WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(map_db("read counterparty owner"))?
        .ok_or_else(|| AppError::NotFound("market counterparty not found".into()))?;
    if current.0 != actor.user_id {
        return Err(AppError::Forbidden(
            "market counterparty belongs to another supplier".into(),
        ));
    }
    if current.1 != expected_revision {
        return Err(AppError::Conflict(
            "market counterparty revision changed; reload before saving".into(),
        ));
    }
    let status = requested_status
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_else(|| current.2.clone());
    if !matches!(status.as_str(), "active" | "revoked") {
        return Err(AppError::BadRequest(
            "counterparty status must be active or revoked".into(),
        ));
    }
    if status != current.2 || !access_rules.is_empty() {
        tx.execute(
            "UPDATE market_counterparties
             SET status = ?2, revision = revision + 1, updated_at = ?3,
                 revoked_at = CASE WHEN ?2 = 'revoked' THEN ?3 ELSE NULL END
             WHERE id = ?1",
            params![id, status, now],
        )
        .map_err(map_db("update market counterparty"))?;
    }
    for rule in access_rules {
        upsert_access_rule_tx(tx, id, rule, now)?;
        if status == "active" && rule.decision.trim().eq_ignore_ascii_case(DECISION_ALLOW) {
            resolve_matching_access_requests_tx(
                tx,
                &actor.user_id,
                current.3.as_deref(),
                &current.4,
                &rule.product_kind,
                &rule.pricing_kind,
                ACCESS_REQUEST_APPROVED,
                &actor.user_id,
                "supplier_allowed_scope",
                now,
            )?;
        }
    }
    record_event_tx(
        tx,
        &actor.user_id,
        Some(id),
        &actor.user_id,
        "counterparty_updated",
        serde_json::json!({
            "status": status,
            "accessRules": access_rules,
        }),
        now,
    )?;
    Ok(())
}

async fn update_counterparty(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<UpdateCounterpartyRequest>,
) -> Result<Json<CounterpartyView>, AppError> {
    let actor = require_actor(&state, &headers, "market:access:write").await?;
    {
        let now = Utc::now().to_rfc3339();
        let conn = state.store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_db("begin counterparty update"))?;
        update_counterparty_tx(
            &tx,
            &actor,
            &id,
            input.expected_revision,
            input.status.as_deref(),
            &input.access_rules,
            &now,
        )?;
        tx.commit().map_err(map_db("commit counterparty update"))?;
    };
    let conn = state.store.conn.lock().await;
    Ok(Json(counterparty_view_tx(&conn, &id)?))
}

async fn update_counterparties_batch(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<BatchCounterpartyUpdateRequest>,
) -> Result<Json<MarketAccessDashboardView>, AppError> {
    let actor = require_actor(&state, &headers, "market:access:write").await?;
    if input.updates.is_empty() || input.updates.len() > 100 {
        return Err(AppError::BadRequest(
            "updates must contain between 1 and 100 counterparties".into(),
        ));
    }
    let mut unique_ids = std::collections::HashSet::new();
    if input
        .updates
        .iter()
        .any(|update| !unique_ids.insert(update.id.as_str()))
    {
        return Err(AppError::BadRequest(
            "updates cannot contain duplicate counterparties".into(),
        ));
    }
    {
        let now = Utc::now().to_rfc3339();
        let conn = state.store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_db("begin counterparty batch update"))?;
        for update in &input.updates {
            update_counterparty_tx(
                &tx,
                &actor,
                &update.id,
                update.expected_revision,
                update.status.as_deref(),
                &update.access_rules,
                &now,
            )?;
        }
        tx.commit()
            .map_err(map_db("commit counterparty batch update"))?;
    };
    Ok(Json(state.store.market_access_dashboard(&actor).await?))
}

pub(crate) fn prepare_buyer_access(
    conn: &Connection,
    sellers: &[&str],
    buyer: &str,
    email: &str,
) -> Result<(), AppError> {
    conn.page_keys(crate::db::By::Seller, sellers.iter().copied());
    let mut ids = Vec::new();
    for &seller in sellers.iter().filter(|s| **s != buyer) {
        if let Some((id, _, _)) =
            relationship_for_buyer_tx(conn, seller, buyer, &normalize_email(email)?)?
        {
            ids.push(id);
        }
    }
    conn.page_keys(crate::db::By::Counterparty, ids.iter().map(String::as_str));
    Ok(())
}

fn relationship_for_buyer_tx(
    conn: &Connection,
    supplier_user_id: &str,
    buyer_user_id: &str,
    buyer_email: &str,
) -> Result<Option<(String, Option<String>, String)>, AppError> {
    conn.batch_row(
        crate::db::By::Seller,
        "SELECT id, buyer_user_id, status,supplier_user_id FROM market_counterparties
         WHERE supplier_user_id IN (SELECT value FROM json_each(?1))
           AND (buyer_user_id = ?2 OR buyer_email = ?3)
         ORDER BY CASE WHEN buyer_user_id = ?2 THEN 0 ELSE 1 END",
        params![supplier_user_id, buyer_user_id, buyer_email],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()
    .map_err(map_db("resolve market counterparty"))
}

/// The mode the supplier set, if they ever set one.
fn chosen_access_mode_tx(
    conn: &Connection,
    supplier_user_id: &str,
    product_kind: &str,
    pricing_kind: &str,
) -> Result<Option<String>, AppError> {
    conn.batch_row(crate::db::By::Seller,
        "SELECT mode,supplier_user_id FROM market_supplier_access_policies
         WHERE supplier_user_id IN (SELECT value FROM json_each(?1)) AND product_kind = ?2 AND pricing_kind = ?3",
        params![supplier_user_id, product_kind, pricing_kind],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(map_db("read supplier access mode"))
}

/// Daily listings are open by default, unlike paid seats.
pub(crate) fn listed_share_needs_approval_tx(
    conn: &Connection,
    seller: &str,
) -> Result<bool, AppError> {
    Ok(
        chosen_access_mode_tx(conn, seller, PRODUCT_SHARE, PRICING_PAID)?.as_deref()
            == Some(MODE_WHITELIST),
    )
}

pub(crate) fn listed_share_allowed_tx(
    conn: &Connection,
    supplier_user_id: &str,
    buyer_user_id: &str,
    buyer_email: &str,
) -> Result<bool, AppError> {
    access_allowed_with_default_tx(
        conn,
        supplier_user_id,
        buyer_user_id,
        buyer_email,
        PRODUCT_SHARE,
        PRICING_PAID,
        MODE_BLACKLIST,
    )
}

fn own_host(supplier: &str, buyer: &str, product: &str) -> bool {
    supplier == buyer && product == PRODUCT_CLIENT_HOST
}

pub(crate) fn product_access_allowed_tx(
    conn: &Connection,
    supplier_user_id: &str,
    buyer_user_id: &str,
    buyer_email: &str,
    product_kind: &str,
    pricing_kind: &str,
) -> Result<bool, AppError> {
    let product_kind = normalize_product_kind(product_kind)?;
    let pricing_kind = normalize_pricing_kind(pricing_kind)?;
    if own_host(supplier_user_id, buyer_user_id, &product_kind) {
        return Ok(true);
    }
    access_allowed_with_default_tx(
        conn,
        supplier_user_id,
        buyer_user_id,
        buyer_email,
        &product_kind,
        &pricing_kind,
        default_access_mode(&product_kind, &pricing_kind),
    )
}

fn access_allowed_with_default_tx(
    conn: &Connection,
    supplier_user_id: &str,
    buyer_user_id: &str,
    buyer_email: &str,
    product_kind: &str,
    pricing_kind: &str,
    default_mode: &str,
) -> Result<bool, AppError> {
    let buyer_email = normalize_email(buyer_email)?;
    let mode = chosen_access_mode_tx(conn, supplier_user_id, product_kind, pricing_kind)?
        .unwrap_or_else(|| default_mode.into());
    access_allowed_in_mode_tx(
        conn,
        supplier_user_id,
        buyer_user_id,
        &buyer_email,
        product_kind,
        pricing_kind,
        &mode,
    )
}

fn access_decision(
    conn: &Connection,
    id: &str,
    product: &str,
    pricing: &str,
) -> Result<Option<String>, AppError> {
    conn.batch_row(crate::db::By::Counterparty,
        "SELECT decision,counterparty_id FROM market_counterparty_access_rules
         WHERE counterparty_id IN (SELECT value FROM json_each(?1)) AND product_kind=?2 AND pricing_kind=?3",
        params![id,product,pricing], |r| r.get(0)).optional()
        .map_err(map_db("read counterparty access decision"))
}

fn access_allowed_in_mode_tx(
    conn: &Connection,
    supplier_user_id: &str,
    buyer_user_id: &str,
    buyer_email: &str,
    product_kind: &str,
    pricing_kind: &str,
    mode: &str,
) -> Result<bool, AppError> {
    let relationship =
        relationship_for_buyer_tx(conn, supplier_user_id, buyer_user_id, buyer_email)?;
    let Some((relationship_id, _, status)) = relationship else {
        return Ok(relationship_allows(mode, None, None));
    };
    let decision = access_decision(conn, &relationship_id, product_kind, pricing_kind)?;
    Ok(relationship_allows(
        mode,
        Some(&status),
        decision.as_deref(),
    ))
}

fn relationship_allows(mode: &str, status: Option<&str>, decision: Option<&str>) -> bool {
    match (status, decision) {
        (None, _) => mode == MODE_BLACKLIST,
        (Some("active"), Some(DECISION_ALLOW)) => true,
        (Some("active"), Some(DECISION_DENY)) => false,
        (Some("active"), _) => mode == MODE_BLACKLIST,
        _ => false,
    }
}

#[derive(Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum AccessState {
    Apply,
    Requested { id: String, revision: i64 },
    Denied,
}

/// Only for a buyer who cannot buy directly. An existing request comes first
/// so the buyer can still withdraw it if the seller has changed their rules.
pub(crate) fn blocked_access_tx(
    conn: &Connection,
    seller: &str,
    buyer: &str,
    email: &str,
    product: &str,
    pricing: &str,
    now_ms: i64,
) -> Result<AccessState, AppError> {
    if let Some(request) = requested_access_request_tx(conn, seller, buyer, product, pricing)? {
        Ok(AccessState::Requested {
            id: request.id,
            revision: request.revision,
        })
    } else if product_access_explicitly_blocked_tx(conn, seller, buyer, email, product, pricing)?
        || reapply_at_tx(conn, seller, buyer, product, pricing)?
            .is_some_and(|at| at.timestamp_millis() > now_ms)
    {
        Ok(AccessState::Denied)
    } else {
        Ok(AccessState::Apply)
    }
}

pub(crate) fn product_access_explicitly_blocked_tx(
    conn: &Connection,
    supplier_user_id: &str,
    buyer_user_id: &str,
    buyer_email: &str,
    product_kind: &str,
    pricing_kind: &str,
) -> Result<bool, AppError> {
    let buyer_email = normalize_email(buyer_email)?;
    let Some((relationship_id, _, status)) =
        relationship_for_buyer_tx(conn, supplier_user_id, buyer_user_id, &buyer_email)?
    else {
        return Ok(false);
    };
    if status != "active" {
        return Ok(true);
    }
    Ok(
        access_decision(conn, &relationship_id, product_kind, pricing_kind)?.as_deref()
            == Some(DECISION_DENY),
    )
}

fn reapply_at_tx(
    conn: &Connection,
    supplier_user_id: &str,
    buyer_user_id: &str,
    product_kind: &str,
    pricing_kind: &str,
) -> Result<Option<chrono::DateTime<Utc>>, AppError> {
    let Some(resolved_at) = conn
        .batch_row(
            crate::db::By::Seller,
            "SELECT resolved_at,supplier_user_id FROM market_access_requests
             WHERE supplier_user_id IN (SELECT value FROM json_each(?1)) AND buyer_user_id = ?2
               AND product_kind = ?3 AND pricing_kind = ?4 AND status = 'rejected'
               AND resolved_at IS NOT NULL
             ORDER BY resolved_at DESC",
            params![supplier_user_id, buyer_user_id, product_kind, pricing_kind],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(map_db("read rejected market access application"))?
    else {
        return Ok(None);
    };
    let Ok(resolved_at) = chrono::DateTime::parse_from_rfc3339(&resolved_at) else {
        return Ok(None);
    };
    Ok(Some(
        resolved_at.with_timezone(&Utc) + Duration::hours(ACCESS_REQUEST_REAPPLY_COOLDOWN_HOURS),
    ))
}

pub(crate) fn market_eligibility_tx(
    conn: &Connection,
    supplier_user_id: &str,
    buyer_user_id: &str,
    buyer_email: &str,
    product_kind: &str,
    daily_rate_minor: Option<i64>,
    _currency: Option<&str>,
) -> Result<MarketEligibilityView, AppError> {
    let pricing_kind = pricing_kind_for_rate(daily_rate_minor);
    if !product_access_allowed_tx(
        conn,
        supplier_user_id,
        buyer_user_id,
        buyer_email,
        product_kind,
        pricing_kind,
    )? {
        return Ok(MarketEligibilityView {
            allowed: false,
            status: "access_required".into(),
            request: requested_access_request_tx(
                conn,
                supplier_user_id,
                buyer_user_id,
                product_kind,
                pricing_kind,
            )?,
        });
    }
    // Wallet-funded offers use the shared buyer balance. Provider-scoped
    // settlement profiles and credit lines are not eligibility requirements.
    Ok(MarketEligibilityView::allowed())
}

pub(crate) fn ensure_product_access_tx(
    tx: &Connection,
    supplier_user_id: &str,
    buyer_user_id: &str,
    buyer_email: &str,
    product_kind: &str,
    pricing_kind: &str,
) -> Result<(), AppError> {
    if !product_access_allowed_tx(
        tx,
        supplier_user_id,
        buyer_user_id,
        buyer_email,
        product_kind,
        pricing_kind,
    )? {
        return Err(AppError::coded_forbidden(
            ERROR_MARKET_ACCESS_REQUIRED,
            "seller approval is required before renting this market service",
            serde_json::json!({
                "supplierUserId": supplier_user_id,
                "productKind": product_kind,
                "pricingKind": pricing_kind,
            }),
        ));
    }
    let buyer_email = normalize_email(buyer_email)?;
    if let Some((relationship_id, bound_user_id, _)) =
        relationship_for_buyer_tx(tx, supplier_user_id, buyer_user_id, &buyer_email)?
    {
        if let Some(bound_user_id) = bound_user_id {
            if bound_user_id != buyer_user_id {
                return Err(AppError::Conflict(
                    "seller approval is bound to another Router account".into(),
                ));
            }
        } else {
            tx.execute(
                "UPDATE market_counterparties
                 SET buyer_user_id = ?2, revision = revision + 1, updated_at = ?3
                 WHERE id = ?1 AND buyer_user_id IS NULL",
                params![relationship_id, buyer_user_id, Utc::now().to_rfc3339()],
            )
            .map_err(map_db("bind approved counterparty account"))?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn set_product_access_decision_tx(
    tx: &Connection,
    supplier_user_id: &str,
    supplier_email: &str,
    buyer_user_id: &str,
    buyer_email: &str,
    product_kind: &str,
    pricing_kind: &str,
    decision: &str,
    actor_user_id: &str,
    now: &str,
) -> Result<String, AppError> {
    if supplier_user_id == buyer_user_id {
        return Err(AppError::BadRequest(
            "cannot configure market access for your own account".into(),
        ));
    }
    let product_kind = normalize_product_kind(product_kind)?;
    let pricing_kind = normalize_pricing_kind(pricing_kind)?;
    let decision = normalize_decision(decision)?;
    if decision == DECISION_INHERIT {
        return Err(AppError::BadRequest(
            "an explicit allow or deny decision is required".into(),
        ));
    }
    let supplier_email = normalize_email(supplier_email)?;
    let buyer_email = normalize_email(buyer_email)?;
    let existing = relationship_for_buyer_tx(tx, supplier_user_id, buyer_user_id, &buyer_email)?;
    let relationship_active = existing
        .as_ref()
        .is_none_or(|relationship| relationship.2 == "active");
    let relationship_id = existing
        .as_ref()
        .map(|relationship| relationship.0.clone())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    if existing.is_some() {
        tx.execute(
            "UPDATE market_counterparties
             SET supplier_email = ?2, buyer_user_id = ?3, buyer_email = ?4,
                 revision = revision + 1, updated_at = ?5
             WHERE id = ?1",
            params![
                relationship_id,
                supplier_email,
                buyer_user_id,
                buyer_email,
                now,
            ],
        )
        .map_err(map_db("update market access relationship"))?;
    } else {
        tx.execute(
            "INSERT INTO market_counterparties (
                id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
                status, revision, created_at, updated_at, revoked_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, 'active', 1, ?6, ?6, NULL)",
            params![
                relationship_id,
                supplier_user_id,
                supplier_email,
                buyer_user_id,
                buyer_email,
                now,
            ],
        )
        .map_err(map_db("create market access relationship"))?;
    }
    upsert_access_rule_tx(
        tx,
        &relationship_id,
        &AccessRuleInput {
            product_kind: product_kind.clone(),
            pricing_kind: pricing_kind.clone(),
            decision: decision.clone(),
        },
        now,
    )?;
    if decision == DECISION_ALLOW && relationship_active {
        resolve_matching_access_requests_tx(
            tx,
            supplier_user_id,
            Some(buyer_user_id),
            &buyer_email,
            &product_kind,
            &pricing_kind,
            ACCESS_REQUEST_APPROVED,
            actor_user_id,
            "supplier_allowed_scope",
            now,
        )?;
    }
    record_event_tx(
        tx,
        supplier_user_id,
        Some(&relationship_id),
        actor_user_id,
        "product_access_decision_updated",
        serde_json::json!({
            "productKind": product_kind,
            "pricingKind": pricing_kind,
            "decision": decision,
            "buyerEmail": buyer_email,
        }),
        now,
    )?;
    Ok(relationship_id)
}

#[cfg(test)]
pub(crate) fn configure_open_test_policy(
    conn: &Connection,
    supplier: &AuthSession,
    _currency: &str,
    _limit_minor: i64,
    now: &str,
) {
    // AuthSession fixtures represent users who completed email login. Keep
    // Provider identity explicit; no balance or payment rail is fabricated.
    conn.execute(
        "INSERT INTO users (id, email_normalized, status, created_at, last_login_at, email_verified_at)
         VALUES (?1, ?2, 'active', ?3, ?3, ?3)
         ON CONFLICT(id) DO UPDATE SET email_verified_at = COALESCE(users.email_verified_at, excluded.email_verified_at)",
        params![supplier.user_id, supplier.email, now],
    ).expect("seed authenticated Provider fixture");
    crate::market_provider_identity::ensure_market_provider_identity_tx(
        conn,
        Some(&supplier.user_id),
        &supplier.email,
        now,
    )
    .expect("bind Provider fixture identity");
    for product_kind in [PRODUCT_SHARE, PRODUCT_CLIENT_HOST] {
        for pricing_kind in [PRICING_FREE, PRICING_PAID] {
            conn.execute(
                "INSERT INTO market_supplier_access_policies (
                    supplier_user_id, supplier_email, product_kind, pricing_kind, mode, revision,
                    risk_acknowledged_at, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, 'blacklist', 1, ?5, ?5, ?5)
                 ON CONFLICT(supplier_user_id, product_kind, pricing_kind)
                 DO UPDATE SET mode = 'blacklist'",
                params![
                    supplier.user_id,
                    supplier.email,
                    product_kind,
                    pricing_kind,
                    now
                ],
            )
            .expect("configure open test access policy");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access_connection() -> Connection {
        crate::test_support::database().expect("copy business database baseline")
    }

    fn access_request_connection() -> Connection {
        access_connection()
    }

    fn test_actor(user_id: &str, email: &str) -> MarketAccessActor {
        MarketAccessActor {
            user_id: user_id.into(),
            email: email.into(),
        }
    }

    fn test_request_time() -> chrono::DateTime<Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-07-01T00:00:00Z")
            .expect("parse request test time")
            .with_timezone(&Utc)
    }

    fn insert_paid_share_target(conn: &Connection, seat_id: &str) {
        let listing_id = format!("listing-{seat_id}");
        let share_id = format!("share-{seat_id}");
        let now = test_request_time().to_rfc3339();
        conn.execute(
            "INSERT OR IGNORE INTO supplier_billing_profiles (
                supplier_user_id, supplier_email, currency, settlement_grace_hours,
                revision, created_at, updated_at
             ) VALUES ('supplier', 'supplier@example.com', 'USD', 24, 1, ?1, ?1)",
            params![now],
        )
        .expect("insert supplier billing profile");
        conn.execute(
            "INSERT INTO share_market_listings (
                id, share_id, installation_id, owner_user_id, owner_email,
                status, created_at, updated_at
             ) VALUES (?1, ?2, ?3, 'supplier', 'supplier@example.com',
                       'active', ?4, ?4)",
            params![listing_id, share_id, format!("installation-{seat_id}"), now],
        )
        .expect("insert access request listing");
        conn.execute(
            "INSERT INTO share_market_seats (
                id, listing_id, position, status, token_period_json,
                daily_rate_minor, currency, offer_revision, created_at, updated_at
             ) VALUES (?1, ?2, 1, 'available', 'null', 1000, 'USD', 1, ?3, ?3)",
            params![seat_id, listing_id, now],
        )
        .expect("insert access request seat");
    }

    fn share_request_input(seat_id: &str) -> CreateAccessRequest {
        CreateAccessRequest {
            target_kind: TARGET_SHARE_SEAT.into(),
            target_id: seat_id.into(),
        }
    }

    #[tokio::test]
    async fn daily_dashboard_defaults_and_first_write_leave_old_seats_closed() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let seller = test_actor("supplier", "supplier@example.com");
        let check = |dashboard: MarketAccessDashboardView, mode: &str, revision, free, warning| {
            let paid = dashboard
                .policies
                .iter()
                .find(|p| p.product_kind == "share" && p.pricing_kind == "paid")
                .unwrap();
            assert_eq!((paid.mode.as_str(), paid.revision), (mode, revision));
            assert_eq!(
                (dashboard.show_free_share, dashboard.show_old_seat_warning),
                (free, warning)
            );
        };
        let dashboard = || store.market_access_dashboard(&seller);
        store
            .conn
            .lock()
            .await
            .execute("UPDATE share_daily_policy SET sales_enabled=0", [])
            .unwrap();
        check(dashboard().await.unwrap(), MODE_WHITELIST, 0, true, false);
        store
            .conn
            .lock()
            .await
            .execute("UPDATE share_daily_policy SET sales_enabled=1", [])
            .unwrap();
        check(dashboard().await.unwrap(), MODE_BLACKLIST, 0, false, false);
        {
            let c = store.conn.lock().await;
            insert_paid_share_target(&c, "old");
            assert!(
                !product_access_allowed_tx(
                    &c,
                    "supplier",
                    "buyer",
                    "buyer@example.com",
                    "share",
                    "paid"
                )
                .unwrap()
            );
            assert!(listed_share_allowed_tx(&c, "supplier", "buyer", "buyer@example.com").unwrap());
        }
        check(dashboard().await.unwrap(), MODE_BLACKLIST, 0, true, true);
        for (mode, revision) in [(MODE_WHITELIST, 1), (MODE_BLACKLIST, 2)] {
            let input = UpdatePolicyRequest {
                mode: mode.into(),
                expected_revision: revision - 1,
                risk_acknowledged: mode == MODE_BLACKLIST,
            };
            {
                let c = store.conn.lock().await;
                update_policy_tx(
                    &c,
                    &seller,
                    "share",
                    "paid",
                    &input,
                    &test_request_time().to_rfc3339(),
                )
                .unwrap();
                assert_eq!(
                    chosen_access_mode_tx(&c, "supplier", "share", "paid")
                        .unwrap()
                        .as_deref(),
                    Some(mode)
                );
                assert!(matches!(
                    update_policy_tx(&c, &seller, "share", "paid", &input, "now"),
                    Err(AppError::Conflict(_))
                ));
            }
            check(dashboard().await.unwrap(), mode, revision, true, false);
        }
        let other = test_actor("other", "other@example.com");
        {
            let c = store.conn.lock().await;
            set_product_access_decision_tx(
                &c,
                "other",
                &other.email,
                "buyer",
                "buyer@example.com",
                "share",
                "free",
                "deny",
                "other",
                "now",
            )
            .unwrap();
        }
        assert!(
            store
                .market_access_dashboard(&other)
                .await
                .unwrap()
                .show_free_share
        );
    }

    #[test]
    fn online_client_access_request_preserves_seller_and_monthly_terms() {
        let c = access_request_connection();
        let now = test_request_time();
        c.execute("INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,owner_email,owner_verified_at,market_lease_v1)
            VALUES('client-offer','test','linux','1','now','now','local-test','supplier@example.com','now',1)",[]).unwrap();
        c.execute("INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,created_at,updated_at)
            VALUES('client-offer','supplier@example.com','seller-client','now','now')",[]).unwrap();
        c.execute("INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,updated_at,healthy,observed_at)
            VALUES('client-offer','supplier','supplier@example.com','listed',1,1,795,unixepoch(),1,unixepoch())",[]).unwrap();
        c.execute(
            "INSERT INTO market_supplier_access_policies(supplier_user_id,supplier_email,product_kind,pricing_kind,mode,revision,created_at,updated_at)
             VALUES('supplier','supplier@example.com','client_host','paid','whitelist',1,?1,?1)",
            params![now.to_rfc3339()],
        )
        .unwrap();
        let buyer = test_actor("buyer", "buyer@example.com");
        let input = CreateAccessRequest {
            target_kind: TARGET_CLIENT_HOST.into(),
            target_id: "client-offer".into(),
        };
        assert!(create_access_request_tx(&c, &buyer, &input, now).is_err());
        c.execute(
            "UPDATE online_client_listings SET check_json=json_object('exclusiveManagement',json('true'))
             WHERE installation_id='client-offer'", [],
        ).unwrap();
        let request = create_access_request_tx(&c, &buyer, &input, now).unwrap();
        assert_eq!(request.supplier_user_id, "supplier");
        assert_eq!(request.target_label, "seller-client");
        assert_eq!(request.cycle_price_minor, Some(795));
        assert_eq!(request.billing_interval.as_deref(), Some("calendar_month"));
        assert_eq!(request.pricing_model, "prepaid_calendar_month");
        assert_eq!(
            create_access_request_tx(&c, &buyer, &input, now)
                .unwrap()
                .id,
            request.id
        );

        let check = |kind: &str, id: &str| {
            approved_rental_tx(
                &c.page(),
                "buyer",
                &serde_json::json!({"targetKind":kind,"targetId":id}),
                now.timestamp_millis(),
            )
        };
        let available = || check(TARGET_CLIENT_HOST, "client-offer");
        assert_eq!(available(), Some(true));
        assert_eq!(check(TARGET_CLIENT_HOST, "missing"), None);
        assert_eq!(check("share_seat", "client-offer"), None);
        c.execute("UPDATE market_finance_control SET new_orders_paused=1", [])
            .unwrap();
        assert_eq!(available(), Some(false));
        c.execute("UPDATE market_finance_control SET new_orders_paused=0", [])
            .unwrap();
        assert_eq!(available(), Some(true));
        crate::test_support::online_lease(
            &c,
            "another-lease",
            "client-offer",
            "supplier",
            "other",
            &now.to_rfc3339(),
        );
        assert_eq!(available(), Some(false));
    }

    #[test]
    fn access_request_is_idempotent_and_rejection_enforces_cooldown() {
        let conn = access_request_connection();
        insert_paid_share_target(&conn, "seat-idempotent");
        let buyer = test_actor("buyer", "buyer@example.com");
        let supplier = test_actor("supplier", "supplier@example.com");
        let input = share_request_input("seat-idempotent");
        let now = test_request_time();

        let first = create_access_request_tx(&conn, &buyer, &input, now)
            .expect("create first access request");
        let duplicate = create_access_request_tx(&conn, &buyer, &input, now + Duration::minutes(1))
            .expect("return existing access request");
        assert_eq!(duplicate.id, first.id);
        assert_eq!(duplicate.revision, first.revision);

        reject_access_request_for_actor_tx(
            &conn,
            &supplier,
            &first.id,
            first.revision,
            "capacity is no longer available",
            &(now + Duration::minutes(2)).to_rfc3339(),
        )
        .expect("reject access request");
        let rejected =
            access_request_view_tx(&conn, &first.id).expect("read rejected access request");
        assert_eq!(rejected.status, ACCESS_REQUEST_REJECTED);
        assert_eq!(
            rejected.resolution_note.as_deref(),
            Some("capacity is no longer available")
        );

        let retry = create_access_request_tx(&conn, &buyer, &input, now + Duration::hours(1))
            .expect_err("enforce rejected request cooldown");
        assert!(matches!(
            retry,
            AppError::RateLimited {
                retry_after_secs,
                ..
            } if retry_after_secs > 0
        ));

        let reapplied = create_access_request_tx(&conn, &buyer, &input, now + Duration::hours(25))
            .expect("allow request after cooldown");
        assert_ne!(reapplied.id, first.id);
        assert_eq!(reapplied.status, ACCESS_REQUEST_REQUESTED);
    }

    #[test]
    fn access_request_notifications_are_transactional_and_idempotent() {
        let conn = access_request_connection();
        insert_paid_share_target(&conn, "seat-notifications");
        let buyer = test_actor("buyer", "buyer@example.com");
        let supplier = test_actor("supplier", "supplier@example.com");
        let input = share_request_input("seat-notifications");
        let now = test_request_time();
        let count = |kind: &str, recipient: &str| {
            conn.query_row(
                "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind=?1 AND recipient_user_id=?2",
                params![kind, recipient],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
        };
        let request = create_access_request_tx(&conn, &buyer, &input, now).unwrap();
        assert_eq!(count("market_access_requested", "supplier"), 1);
        create_access_request_tx(&conn, &buyer, &input, now + Duration::minutes(1)).unwrap();
        assert_eq!(count("market_access_requested", "supplier"), 1);
        approve_access_request_for_actor_tx(
            &conn,
            &supplier,
            &request.id,
            request.revision,
            &now.to_rfc3339(),
        )
        .unwrap();
        assert_eq!(count("market_access_approved", "buyer"), 1);
        approve_access_request_for_actor_tx(
            &conn,
            &supplier,
            &request.id,
            request.revision + 1,
            &now.to_rfc3339(),
        )
        .unwrap();
        assert_eq!(count("market_access_approved", "buyer"), 1);
        let outbox: (String, String, String) = conn
            .query_row(
                "SELECT object_kind,object_id,dedupe_key FROM market_notification_outbox
                 WHERE event_kind='market_access_approved'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(outbox.0, "market_access_request");
        assert_eq!(outbox.1, request.id);
        assert_eq!(outbox.2, format!("market_access:{}:approved", request.id));

        insert_paid_share_target(&conn, "seat-reject-notice");
        let rejecting_buyer = test_actor("rejecting-buyer", "rejecting-buyer@example.com");
        let rejected_request = create_access_request_tx(
            &conn,
            &rejecting_buyer,
            &share_request_input("seat-reject-notice"),
            now + Duration::minutes(2),
        )
        .unwrap();
        reject_access_request_for_actor_tx(
            &conn,
            &supplier,
            &rejected_request.id,
            rejected_request.revision,
            "capacity is no longer available",
            &(now + Duration::minutes(3)).to_rfc3339(),
        )
        .unwrap();
        assert_eq!(count("market_access_rejected", "rejecting-buyer"), 1);
        reject_access_request_for_actor_tx(
            &conn,
            &supplier,
            &rejected_request.id,
            rejected_request.revision + 1,
            "capacity is no longer available",
            &(now + Duration::minutes(4)).to_rfc3339(),
        )
        .unwrap();
        assert_eq!(count("market_access_rejected", "rejecting-buyer"), 1);
    }

    #[test]
    fn access_request_resolution_rejects_wrong_actors_and_stale_revisions() {
        let conn = access_request_connection();
        insert_paid_share_target(&conn, "seat-authorization");
        let buyer = test_actor("buyer", "buyer@example.com");
        let supplier = test_actor("supplier", "supplier@example.com");
        let other = test_actor("other", "other@example.com");
        let now = test_request_time();
        let request = create_access_request_tx(
            &conn,
            &buyer,
            &share_request_input("seat-authorization"),
            now,
        )
        .expect("create authorization request");

        assert!(matches!(
            approve_access_request_for_actor_tx(
                &conn,
                &other,
                &request.id,
                request.revision,
                &now.to_rfc3339(),
            ),
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            reject_access_request_for_actor_tx(
                &conn,
                &other,
                &request.id,
                request.revision,
                "not available",
                &now.to_rfc3339(),
            ),
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            approve_access_request_for_actor_tx(
                &conn,
                &supplier,
                &request.id,
                0,
                &now.to_rfc3339(),
            ),
            Err(AppError::Conflict(_))
        ));
        assert!(matches!(
            cancel_access_request_for_actor_tx(
                &conn,
                &other,
                &request.id,
                request.revision,
                &now.to_rfc3339(),
            ),
            Err(AppError::Forbidden(_))
        ));

        let cancelled = cancel_access_request_for_actor_tx(
            &conn,
            &buyer,
            &request.id,
            request.revision,
            &now.to_rfc3339(),
        )
        .expect("cancel own request");
        assert_eq!(cancelled.status, ACCESS_REQUEST_CANCELLED);
        assert_eq!(cancelled.revision, 2);
        assert_eq!(
            cancel_access_request_for_actor_tx(
                &conn,
                &buyer,
                &request.id,
                request.revision,
                &now.to_rfc3339(),
            )
            .expect("repeat request cancellation")
            .status,
            ACCESS_REQUEST_CANCELLED
        );
    }

    #[test]
    fn wallet_paid_access_needs_product_permission_but_not_legacy_credit_or_settlement() {
        let conn = access_request_connection();
        insert_paid_share_target(&conn, "seat-wallet-access");
        let buyer = test_actor("buyer", "buyer@example.com");
        let supplier = test_actor("supplier", "supplier@example.com");
        let now = test_request_time();
        conn.execute(
            "UPDATE market_finance_control SET mode = 'enabled',
             cutover_approved_at = ?1 WHERE id = 1",
            params![now.to_rfc3339()],
        )
        .unwrap();
        let before = market_eligibility_tx(
            &conn,
            &supplier.user_id,
            &buyer.user_id,
            &buyer.email,
            PRODUCT_SHARE,
            Some(1_000),
            Some("USD"),
        )
        .unwrap();
        assert_eq!(before.status, "access_required");
        let request = create_access_request_tx(
            &conn,
            &buyer,
            &share_request_input("seat-wallet-access"),
            now,
        )
        .unwrap();
        approve_access_request_for_actor_tx(
            &conn,
            &supplier,
            &request.id,
            request.revision,
            &now.to_rfc3339(),
        )
        .unwrap();
        let after = market_eligibility_tx(
            &conn,
            &supplier.user_id,
            &buyer.user_id,
            &buyer.email,
            PRODUCT_SHARE,
            Some(1_000),
            Some("USD"),
        )
        .unwrap();
        assert!(after.allowed);
        assert_eq!(after.status, "allowed");
    }

    #[test]
    fn batch_counterparty_updates_roll_back_on_stale_revision() {
        let conn = access_connection();
        let actor = test_actor("supplier", "supplier@example.com");
        let now = test_request_time().to_rfc3339();
        for (id, buyer_id, buyer_email) in [
            ("relationship-one", "buyer-one", "one@example.com"),
            ("relationship-two", "buyer-two", "two@example.com"),
        ] {
            conn.execute(
                "INSERT INTO market_counterparties (
                    id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
                    status, revision, created_at, updated_at
                 ) VALUES (?1, 'supplier', 'supplier@example.com', ?2, ?3,
                           'active', 1, ?4, ?4)",
                params![id, buyer_id, buyer_email, now],
            )
            .expect("insert batch test counterparty");
        }
        let rule = AccessRuleInput {
            product_kind: PRODUCT_SHARE.into(),
            pricing_kind: PRICING_FREE.into(),
            decision: DECISION_ALLOW.into(),
        };

        {
            let tx = conn.transaction().expect("begin batch test transaction");
            update_counterparty_tx(
                &tx,
                &actor,
                "relationship-one",
                1,
                None,
                std::slice::from_ref(&rule),
                &now,
            )
            .expect("apply first batch update");
            assert!(matches!(
                update_counterparty_tx(
                    &tx,
                    &actor,
                    "relationship-two",
                    0,
                    None,
                    std::slice::from_ref(&rule),
                    &now,
                ),
                Err(AppError::Conflict(_))
            ));
        }

        let revisions: Vec<i64> = conn
            .prepare("SELECT revision FROM market_counterparties ORDER BY id")
            .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
            .expect("read rolled back revisions");
        assert_eq!(revisions, vec![1, 1]);
        let rule_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM market_counterparty_access_rules",
                [],
                |row| row.get(0),
            )
            .expect("count rolled back rules");
        assert_eq!(rule_count, 0);
    }

    #[test]
    fn manual_allow_approves_request_and_open_policy_cancels_pending_scope() {
        let conn = access_request_connection();
        insert_paid_share_target(&conn, "seat-manual-resolution");
        let now = test_request_time();
        let first_buyer = test_actor("first-buyer", "first@example.com");
        let second_buyer = test_actor("second-buyer", "second@example.com");
        let first_request = create_access_request_tx(
            &conn,
            &first_buyer,
            &share_request_input("seat-manual-resolution"),
            now,
        )
        .expect("create manually approved request");
        set_product_access_decision_tx(
            &conn,
            "supplier",
            "supplier@example.com",
            &first_buyer.user_id,
            &first_buyer.email,
            PRODUCT_SHARE,
            PRICING_PAID,
            DECISION_ALLOW,
            "supplier",
            &(now + Duration::minutes(1)).to_rfc3339(),
        )
        .expect("manually allow requested scope");
        let manually_approved =
            access_request_view_tx(&conn, &first_request.id).expect("read manual approval");
        assert_eq!(manually_approved.status, ACCESS_REQUEST_APPROVED);
        assert_eq!(
            manually_approved.resolution_reason.as_deref(),
            Some("supplier_allowed_scope")
        );

        let second_request = create_access_request_tx(
            &conn,
            &second_buyer,
            &share_request_input("seat-manual-resolution"),
            now + Duration::minutes(2),
        )
        .expect("create request before opening policy");
        let denied_buyer = test_actor("denied-buyer", "denied@example.com");
        let denied_request = create_access_request_tx(
            &conn,
            &denied_buyer,
            &share_request_input("seat-manual-resolution"),
            now + Duration::minutes(2),
        )
        .expect("create denied buyer request");
        set_product_access_decision_tx(
            &conn,
            "supplier",
            "supplier@example.com",
            &denied_buyer.user_id,
            &denied_buyer.email,
            PRODUCT_SHARE,
            PRICING_PAID,
            DECISION_DENY,
            "supplier",
            &(now + Duration::minutes(2)).to_rfc3339(),
        )
        .expect("deny one pending buyer");
        conn.execute(
            "INSERT INTO market_supplier_access_policies(
                supplier_user_id,supplier_email,product_kind,pricing_kind,mode,revision,created_at,updated_at
             ) VALUES('supplier','supplier@example.com','share','paid','blacklist',1,?1,?1)",
            params![(now + Duration::minutes(3)).to_rfc3339()],
        )
        .expect("write opened access policy before cancellation");
        assert_eq!(
            cancel_access_requests_for_scope_tx(
                &conn,
                "supplier",
                PRODUCT_SHARE,
                PRICING_PAID,
                "supplier",
                &(now + Duration::minutes(3)).to_rfc3339(),
            )
            .expect("cancel scope requests"),
            2
        );
        let cancelled =
            access_request_view_tx(&conn, &second_request.id).expect("read policy cancellation");
        assert_eq!(cancelled.status, ACCESS_REQUEST_CANCELLED);
        assert_eq!(
            cancelled.resolution_reason.as_deref(),
            Some("access_policy_opened")
        );
        let opened: (String, String, String) = conn
            .query_row(
                "SELECT recipient_user_id,dedupe_key,payload_json FROM market_notification_outbox
                 WHERE event_kind='market_access_approved' AND object_id=?1",
                params![second_request.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read opened-policy notification");
        assert_eq!(opened.0, second_buyer.user_id);
        assert_eq!(
            opened.1,
            format!("market_access:{}:opened", second_request.id)
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&opened.2).unwrap()["opened"],
            true
        );
        let denied_notices: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM market_notification_outbox
                 WHERE event_kind='market_access_approved' AND object_id=?1",
                params![denied_request.id],
                |row| row.get(0),
            )
            .expect("count denied buyer notifications");
        assert_eq!(denied_notices, 0);
    }

    #[test]
    fn requests_already_allowed_by_the_current_policy_leave_the_pending_inbox() {
        let conn = access_connection();
        let now = test_request_time().to_rfc3339();
        conn.execute(
            "INSERT INTO market_access_requests (
                id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
                product_kind, pricing_kind, target_kind, target_id, target_label,
                pricing_model, cycle_price_minor, billing_interval, currency,
                status, revision, requested_at
             ) VALUES ('legacy-request', 'supplier', 'supplier@example.com', 'buyer',
                       'buyer@example.com', 'client_host', 'paid', 'client_host', 'host-1',
                       'host-1', 'prepaid_calendar_month', 900, 'calendar_month', 'USD',
                       'requested', 1, ?1)",
            params![now],
        )
        .expect("insert legacy pending request");
        let count = || {
            conn.prepare(
                "SELECT buyer_user_id, buyer_email, product_kind, pricing_kind
                 FROM market_access_requests WHERE supplier_user_id='supplier' AND status='requested'",
            )
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                        ))
                    })?
                    .collect::<crate::db::Result<Vec<_>>>()
            })
            .expect("read pending requests")
            .into_iter()
            .filter(|(buyer, email, product, pricing)| {
                !product_access_allowed_tx(&conn, "supplier", buyer, email, product, pricing)
                    .expect("check current access")
            })
            .count()
        };
        assert_eq!(
            count(),
            0,
            "default-open Client access makes the old request unnecessary"
        );
        conn.execute(
            "INSERT INTO market_supplier_access_policies(
                supplier_user_id,supplier_email,product_kind,pricing_kind,mode,revision,created_at,updated_at
             ) VALUES('supplier','supplier@example.com','client_host','paid','whitelist',1,?1,?1)",
            params![now],
        )
        .expect("choose approval-first policy");
        assert_eq!(
            count(),
            1,
            "an approval-first seller still has a real pending request"
        );
    }

    #[test]
    fn client_paid_access_defaults_open_but_explicit_denial_and_revocation_still_close_it() {
        let conn = access_connection();
        let now = Utc::now().to_rfc3339();
        assert!(
            product_access_allowed_tx(
                &conn,
                "supplier",
                "buyer",
                "buyer@example.com",
                PRODUCT_CLIENT_HOST,
                PRICING_PAID,
            )
            .expect("check default paid Client access")
        );
        set_product_access_decision_tx(
            &conn,
            "supplier",
            "supplier@example.com",
            "buyer",
            "buyer@example.com",
            PRODUCT_CLIENT_HOST,
            PRICING_PAID,
            DECISION_DENY,
            "supplier",
            &now,
        )
        .expect("deny paid Client access");
        assert!(
            !product_access_allowed_tx(
                &conn,
                "supplier",
                "buyer",
                "buyer@example.com",
                PRODUCT_CLIENT_HOST,
                PRICING_PAID,
            )
            .expect("denied buyer remains closed")
        );
        set_product_access_decision_tx(
            &conn,
            "supplier",
            "supplier@example.com",
            "buyer",
            "buyer@example.com",
            PRODUCT_CLIENT_HOST,
            PRICING_PAID,
            DECISION_ALLOW,
            "supplier",
            &now,
        )
        .expect("allow paid Client access");
        conn.execute(
            "UPDATE market_counterparties SET status='revoked',revoked_at=?1
             WHERE supplier_user_id='supplier' AND buyer_user_id='buyer'",
            params![now],
        )
        .expect("revoke buyer relationship");
        assert!(
            !product_access_allowed_tx(
                &conn,
                "supplier",
                "buyer",
                "buyer@example.com",
                PRODUCT_CLIENT_HOST,
                PRICING_PAID,
            )
            .expect("revoked relationship remains closed")
        );
    }

    #[test]
    fn explicit_denial_blocks_client_access_application_creation() {
        let conn = access_request_connection();
        let now = test_request_time();
        conn.execute("INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,owner_email,owner_verified_at,market_lease_v1)
            VALUES('denied-client','test','linux','1','now','now','local-test','supplier@example.com','now',1)",[]).unwrap();
        conn.execute("INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,created_at,updated_at)
            VALUES('denied-client','supplier@example.com','denied-client','now','now')",[]).unwrap();
        conn.execute("INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,updated_at,healthy,observed_at,check_json)
            VALUES('denied-client','supplier','supplier@example.com','listed',1,1,795,unixepoch(),1,unixepoch(),json_object('exclusiveManagement',json('true')))",[]).unwrap();
        conn.execute(
            "INSERT INTO market_supplier_access_policies(supplier_user_id,supplier_email,product_kind,pricing_kind,mode,revision,created_at,updated_at)
             VALUES('supplier','supplier@example.com','client_host','paid','whitelist',1,?1,?1)",
            params![now.to_rfc3339()],
        )
        .unwrap();
        let buyer = test_actor("buyer", "buyer@example.com");
        let input = CreateAccessRequest {
            target_kind: TARGET_CLIENT_HOST.into(),
            target_id: "denied-client".into(),
        };
        set_product_access_decision_tx(
            &conn,
            "supplier",
            "supplier@example.com",
            &buyer.user_id,
            &buyer.email,
            PRODUCT_CLIENT_HOST,
            PRICING_PAID,
            DECISION_DENY,
            "supplier",
            &now.to_rfc3339(),
        )
        .expect("deny buyer");
        assert!(create_access_request_tx(&conn, &buyer, &input, now).is_err());
    }

    #[test]
    fn access_defaults_are_split_and_preapproved_email_binds_per_scope() {
        let conn = access_connection();
        let now = Utc::now().to_rfc3339();
        assert!(
            product_access_allowed_tx(
                &conn,
                "supplier",
                "buyer",
                "buyer@example.com",
                PRODUCT_SHARE,
                PRICING_FREE,
            )
            .expect("check default free Share access")
        );
        assert!(
            !product_access_allowed_tx(
                &conn,
                "supplier",
                "buyer",
                "buyer@example.com",
                PRODUCT_SHARE,
                PRICING_PAID,
            )
            .expect("check default paid Share access")
        );
        conn.execute(
            "INSERT INTO market_counterparties (
                id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
                status, revision, created_at, updated_at
             ) VALUES ('relationship', 'supplier', 'supplier@example.com', NULL,
                       'buyer@example.com', 'active', 1, ?1, ?1)",
            params![now],
        )
        .expect("insert email-only counterparty");
        upsert_access_rule_tx(
            &conn,
            "relationship",
            &AccessRuleInput {
                product_kind: PRODUCT_SHARE.into(),
                pricing_kind: PRICING_PAID.into(),
                decision: DECISION_ALLOW.into(),
            },
            &now,
        )
        .expect("allow preapproved Share access");
        assert!(
            product_access_allowed_tx(
                &conn,
                "supplier",
                "buyer",
                "BUYER@example.com",
                PRODUCT_SHARE,
                PRICING_PAID,
            )
            .expect("check preapproved Share access")
        );

        let tx = conn.transaction().expect("begin account binding");
        ensure_product_access_tx(
            &tx,
            "supplier",
            "buyer",
            "buyer@example.com",
            PRODUCT_SHARE,
            PRICING_PAID,
        )
        .expect("bind preapproved account");
        tx.commit().expect("commit account binding");
        let bound_user_id: String = conn
            .query_row(
                "SELECT buyer_user_id FROM market_counterparties WHERE id = 'relationship'",
                [],
                |row| row.get(0),
            )
            .expect("read bound account");
        assert_eq!(bound_user_id, "buyer");
    }

    #[test]
    fn risky_open_policies_require_explicit_acknowledgement() {
        assert_eq!(
            default_access_mode(PRODUCT_SHARE, PRICING_FREE),
            MODE_BLACKLIST
        );
        assert_eq!(
            default_access_mode(PRODUCT_SHARE, PRICING_PAID),
            MODE_WHITELIST
        );
        assert_eq!(
            default_access_mode(PRODUCT_CLIENT_HOST, PRICING_PAID),
            MODE_BLACKLIST
        );
        assert!(validate_policy_transition(MODE_WHITELIST, MODE_BLACKLIST, false).is_err());
        validate_policy_transition(MODE_WHITELIST, MODE_BLACKLIST, true).unwrap();
        validate_policy_transition(MODE_BLACKLIST, MODE_BLACKLIST, false).unwrap();
    }

    #[test]
    fn product_decision_update_does_not_reactivate_a_revoked_relationship() {
        let conn = access_connection();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO market_counterparties (
                id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
                status, revision, created_at, updated_at, revoked_at
             ) VALUES ('relationship', 'supplier', 'supplier@example.com', 'buyer',
                       'buyer@example.com', 'revoked', 2, ?1, ?1, ?1)",
            params![now],
        )
        .expect("insert revoked counterparty");

        set_product_access_decision_tx(
            &conn,
            "supplier",
            "supplier@example.com",
            "buyer",
            "buyer@example.com",
            PRODUCT_SHARE,
            PRICING_FREE,
            DECISION_DENY,
            "supplier",
            &now,
        )
        .expect("deny future Share access");

        let relationship: (String, Option<String>, i64) = conn
            .query_row(
                "SELECT status, revoked_at, revision FROM market_counterparties
                 WHERE id = 'relationship'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read preserved counterparty state");
        assert_eq!(relationship, ("revoked".into(), Some(now), 3));
        assert!(
            !product_access_allowed_tx(
                &conn,
                "supplier",
                "buyer",
                "buyer@example.com",
                PRODUCT_SHARE,
                PRICING_FREE,
            )
            .expect("keep revoked Share access denied")
        );
    }

    #[test]
    fn update_requests_require_expected_revision() {
        assert!(
            serde_json::from_value::<UpdatePolicyRequest>(serde_json::json!({
                "mode": "whitelist"
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<UpdateCounterpartyRequest>(serde_json::json!({
                "accessRules": []
            }))
            .is_err()
        );
    }

    #[test]
    fn counterparty_email_uses_deliverable_address_validation() {
        assert_eq!(
            normalize_email(" Buyer+Market@Example.com ").expect("normalize valid email"),
            "buyer+market@example.com"
        );
        for invalid in [
            "buyer@",
            "buyer@example",
            "buyer@@example.com",
            "买家@example.com",
        ] {
            assert!(normalize_email(invalid).is_err(), "accepted {invalid}");
        }
    }
}
