//! User-scoped in-app business events. Delivery retries, reminders and channel
//! settings never generate additional inbox entries or mark an entry as read.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, header::CACHE_CONTROL};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ServerState;
use crate::db::{Connection, OptionalExtension, TransactionBehavior, params};
use crate::error::AppError;

mod ended;

const PAGE_SIZE: usize = 50;
const NO_STORE: [(axum::http::header::HeaderName, &str); 1] =
    [(CACHE_CONTROL, "private, no-store")];

// Recipient and role checks apply to every operation, including cursor lookup,
// unread counts and mark-all. The client cannot choose an audience or recipient.
fn visible_sql(query: &str) -> String {
    format!("WITH scoped AS (
    SELECT 'market:' || id AS id,
        CASE WHEN event_kind IN ('client_price_increase','client_price_changed','client_ai_unreachable','client_lease_expiring','client_lease_changed',
            'client_lease_down','client_lease_back','client_lease_exit_free',
            'client_console_down','client_console_back','chat_reply') THEN 'client' WHEN event_kind IN (
            'contract_suspended', 'contract_resumed', 'contract_terminating_soon',
            'contract_terminated', 'service_status_summary', 'dispute_resolved',
            'client_termination_claim', 'client_termination_settled', 'share_termination_updated',
            'share_access_granted', 'share_access_ended', 'share_free_ended', 'share_free_listed',
            'share_quota_low', 'share_quota_exhausted',
            'share_daily_quota_low', 'share_daily_quota_used',
            'share_account_failed', 'share_account_ok',
            'market_maintenance', 'share_daily_down', 'share_daily_back', 'share_daily_listing_idle', 'share_daily_ending', 'share_listing_expiring', 'share_daily_order_failed', 'share_daily_order_waiting', 'share_daily_changed',
            'share_daily_renewal', 'share_daily_renewal_short', 'share_daily_paused',
            'token_claim','share_daily_claim','token_key_limit_low', 'token_key_limit_used', 'token_price_blocked', 'token_price_up', 'secret_exposed', 'usage_high',
            'token_listing_stopped', 'token_listing_resumed', 'token_offer_changed', 'login_password_changed', 'login_new_device', 'token_source_expiring',
            'share_account_low', 'share_account_used_up'
        ) THEN 'service' ELSE 'wallet' END AS category,
        event_kind, object_kind, object_id, payload_json, read_at,
        CAST(ROUND((julianday(created_at) - 2440587.5) * 86400000) AS INTEGER) AS sort_at,
        'market' AS source, rowid AS source_rowid, 'market' AS audience_scope, dedupe_key AS event_key,
        created_at AS source_time
    FROM market_notification_outbox WHERE recipient_user_id = ?1
        AND event_kind NOT IN ('email_check','owner_alert')
        AND ((object_kind NOT IN ('share_access','account_quota') AND event_kind NOT IN ('share_account_failed','client_console_down')) OR delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
        AND (object_kind NOT IN ('token_price','secret_exposure','usage_comparison','token_verification') OR delivered_channels IS NOT 'superseded')
        AND (event_kind!='voucher_seller_changed' OR delivered_channels IS NOT 'superseded' OR NOT json_valid(payload_json) OR json_extract(payload_json,'$.rate') IS NULL)
        AND (event_kind!='voucher_order_updated' OR NOT json_valid(payload_json) OR json_extract(payload_json,'$.action') IS NOT 'paymentReminder'
            OR EXISTS(SELECT 1 FROM market_voucher_orders o WHERE o.id=market_notification_outbox.object_id
                AND o.buyer=?1 AND o.state='awaiting_payment' AND julianday(o.deadline)>julianday('now')))
        AND (event_kind!='voucher_order_updated' OR NOT json_valid(payload_json) OR json_extract(payload_json,'$.action') IS NOT 'overdue'
            OR EXISTS(SELECT 1 FROM market_voucher_orders o WHERE o.id=market_notification_outbox.object_id
                AND ?1 IN (o.buyer,o.seller) AND o.state='paid'))
        AND (event_kind!='voucher_order_updated' OR NOT json_valid(payload_json) OR CASE
            WHEN json_extract(payload_json,'$.action')='appealed' THEN
                EXISTS(SELECT 1 FROM market_voucher_orders o WHERE o.id=market_notification_outbox.object_id
                    AND {} IS NOT NULL AND o.version=json_extract(payload_json,'$.version'))
            WHEN json_extract(payload_json,'$.action') IN ('asked','reversed')
                OR (json_extract(payload_json,'$.action')='note' AND json_extract(payload_json,'$.status')='delivered')
            THEN EXISTS(SELECT 1 FROM market_voucher_orders o WHERE o.id=market_notification_outbox.object_id
                AND o.state=json_extract(payload_json,'$.status')
                AND (json_extract(payload_json,'$.action')!='asked' OR ?1 IN (o.buyer,o.seller))
                AND (o.state='disputed' OR o.late_state='open' OR (o.state='delivered' AND {} IS NOT NULL)))
            ELSE 1 END)
    UNION ALL
    SELECT e.id,
        CASE WHEN e.event_kind = 'share_termination_updated' THEN 'service' ELSE e.category END AS category,
        e.event_kind, e.object_kind, e.object_id,
        e.payload_json, r.read_at, e.created_at_ms AS sort_at, 'event' AS source, e.rowid AS source_rowid,
        e.scope, '', e.created_at_ms
    FROM user_notification_events e
    LEFT JOIN user_notification_reads r ON r.notification_id = e.id AND r.user_id = ?1
    WHERE (e.scope = 'user' AND e.recipient_email = ?2)
       OR (e.scope = 'owner' AND ?3 = 1 AND NOT EXISTS (
           SELECT 1 FROM user_notification_events personal
           WHERE personal.id = CASE WHEN json_valid(e.payload_json) THEN json_extract(e.payload_json, '$.clientEventId') END
             AND personal.scope = 'user' AND personal.recipient_email = ?2
       ))
), visible AS (
    SELECT * FROM scoped s
    WHERE (s.event_kind!='chat_reply' OR NOT json_valid(s.payload_json) OR (json_extract(s.payload_json,'$.merged') IS NULL
           AND coalesce(json_extract(s.payload_json,'$.count'),1)>0))
      AND (s.source != 'event' OR s.event_kind != 'client_termination_started'
       OR s.object_kind != 'client_termination' OR NOT EXISTS (
           SELECT 1 FROM market_notification_outbox m INDEXED BY idx_market_notification_outbox_service
           WHERE m.object_kind = 'client_termination' AND m.object_id = s.object_id
             AND m.event_kind = 'client_termination_settled'
             AND m.recipient_user_id = ?1 AND m.audience = 'provider'
       ))
) {query}", crate::market_vouchers::restriction_sql(), crate::market_vouchers::open_reversal_sql("o.id"))
}

fn db_error(context: &'static str) -> impl FnOnce(crate::db::Error) -> AppError {
    move |error| AppError::Internal(format!("{context} failed: {error}"))
}

struct Viewer<'a> {
    user_id: &'a str,
    email: &'a str,
    owner: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NotificationView {
    id: String,
    category: String,
    event_kind: String,
    object_kind: String,
    object_id: String,
    payload: Value,
    read_at: Option<String>,
    ended: bool,
    created_at: String,
    #[serde(skip)]
    occurred_at: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FeedPage {
    items: Vec<NotificationView>,
    next_cursor: Option<String>,
    unread: i64,
    read_through: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FeedQuery {
    cursor: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadRequest {
    /// Mark-all is bounded by the newest event the user actually loaded.
    through: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReadBoundary {
    user_id: String,
    market: i64,
    event: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadResult {
    unread: i64,
    read_at: String,
}

fn position_tx(conn: &Connection, viewer: &Viewer<'_>, id: &str) -> Result<i64, AppError> {
    // A settlement can hide the last row between pages or before a click.
    // Its position remains scoped to the same viewer. Writes still use visible.
    conn.query_row(
        &visible_sql("SELECT sort_at FROM scoped WHERE id = ?4"),
        params![viewer.user_id, viewer.email, viewer.owner, id],
        |row| row.get(0),
    )
    .optional()
    .map_err(db_error("read notification position"))?
    .ok_or_else(|| AppError::BadRequest("notification is unavailable".into()))
}

#[cfg(test)]
fn unread_tx(conn: &Connection, viewer: &Viewer<'_>) -> Result<i64, AppError> {
    unread_with_routes_tx(conn, viewer, None)
}

fn unread_with_routes_tx(
    conn: &Connection,
    viewer: &Viewer<'_>,
    routes: Option<&crate::proxy::ProxyRegistry>,
) -> Result<i64, AppError> {
    let unread: i64 = conn
        .query_row(
            &visible_sql("SELECT COUNT(*) FROM visible WHERE read_at IS NULL"),
            params![viewer.user_id, viewer.email, viewer.owner],
            |row| row.get(0),
        )
        .map_err(db_error("count notification center unread"))?;
    Ok(unread - ended::past_unread(conn, viewer, &mut [], routes))
}

#[cfg(test)]
fn feed_tx(
    conn: &Connection,
    viewer: &Viewer<'_>,
    cursor: Option<&str>,
) -> Result<FeedPage, AppError> {
    feed_with_routes_tx(conn, viewer, cursor, None)
}

fn feed_with_routes_tx(
    conn: &Connection,
    viewer: &Viewer<'_>,
    cursor: Option<&str>,
    routes: Option<&crate::proxy::ProxyRegistry>,
) -> Result<FeedPage, AppError> {
    let snapshot = (!conn.is_page()).then(|| conn.page());
    let conn = snapshot.as_ref().unwrap_or(conn);
    let mut page = visible_page_tx(conn, viewer, cursor)?;
    page.unread -= ended::past_unread(conn, viewer, &mut page.items, routes);
    enrich_page(conn, viewer, &mut page.items);
    Ok(page)
}

fn enrich_page(conn: &Connection, viewer: &Viewer<'_>, items: &mut [NotificationView]) {
    use crate::db::By;
    let ts = conn.page_time().timestamp_millis();
    let current_quota = |n: &NotificationView| {
        matches!(
            n.event_kind.as_str(),
            "share_daily_quota_low" | "share_daily_quota_used"
        ) && n.payload["day"].as_i64() == Some(ts.div_euclid(86_400_000))
    };
    let live = items.iter().filter(|n| !n.ended);
    crate::share_daily::orders::prepare_advice(
        conn,
        viewer.user_id,
        live.clone()
            .filter(|n| {
                current_quota(n)
                    || (n.event_kind == "share_daily_ended" && n.payload["trial"] == true)
            })
            .filter_map(|n| n.payload["subscriptionId"].as_str()),
    );
    for (kind, by) in [("share_daily_pool", By::Pool), ("client_host", By::Client)] {
        conn.page_keys(
            by,
            live.clone()
                .filter(|n| {
                    n.event_kind == "market_access_approved" && n.payload["targetKind"] == kind
                })
                .filter_map(|n| n.payload["targetId"].as_str()),
        );
    }
    conn.page_keys(
        By::Subscription,
        live.clone()
            .filter(|n| n.event_kind == "share_daily_renewal" && n.payload["fit"].is_object())
            .filter_map(|n| n.payload["subscriptionId"].as_str()),
    );
    let offers = crate::share_daily::plan_advice::prepare_rechecks(
        conn,
        live.filter_map(|n| {
            if n.event_kind == "market_access_approved"
                && n.payload["targetKind"] == "share_daily_offer"
            {
                n.payload["targetId"].as_str()
            } else {
                n.payload["planAdvice"]["offerId"].as_str()
            }
        }),
    )
    .ok();
    let mut fit_available = true;
    for item in items {
        if item.category == "system" {
            crate::notification_compose::repair_legacy_client_alert(
                &item.event_kind,
                &mut item.payload,
            );
        }
        if item.event_kind == "voucher_order_updated"
            && item.payload["action"] == "paymentReminder"
            && let Some(deadline) = item.payload["dueAt"].as_str()
            && let Ok(left) =
                crate::market_vouchers::payment_minutes_left(deadline, &crate::market_wallet::now())
        {
            item.payload["minutes"] = json!(left.max(1));
        }
        if item.ended {
            if let Some(fields) = item.payload.as_object_mut() {
                fields.remove("planAdvice");
                fields.remove("fit");
            }
        }
        if item.event_kind == "share_daily_renewal" && item.payload["fit"].is_object() {
            fit_available = fit_available
                && crate::share_daily::renewal_plan::filter_fit_tx(
                    conn,
                    viewer.user_id,
                    &mut item.payload,
                )
                .is_ok();
            if !fit_available {
                item.payload["fit"].take();
            }
        }
        if let Some(id) = item.payload["planAdvice"]["offerId"].as_str()
            && !offers.as_ref().is_some_and(|ids| ids.contains(id))
        {
            item.payload["planAdvice"].take();
        }
        if matches!(
            item.event_kind.as_str(),
            "share_daily_quota_low" | "share_daily_quota_used"
        ) && (item.ended || !current_quota(item))
        {
            if let Some(fields) = item.payload.as_object_mut() {
                fields.remove("overflowLimitUsd");
                fields.remove("canAdd");
            }
        } else if !item.ended {
            crate::market_notifications::recheck_advice(
                conn,
                viewer.user_id,
                &item.event_kind,
                &mut item.payload,
                ts,
            );
        } else if crate::market_notifications::is_tenant_lease_advice(
            &item.event_kind,
            &item.payload,
        ) {
            item.payload["rentalsPaused"] = Value::Null;
        }
        if matches!(
            item.event_kind.as_str(),
            "topup_review_required" | "topup_payment_not_found"
        ) {
            item.payload["orderId"] = json!(item.object_id);
        }
        let termination = matches!(
            item.event_kind.as_str(),
            "client_termination_settled" | "client_termination_claim"
        );
        if termination && let Some(fields) = item.payload.as_object_mut() {
            fields.remove("claim");
            fields.remove("note");
        }
        if ((item.object_kind == "share_daily" && item.payload["items"].is_array())
            || (termination && item.payload.is_object())
            || (matches!(
                item.event_kind.as_str(),
                "share_daily_sold" | "share_daily_started"
            ) && item.payload["whole"].is_boolean())
            || (item.payload["role"].is_string()
                && crate::market_notifications::updates::action(&item.event_kind, &item.payload)
                    .is_some())
            || item.payload.get("leaseId").is_some()
            || item.payload.get("shortfallUnits").is_some()
            || (item.event_kind == "share_daily_paused" && item.payload["waitingStart"] == true)
            || item.payload.get("overflowLimitUsd").is_some()
            || item.payload["overdue"] == true
            || item.payload["validUntilMs"].is_i64()
            || (item.event_kind == "voucher_seller_changed" && item.payload["rate"].is_string())
            || matches!(
                item.event_kind.as_str(),
                "finance_hold"
                    | "topup_review_required"
                    | "topup_payment_not_found"
                    | "topup_closed_unpaid"
                    | "topup_credited_received"
                    | "topup_refunded"
                    | "topup_reversed"
                    | "topup_duplicate_payment"
                    | "market_sold"
                    | "seller_income_week"
                    | "market_maintenance"
                    | "share_daily_changed"
                    | "share_daily_quota_low"
                    | "share_daily_quota_used"
                    | "market_access_approved"
                    | "share_daily_order_failed"
                    | "share_daily_order_waiting"
                    | "token_claim"
                    | "share_daily_claim"
                    | "token_price_blocked"
                    | "token_price_up"
                    | "token_key_limit_low"
                    | "token_key_limit_used"
                    | "token_offer_changed"
                    | "token_source_expiring"
                    | "secret_exposed"
                    | "login_password_changed"
                    | "login_new_device"
                    | "usage_high"
            ))
            && let Some(copy) =
                crate::market_notifications::localized_copy(&item.event_kind, &item.payload)
        {
            item.payload["titleZh"] = json!(copy.title_zh);
            item.payload["title"] = json!(copy.title_en);
            item.payload["summaryZh"] = json!(copy.zh);
            item.payload["summaryEn"] = json!(copy.en);
        }
    }
    if !fit_available || offers.is_none() {
        tracing::warn!("notification advice unavailable; omitting unverified suggestions");
    }
}

// Count all visible rows without a read receipt in the boundary query.
// Only candidates for the history rules need a second look at the payload.
fn visible_page_tx(
    conn: &Connection,
    viewer: &Viewer<'_>,
    cursor: Option<&str>,
) -> Result<FeedPage, AppError> {
    let cursor_at = cursor.map(|id| position_tx(conn, viewer, id)).transpose()?;
    let mut statement = conn.prepare(&visible_sql(&format!(
        ", page AS (
            SELECT id, category, event_kind, object_kind, object_id, payload_json, read_at, sort_at
            FROM visible WHERE (?4 IS NULL OR sort_at < ?4 OR (sort_at = ?4 AND id < ?5))
            ORDER BY sort_at DESC, id DESC LIMIT {}
         )
         SELECT page.*, s.share_id, s.whole, CASE WHEN s.provider_user_id=?1 THEN s.buyer_email END
         FROM page LEFT JOIN share_daily_subscriptions s
           ON s.id=page.object_id AND s.kind='paid' AND page.object_kind='share_daily'
           AND page.event_kind IN ('share_daily_sold','share_daily_started','share_daily_ended','share_daily_claim')
           AND CASE WHEN json_valid(page.payload_json) THEN json_type(page.payload_json,'$.items') IS NULL END
         ORDER BY page.sort_at DESC, page.id DESC", PAGE_SIZE + 1
    ))).map_err(db_error("prepare notification center"))?;
    let mut items = statement
        .query_map(
            params![
                viewer.user_id,
                viewer.email,
                viewer.owner,
                cursor_at,
                cursor
            ],
            |row| {
                let payload: String = row.get(5)?;
                let mut payload = serde_json::from_str::<Value>(&payload)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let event_kind: String = row.get(2)?;
                crate::market_notifications::strip_group_keys(&event_kind, &mut payload);
                // Only enrich the bell response. Delivery always reads the original outbox.
                if let Some(share) = row.get::<_, Option<String>>(8)?
                    && payload.is_object()
                    && payload.get("items").is_none()
                    && payload["trial"] != true
                {
                    payload["shareId"] = json!(share);
                    payload["whole"] = json!(row.get::<_, bool>(9)?);
                    if payload["role"] == "provider"
                        && let Some(email) = row.get::<_, Option<String>>(10)?
                    {
                        payload["buyerEmail"] = json!(email);
                    }
                }
                let millis: i64 = row.get(7)?;
                Ok(NotificationView {
                    id: row.get(0)?,
                    category: row.get(1)?,
                    event_kind,
                    object_kind: row.get(3)?,
                    object_id: row.get(4)?,
                    payload,
                    read_at: row.get(6)?,
                    ended: false,
                    created_at: DateTime::from_timestamp_millis(millis)
                        .unwrap_or_default()
                        .to_rfc3339(),
                    occurred_at: millis.div_euclid(1000),
                })
            },
        )
        .map_err(db_error("query notification center"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error("read notification center"))?;
    let more = items.len() > PAGE_SIZE;
    items.truncate(PAGE_SIZE);
    let next_cursor = more
        .then(|| items.last().map(|item| item.id.clone()))
        .flatten();
    let (market, event, unread): (i64, i64, i64) = conn
        .query_row(
            &visible_sql(
                "SELECT COALESCE(MAX(CASE WHEN source = 'market' THEN source_rowid END), 0),
                COALESCE(MAX(CASE WHEN source = 'event' THEN source_rowid END), 0),
                COUNT(*) FILTER (WHERE read_at IS NULL) FROM visible",
            ),
            params![viewer.user_id, viewer.email, viewer.owner],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(db_error("read notification center boundary"))?;
    let read_through = if market == 0 && event == 0 {
        None
    } else {
        let boundary = serde_json::to_vec(&ReadBoundary {
            user_id: viewer.user_id.to_string(),
            market,
            event,
        })
        .map_err(|error| {
            AppError::Internal(format!("encode notification boundary failed: {error}"))
        })?;
        Some(format!("v1.{}", URL_SAFE_NO_PAD.encode(boundary)))
    };
    Ok(FeedPage {
        items,
        next_cursor,
        unread,
        read_through,
    })
}

fn read_boundary_tx(
    conn: &Connection,
    viewer: &Viewer<'_>,
    id: &str,
    input: &ReadRequest,
) -> Result<ReadBoundary, AppError> {
    let boundary = if id == "all" {
        let invalid = || AppError::BadRequest("invalid notification boundary".into());
        let encoded = input
            .through
            .as_deref()
            .filter(|s| s.len() <= 1024)
            .and_then(|s| s.strip_prefix("v1."))
            .ok_or_else(invalid)?;
        let decoded = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
        let boundary: ReadBoundary = serde_json::from_slice(&decoded).map_err(|_| invalid())?;
        if boundary.user_id != viewer.user_id || boundary.market < 0 || boundary.event < 0 {
            return Err(invalid());
        }
        boundary
    } else {
        position_tx(conn, viewer, id)?;
        ReadBoundary {
            user_id: viewer.user_id.to_string(),
            market: 0,
            event: 0,
        }
    };
    Ok(boundary)
}

fn mark_read_tx(
    conn: &Connection,
    viewer: &Viewer<'_>,
    id: &str,
    boundary: &ReadBoundary,
) -> Result<String, AppError> {
    let read_at = Utc::now().to_rfc3339();
    // Source high-water marks, not event timestamps: a delayed/backdated event
    // or two inserts in the same millisecond must not be silently marked read.
    let targets = "SELECT id FROM visible WHERE read_at IS NULL AND
        (id = ?4 OR (?4 = 'all' AND ((source = 'market' AND source_rowid <= ?5)
            OR (source = 'event' AND source_rowid <= ?6))))";
    conn.execute(
        &visible_sql(&format!(
            "UPDATE market_notification_outbox SET read_at = COALESCE(read_at, ?7)
        WHERE recipient_user_id = ?1 AND 'market:' || id IN ({targets})"
        )),
        params![
            viewer.user_id,
            viewer.email,
            viewer.owner,
            id,
            boundary.market,
            boundary.event,
            read_at
        ],
    )
    .map_err(db_error("mark market notifications read"))?;
    conn.execute(
        &visible_sql(&format!(
            "INSERT OR IGNORE INTO user_notification_reads (user_id, notification_id, read_at)
        SELECT ?1, e.id, ?7 FROM user_notification_events e WHERE e.id IN ({targets})"
        )),
        params![
            viewer.user_id,
            viewer.email,
            viewer.owner,
            id,
            boundary.market,
            boundary.event,
            read_at
        ],
    )
    .map_err(db_error("mark notification center events read"))?;
    Ok(read_at)
}

#[cfg(test)]
fn read_for_test(
    conn: &Connection,
    viewer: &Viewer<'_>,
    id: &str,
    input: &ReadRequest,
) -> Result<ReadResult, AppError> {
    let boundary = read_boundary_tx(conn, viewer, id, input)?;
    let read_at = mark_read_tx(conn, viewer, id, &boundary)?;
    Ok(ReadResult {
        unread: unread_tx(conn, viewer)?,
        read_at,
    })
}

async fn session(
    state: &ServerState,
    headers: &HeaderMap,
) -> Result<crate::models::AuthSession, AppError> {
    crate::api::resolve_router_session(state, headers)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))
}

async fn todos(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let actor = session(&state, &headers).await?;
    let owner = crate::api::is_finance_owner(&state.config, &actor.email);
    let c = state.store.conn.lock().await;
    let tx = c.transaction_with_behavior(TransactionBehavior::Deferred)?;
    let catalog = owner.then(|| state.store.pricing_catalog());
    let page = crate::market_todos::of(
        &tx,
        &actor.user_id,
        catalog
            .as_deref()
            .map(|v| (state.store.market_email.as_str(), v)),
        chrono::Utc::now().timestamp_millis(),
    )?;
    tx.commit()?;
    Ok((NO_STORE, Json(page)))
}

async fn list_feed(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<FeedQuery>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let reader = state.clone();
    let mut page = state
        .store
        .read(move |c| {
            let session = crate::api::notification_session_tx(&reader, c, &headers)?
                .ok_or_else(|| AppError::Unauthorized("login required".into()))?;
            let viewer = Viewer {
                user_id: &session.user_id,
                email: &session.email,
                owner: crate::api::is_finance_owner(&reader.config, &session.email),
            };
            feed_with_routes_tx(c, &viewer, query.cursor.as_deref(), Some(&reader.proxy))
        })
        .await?;
    let legacy = |item: &NotificationView| {
        item.category == "system"
            && item.payload["ruleVersion"] != 2
            && (item.payload["kind"] == "ssh_emfile"
                || (item.payload["kind"] == "llm_error_rate"
                    && item.event_kind == "operator_alert_resolved"))
    };
    let cutoffs = page
        .items
        .iter()
        .filter(|i| legacy(i))
        .map(|i| (i.object_id.clone(), i.occurred_at))
        .collect::<std::collections::HashMap<_, _>>();
    if !cutoffs.is_empty() {
        // Retention of the two databases is independent. Preserve the user's feed
        // even if the original transitions are unavailable.
        let mut evidence = state
            .alerting
            .store()
            .alert_trigger_evidence(cutoffs)
            .await
            .unwrap_or_default();
        for item in page.items.iter_mut().filter(|i| legacy(i)) {
            let trigger = evidence.remove(&item.object_id);
            let available = trigger.is_some();
            let facts = serde_json::json!({"trigger":trigger, "reason":item.payload["reason"]});
            let kind = item.payload["kind"].as_str().unwrap_or_default();
            let is_fd = kind == "ssh_emfile";
            let state = if item.event_kind == "operator_alert_resolved" {
                "resolved"
            } else {
                "firing"
            };
            let copy = crate::notification_compose::alert_copy(kind, "", state, &facts);
            if is_fd {
                item.payload["titleZh"] = copy.title_zh.into();
                item.payload["title"] = copy.title_en.into();
            }
            for (key, summary) in [
                ("summaryZh", copy.summary_zh),
                ("summaryEn", copy.summary_en),
            ] {
                let has_retained_count = item.payload[key].as_str().is_some_and(|s| {
                    (is_fd || s.contains('%')) && s.bytes().any(|b| b.is_ascii_digit())
                });
                if available || !has_retained_count {
                    item.payload[key] = summary.into();
                }
            }
        }
    }
    Ok((NO_STORE, Json(page)))
}

async fn mark_read(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ReadRequest>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = session(&state, &headers).await?;
    let owner = crate::api::is_finance_owner(&state.config, &session.email);
    let read_at = {
        let viewer = Viewer {
            user_id: &session.user_id,
            email: &session.email,
            owner,
        };
        let conn = state.store.conn.lock().await;
        let boundary = read_boundary_tx(&conn, &viewer, &id, &input)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error("begin notification read"))?;
        let at = mark_read_tx(&tx, &viewer, &id, &boundary)?;
        tx.commit().map_err(db_error("commit notification read"))?;
        at
    };
    let proxy = state.proxy.clone();
    let unread = state
        .store
        .read(move |c| {
            unread_with_routes_tx(
                c,
                &Viewer {
                    user_id: &session.user_id,
                    email: &session.email,
                    owner,
                },
                Some(&proxy),
            )
        })
        .await?;
    Ok((NO_STORE, Json(ReadResult { unread, read_at })))
}

pub fn router() -> Router<ServerState> {
    Router::new()
        .route("/v1/notifications", get(list_feed))
        .route("/v1/market-todos", get(todos))
        .route("/v1/notifications/:id/read", post(mark_read))
}

pub(crate) fn channel_unreachable_tx(
    conn: &Connection,
    email: &str,
    channel: &str,
    payload: Value,
    time: &str,
) -> Result<(), AppError> {
    let at = DateTime::parse_from_rfc3339(time)
        .map_err(|_| AppError::Internal("invalid channel failure time".into()))?;
    conn.execute(
        "INSERT INTO user_notification_events
         (id, scope, recipient_email, category, event_kind, object_kind, object_id, payload_json, created_at_ms)
         VALUES (?1, 'user', ?2, 'system', ?3, 'notification_channel', ?4, ?5, ?6)",
        params![format!("channel:{}", uuid::Uuid::new_v4()), email, format!("{channel}_unreachable"),
            channel, payload.to_string(), at.timestamp_millis()],
    ).map_err(db_error("record unreachable notification channel"))?;
    Ok(())
}

pub(crate) fn email_unreachable_seen_tx(conn: &Connection, email: &str) -> Result<bool, AppError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM user_notification_events
         WHERE scope='user' AND recipient_email=?1 AND event_kind='email_unreachable')",
        params![email],
        |row| row.get(0),
    )
    .map_err(db_error("read email delivery reminder"))
}

/// Only verified Client ownership may create a personal Client notice. Never
/// copy registration snapshots: they may contain setup/password hints.
pub(crate) fn client_event_tx(
    conn: &Connection,
    installation_id: &str,
    event_kind: &str,
    episode: i64,
    time: DateTime<Utc>,
) -> Result<(), AppError> {
    client_notice_tx(
        conn,
        installation_id,
        event_kind,
        &episode.to_string(),
        None,
        time,
    )
}

pub(crate) fn client_notice_tx(
    conn: &Connection,
    installation_id: &str,
    event_kind: &str,
    episode: &str,
    copy: Option<&crate::notification_compose::AlertCopy>,
    time: DateTime<Utc>,
) -> Result<(), AppError> {
    // Explicit removal can also target a reserved hostname after runtime GC.
    // Resolve its last verified identity before the reservation is released.
    let recipient = if event_kind == "client_delisted_by_router_owner" {
        "SELECT lower(trim(i.owner_email)), coalesce(p.label,t.subdomain)
         FROM client_identities i
         LEFT JOIN public_hosts p ON p.kind='client' AND p.subject_id=i.installation_id
            AND p.lifecycle!='tombstoned'
         LEFT JOIN installation_client_tunnels t ON t.installation_id=i.installation_id
         WHERE i.installation_id=?1 AND i.lifecycle='active' AND i.owner_verified_at IS NOT NULL
           AND i.owner_email IS NOT NULL AND trim(i.owner_email)<>''"
    } else {
        "SELECT LOWER(TRIM(i.owner_email)), t.subdomain FROM installations i
         LEFT JOIN installation_client_tunnels t ON t.installation_id = i.id
         WHERE i.id = ?1 AND i.owner_verified_at IS NOT NULL
           AND i.owner_email IS NOT NULL AND TRIM(i.owner_email) <> ''"
    };
    let target: Option<(String, Option<String>)> = conn
        .query_row(recipient, params![installation_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
        .map_err(db_error("read Client notification recipient"))?;
    if let Some((email, subdomain)) = target {
        let mut payload = json!({ "clientLabel": subdomain.as_deref().unwrap_or(installation_id) });
        if let Some(copy) = copy {
            payload["title"] = json!(copy.title_en);
            payload["titleZh"] = json!(copy.title_zh);
            payload["summaryZh"] = json!(copy.summary_zh);
            payload["summaryEn"] = json!(copy.summary_en);
        }
        conn.execute("INSERT OR IGNORE INTO user_notification_events
            (id, scope, recipient_email, category, event_kind, object_kind, object_id, payload_json, created_at_ms)
            VALUES (?1, 'user', ?2, 'client', ?3, 'client', ?4, ?5, ?6)",
            params![format!("client:{event_kind}:{installation_id}:{episode}"), email, event_kind,
                installation_id, payload.to_string(), time.timestamp_millis()])
            .map_err(db_error("enqueue Client in-app notification"))?;
    }
    Ok(())
}

/// Cross-database alert mirroring is at-least-once. Replayed transitions must
/// preserve reads made after the original export.
pub(crate) async fn store_owner_alerts(
    store: &crate::store::AppStore,
    alerts: &[crate::alerting::models::InAppAlertEvent],
) -> Result<(), AppError> {
    let conn = store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin Owner notification batch"))?;
    for alert in alerts {
        let level = if alert.kind == "client_offline"
            || alert.details["ruleVersion"] == 2
            || matches!(
                alert.kind.as_str(),
                "fd_pressure"
                    | "host_disk_pressure"
                    | "host_memory_pressure"
                    | "router_unexpected_exit"
            ) {
            crate::notification_kinds::delivery_level(&alert.kind, &alert.severity, &alert.details)
        } else {
            crate::notification_kinds::level_for(&alert.kind)
        };
        let copy = crate::notification_compose::alert_copy(
            &alert.kind,
            &alert.title,
            &alert.transition,
            &alert.details,
        );
        let mut payload = json!({
            "title": copy.title_en, "titleZh":copy.title_zh, "summaryZh":copy.summary_zh, "summaryEn":copy.summary_en,
            "severity":alert.severity, "level": level.as_str(), "kind":alert.kind,
            "state":alert.transition, "reason":alert.details["reason"], "ruleVersion":alert.details["ruleVersion"], "sequence":alert.sequence,
            "durationSecs":alert.details["durationSecs"],
            "clientEventId":alert.related_user_event_id,
        });
        if matches!(
            alert.kind.as_str(),
            "market_token_dispute"
                | "market_token_review_due"
                | "market_share_daily_claim"
                | "market_voucher_dispute"
                | "market_client_compensation_dispute"
                | "market_client_compensation_dispute_overdue"
        ) {
            payload["reason"] = Value::Null;
        }
        if let Some(path) = crate::notification_kinds::market_alert_path(
            &alert.kind,
            &alert.transition,
            &alert.entity_kind,
            alert.entity_id.as_deref(),
            &alert.details,
        ) {
            payload["actionPath"] = path.into();
        }
        if alert.kind == "market_topup_payment_reported" {
            let facts = alert.details.get("trigger").unwrap_or(&alert.details);
            payload["orderId"] = facts["orderId"].clone();
            payload["gatewayKind"] = facts["gatewayKind"].clone();
        }
        if alert.kind == "market_binance_possible_refund" {
            payload["orderId"] = alert.details["orderId"].clone();
        }
        let payload = payload.to_string();
        // One row per incident: a resolve updates the firing row instead of
        // stacking a second entry, and a flap re-fire refreshes the same row.
        let row_id = format!("alert-incident:{}", alert.incident_id);
        let event_kind = if alert.transition == "resolved" {
            "operator_alert_resolved"
        } else {
            "operator_alert_firing"
        };
        if alert.kind == "client_offline" && alert.details["presenceEvent"] == "ended" {
            // Preserve the time, read state and personal deduplication link.
            tx.execute("UPDATE user_notification_events SET event_kind=?2,
                payload_json=json_set(?3,'$.clientEventId',json_extract(payload_json,'$.clientEventId'))
                WHERE id=?1 AND json_extract(payload_json,'$.sequence')<?4",
                params![row_id,event_kind,payload,alert.sequence])?;
            continue;
        }
        let changed = tx.execute(
            "INSERT INTO user_notification_events
            (id, scope, category, event_kind, object_kind, object_id, payload_json, created_at_ms)
            VALUES (?1, 'owner', 'system', ?2, 'incident', ?3, ?4, ?5)
            ON CONFLICT(id) DO UPDATE SET
                event_kind = excluded.event_kind,
                payload_json = excluded.payload_json,
                created_at_ms = excluded.created_at_ms
             WHERE CASE WHEN json_extract(user_notification_events.payload_json,'$.sequence') IS NULL
                 THEN excluded.created_at_ms >= user_notification_events.created_at_ms
                 ELSE json_extract(excluded.payload_json,'$.sequence') > json_extract(user_notification_events.payload_json,'$.sequence') END",
            params![
                row_id,
                event_kind,
                alert.incident_id,
                payload,
                alert.occurred_at.saturating_mul(1000)
            ],
        )
        .map_err(db_error("enqueue Owner in-app notification"))?;
        if changed > 0
            && (matches!(alert.transition.as_str(), "escalated" | "reopened")
                || (alert.kind == "client_offline"
                    && matches!(
                        alert.details["presenceEvent"].as_str(),
                        Some("long" | "stable")
                    )))
        {
            tx.execute(
                "DELETE FROM user_notification_reads WHERE notification_id = ?1",
                params![row_id],
            )
            .map_err(db_error("reset Owner notification read state"))?;
        }
    }
    tx.commit()
        .map_err(db_error("commit Owner notification batch"))
}

#[cfg(test)]
pub(crate) fn voucher_bell(c: &Connection, user: &str, id: &str, action: &str) -> bool {
    let viewer = Viewer {
        user_id: user,
        email: "",
        owner: false,
    };
    feed_tx(c, &viewer, None)
        .unwrap()
        .items
        .iter()
        .any(|n| n.object_id == id && n.payload["action"] == action)
}

#[cfg(test)]
pub(crate) fn assert_owner_bell(conn: &Connection, email: &str, count: usize, unread: i64) {
    let viewer = Viewer {
        user_id: "owner",
        email,
        owner: true,
    };
    let page = feed_tx(conn, &viewer, None).unwrap();
    assert_eq!(page.items.len(), count);
    assert!(page.items.iter().all(|i| i.event_kind != "owner_alert"));
    assert_eq!(page.unread, unread);
    assert_eq!(unread_tx(conn, &viewer).unwrap(), unread);
}

#[cfg(test)]
mod feed_tests;

#[cfg(test)]
mod tests {
    use super::read_for_test as mark_read_tx;
    use super::*;

    fn memory() -> Connection {
        crate::test_support::database().unwrap()
    }
    fn buyer() -> Viewer<'static> {
        Viewer {
            user_id: "buyer",
            email: "buyer@example.com",
            owner: false,
        }
    }
    fn owner() -> Viewer<'static> {
        Viewer {
            user_id: "owner",
            email: "owner@example.com",
            owner: true,
        }
    }

    fn seller() -> Viewer<'static> {
        Viewer {
            user_id: "seller",
            email: "seller@example.com",
            owner: false,
        }
    }

    #[test]
    fn chat_reply_bells_hide_merged_rows_and_read_only_the_selected_room() {
        let c = memory();
        for (room, key, payload) in [
            ("a", "a1", json!({"merged":1})),
            ("a", "a2", json!({"count":2})),
            ("b", "b1", json!({"count":1})),
        ] {
            crate::market_notifications::enqueue_user_notification_tx(
                &c,
                "buyer",
                "buyer",
                "chat_reply",
                "chat_room",
                room,
                key,
                payload,
                "2026-12-31T04:30:00Z",
            )
            .unwrap();
        }
        let page = feed_tx(&c, &buyer(), None).unwrap();
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.unread, 2);
        assert!(page.items.iter().all(|r| r.category == "client"));
        // If the link a user opened was already merged, it still has a cursor
        // position but must not mark the newer reply read.
        let old: String = c
            .query_row(
                "SELECT 'market:'||id FROM market_notification_outbox WHERE dedupe_key='a1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            mark_read_tx(&c, &buyer(), &old, &ReadRequest::default())
                .unwrap()
                .unread,
            2
        );
        assert!(feed_tx(&c, &buyer(), Some(&old)).is_ok());
        let a = page.items.iter().find(|r| r.object_id == "a").unwrap();
        mark_read_tx(&c, &buyer(), &a.id, &ReadRequest { through: None }).unwrap();
        let page = feed_tx(&c, &buyer(), None).unwrap();
        assert_eq!(page.unread, 1);
        assert_eq!(
            page.items
                .iter()
                .find(|r| r.read_at.is_none())
                .unwrap()
                .object_id,
            "b"
        );
        assert_eq!(unread_tx(&c, &seller()).unwrap(), 0);
    }

    #[test]
    fn console_bells_only_reach_the_owner_and_hide_unseen_superseded_failures() {
        let c = memory();
        for kind in ["client_console_down", "client_console_back"] {
            crate::market_notifications::enqueue_user_notification_tx(
                &c,
                "provider",
                "seller",
                kind,
                "client_console",
                "desk",
                kind,
                json!({"clients":[{"installationId":"desk","clientLabel":"hempro"}]}),
                "2026-12-31T04:30:00Z",
            )
            .unwrap();
        }
        let page = feed_tx(&c, &seller(), None).unwrap();
        assert_eq!(page.unread, 2);
        assert!(
            page.items
                .iter()
                .all(|r| r.category == "client" && !r.payload.to_string().contains('@'))
        );
        assert_eq!(unread_tx(&c, &buyer()).unwrap(), 0);
        c.execute("UPDATE market_notification_outbox SET delivered_channels='superseded' WHERE event_kind='client_console_down'",[]).unwrap();
        assert_eq!(unread_tx(&c, &seller()).unwrap(), 1);
    }

    #[test]
    fn share_access_bells_are_private_and_supersession_does_not_hide_rentals() {
        let c = memory();
        for kind in [
            "share_access_granted",
            "share_access_ended",
            "share_quota_low",
            "share_quota_exhausted",
        ] {
            crate::market_notifications::enqueue_user_notification_tx(
                &c,
                "buyer",
                "buyer",
                kind,
                "share_access",
                "one",
                kind,
                json!({"shares":[{"id":"one","name":"alpha"}]}),
                "2026-12-31T04:30:00Z",
            )
            .unwrap();
        }
        crate::market_notifications::enqueue_user_notification_tx(
            &c,
            "buyer",
            "buyer",
            "share_quota_low",
            "share_subscription",
            "one",
            "rental",
            json!({"subscriptionId":"one"}),
            "2026-12-31T04:30:00Z",
        )
        .unwrap();
        let rows = feed_tx(&c, &buyer(), None).unwrap().items;
        assert_eq!(rows.len(), 5);
        assert!(
            rows.iter()
                .all(|r| r.category == "service" && !r.payload.to_string().contains('@'))
        );
        assert_eq!(unread_tx(&c, &seller()).unwrap(), 0);
        c.execute(
            "UPDATE market_notification_outbox SET delivered_channels='superseded'",
            [],
        )
        .unwrap();
        assert_eq!(unread_tx(&c, &buyer()).unwrap(), 1);
        assert_eq!(
            feed_tx(&c, &buyer(), None).unwrap().items[0].object_kind,
            "share_subscription"
        );
    }

    #[test]
    fn share_account_events_are_private_service_bells() {
        let c = memory();
        for kind in ["share_account_failed", "share_account_ok"] {
            crate::market_notifications::enqueue_user_notification_tx(
                &c, "provider", "seller", kind, "share_account", "desk", kind,
                json!({"accounts":[{"providerId":"p","name":"Alpha","shares":[{"id":"one","name":"Ocean"}]}]}),
                "2026-12-31T04:30:00Z",
            ).unwrap();
        }
        let rows = feed_tx(&c, &seller(), None).unwrap().items;
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|r| r.category == "service" && r.payload.get("buyerEmail").is_none())
        );
        assert_eq!(unread_tx(&c, &buyer()).unwrap(), 0);
        c.execute("UPDATE market_notification_outbox SET delivered_channels='superseded' WHERE event_kind='share_account_failed'",[]).unwrap();
        assert_eq!(unread_tx(&c, &seller()).unwrap(), 1);
    }

    #[test]
    fn voucher_rate_bell_shows_the_reason_and_skips_superseded_notices() {
        let c = memory();
        crate::market_vouchers::tests::fx_listings(&c, "seller", "CNY", &[100]);
        crate::market_vouchers::notify_cny_sellers_tx(&c, None, "2026-12-30T09:00:00Z").unwrap();
        let page = feed_tx(&c, &seller(), None).unwrap();
        let notice = page
            .items
            .iter()
            .find(|n| n.event_kind == "voucher_seller_changed")
            .unwrap();
        assert_eq!(notice.payload["titleZh"], "人民币卡密暂停出售");
        assert_eq!(notice.payload["title"], "CNY voucher sales paused");
        assert!(
            notice.payload["summaryZh"]
                .as_str()
                .unwrap()
                .starts_with("暂时取不到汇率，")
        );
        assert!(
            notice.payload["summaryEn"]
                .as_str()
                .unwrap()
                .contains("automatically")
        );
        c.execute("UPDATE market_notification_outbox SET delivered_channels='superseded' WHERE event_kind='voucher_seller_changed'", []).unwrap();
        let after = feed_tx(&c, &seller(), None).unwrap();
        assert_eq!(after.unread, page.unread - 1);
        assert!(after.items.iter().all(|n| n.id != notice.id));
    }

    #[test]
    fn waiting_order_bells_keep_the_seller_total_separate_from_the_buyers_reserved_amount() {
        let c = memory();
        for (role, user, kind, id, detail) in [
            (
                "provider",
                "seller",
                "share_daily_order_waiting",
                "one",
                json!({"count":2,"amountUnits":"311040000","shareId":"one","offline":true}),
            ),
            (
                "buyer",
                "buyer",
                "share_daily_paused",
                "sub",
                json!({"days":30,"amountUnits":"155520000","waitingStart":true,"subscriptionId":"sub"}),
            ),
        ] {
            let mut p = detail;
            p["role"] = json!(role);
            p["share"] = json!("night-pro");
            p["deadlineMs"] = json!(1798675200000_i64);
            crate::market_notifications::enqueue_user_notification_tx(
                &c,
                role,
                user,
                kind,
                "share_daily",
                id,
                id,
                p,
                "2026-12-30T00:10:00Z",
            )
            .unwrap();
        }
        let feed = feed_tx(&c, &seller(), None).unwrap();
        assert_eq!(feed.items.len(), 1);
        let row = &feed.items[0];
        assert_eq!(row.category, "service");
        assert_eq!(row.payload["titleZh"], "有订单在等你恢复");
        assert_eq!(row.payload["title"], "Orders are waiting for your Share");
        assert!(
            row.payload["summaryZh"]
                .as_str()
                .unwrap()
                .contains("共 $36.00。Client 离线，请打开它。")
        );
        assert!(row.payload.get("buyerEmail").is_none());
        let mine = feed_tx(&c, &buyer(), None).unwrap();
        assert_eq!(mine.items.len(), 1);
        let p = &mine.items[0].payload;
        assert_eq!(p["titleZh"], "订阅还没开始");
        assert_eq!(p["title"], "Your subscription hasn’t started yet");
        assert_eq!(
            p["summaryZh"],
            "night-pro 暂时用不了。恢复后自动开始，算满 30 天。12月31日 00:00（UTC）前没恢复就全额退回。$18.00 已冻结，没有扣款。"
        );
        assert!(
            p["summaryEn"]
                .as_str()
                .unwrap()
                .contains("$18.00 is reserved")
        );
        assert!(p.get("count").is_none() && !p.to_string().contains("续订"));
    }

    #[test]
    fn only_the_seller_gets_the_bilingual_failed_order_service_notice() {
        let c = memory();
        crate::market_notifications::enqueue_user_notification_tx(&c, "provider", "seller",
            "share_daily_order_failed", "share_daily", "one", "failed-one",
            json!({"share":"night-pro","shareId":"one","role":"provider","reason":"client_refused","amountUnits":"155520000"}),
            "2026-12-29T00:01:38Z").unwrap();
        let page = feed_tx(&c, &seller(), None).unwrap();
        assert_eq!(page.items.len(), 1);
        let row = &page.items[0];
        assert_eq!(row.category, "service");
        assert_eq!(row.object_id, "one");
        assert_eq!(row.payload["titleZh"], "有一笔订单没开通");
        assert_eq!(
            row.payload["summaryZh"],
            "night-pro 的一笔订单没开通，$18.00 已退给买家。Client 拒绝了开通。请在 Client 确认存储和供应商状态。"
        );
        assert!(
            row.payload["summaryEn"]
                .as_str()
                .unwrap()
                .contains("The Client refused activation.")
        );
        assert!(row.payload.get("buyerEmail").is_none());
        assert!(feed_tx(&c, &buyer(), None).unwrap().items.is_empty());
    }

    #[test]
    fn daily_bell_adds_the_buyer_email_only_for_the_subscription_seller() {
        let c = memory();
        c.execute_batch("INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
            app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
            VALUES('o','share','client','seller','seller@example.test','codex','codex_oauth',10,10,50,'closed',1,1);
            INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,
            provider_user_id,entitlement_id,status,whole,created_ms,updated_ms)
            VALUES('s','paid','o','share','client','buyer','ben@example.test','seller','e','ended',1,1,1);").unwrap();
        let seller = Viewer {
            user_id: "seller",
            email: "seller@example.test",
            owner: false,
        };
        let send = |user, kind, id, key, mut p: Value| {
            let role = if user == "buyer" { "buyer" } else { "provider" };
            p["role"] = json!(role);
            p["subscriptionId"] = json!(id);
            let at = "2026-12-28T18:12:00Z";
            crate::market_notifications::enqueue_user_notification_tx(
                &c,
                role,
                user,
                kind,
                "share_daily",
                id,
                key,
                p,
                at,
            )
            .unwrap();
        };
        let sale = json!({"dailyUsd":10,"amountUnits":"311040000"});
        send("seller", "share_daily_sold", "s", "sale", sale.clone());
        send("seller", "share_daily_ended", "s", "end", json!({}));
        send(
            "seller",
            "share_daily_claim",
            "s",
            "claim",
            json!({"stage":"refund"}),
        );
        send("buyer", "share_daily_started", "s", "start", sale.clone());
        // A provider role in the payload is not proof of ownership.
        send("owner", "share_daily_sold", "s", "other", sale);
        let page = feed_tx(&c, &seller, None).unwrap();
        assert_eq!(page.items.len(), 3);
        for item in page.items {
            assert_eq!(item.payload["shareId"], "share");
            assert_eq!(item.payload["whole"], true);
            assert_eq!(item.payload["buyerEmail"], "ben@example.test");
            if item.event_kind == "share_daily_sold" {
                assert_eq!(item.payload["summaryZh"], "整租。买家付了 $36.00。");
            }
        }
        let page = feed_tx(&c, &buyer(), None).unwrap();
        let p = &page.items[0].payload;
        assert_eq!(p["shareId"], "share");
        assert_eq!(p["summaryZh"], "整租，已扣 $36.00。");
        assert!(p.get("buyerEmail").is_none());
        assert!(
            feed_tx(&c, &owner(), None).unwrap().items[0]
                .payload
                .get("buyerEmail")
                .is_none()
        );
        assert!(!c.query_row("SELECT EXISTS(SELECT 1 FROM market_notification_outbox
            WHERE payload_json LIKE '%ben@example.test%' OR json_type(payload_json,'$.shareId') IS NOT NULL)",
            [], |r| r.get::<_, bool>(0)).unwrap());

        for (id, key, payload) in [
            ("missing", "gone", json!({})),
            ("s", "trial", json!({"trial":true})),
            ("s", "group", json!({"items":[]})),
        ] {
            send("seller", "share_daily_ended", id, key, payload);
        }
        let page = feed_tx(&c, &seller, None).unwrap();
        assert_eq!(page.items.len(), 6);
        for item in page.items.iter().filter(|i| {
            i.object_id == "missing" || i.payload["trial"] == true || i.payload["items"].is_array()
        }) {
            for field in ["shareId", "whole", "buyerEmail"] {
                assert!(item.payload.get(field).is_none());
            }
        }
    }

    #[test]
    fn only_the_account_holder_sees_both_password_changes_even_after_supersession() {
        let c = memory();
        c.execute("INSERT INTO users(id,email_normalized,status,created_at,last_login_at,email_verified_at)
            VALUES('buyer',?1,'active',?2,?2,?2)", params![buyer().email, Utc::now().to_rfc3339()]).unwrap();
        for (version, source) in [(0, "web"), (1, "local_cli")] {
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            crate::store::password_auth::replace_tx(
                &tx,
                buyer().email,
                "hash",
                version,
                source,
                "actor",
                source,
                Utc::now() + chrono::Duration::seconds(version),
            )
            .unwrap();
            tx.commit().unwrap();
        }
        c.execute("UPDATE market_notification_outbox SET status='suppressed',delivered_channels='superseded'
            WHERE object_id='web'", []).unwrap();
        let feed = feed_tx(&c, &buyer(), None).unwrap();
        assert_eq!(feed.items.len(), 2);
        assert_eq!(feed.unread, 2);
        assert!(
            feed.items
                .iter()
                .all(|i| i.category == "service" && i.event_kind == "login_password_changed")
        );
        let changed = &feed.items[0].payload;
        let set = &feed.items[1].payload;
        assert_eq!(set["titleZh"], "登录密码已设置");
        assert_eq!(set["title"], "Login password set");
        assert_eq!(changed["titleZh"], "登录密码已修改");
        assert_eq!(changed["title"], "Login password changed");
        assert_eq!(
            set["summaryZh"],
            "以后可以用邮箱加密码登录，邮箱验证码仍然可用。其他设备上的登录已退出。如果不是你设的，请立即用邮箱验证码登录并重设密码。"
        );
        assert_eq!(
            set["summaryEn"],
            "You can now sign in with your email and password. Email codes still work. Other devices were signed out. If this wasn't you, sign in with an email code and reset your password now."
        );
        assert_eq!(
            changed["summaryZh"],
            "由站长在服务器上操作，所有登录已退出。如果你不知情，请用邮箱验证码登录并重设密码，再联系站长。"
        );
        assert_eq!(
            changed["summaryEn"],
            "The site owner did this on the server. All devices were signed out. If you did not expect this, sign in with an email code, reset your password and contact the site owner."
        );
        assert!(feed_tx(&c, &owner(), None).unwrap().items.is_empty());
        assert_eq!(unread_tx(&c, &owner()).unwrap(), 0);
    }

    #[test]
    fn verification_expiry_is_a_personal_service_notice_even_for_an_admin_viewer() {
        let c = memory();
        crate::market_notifications::enqueue_user_notification_tx(
            &c,
            "provider",
            buyer().user_id,
            "token_source_expiring",
            "token_verification",
            "s1",
            "expiry:1",
            json!({"share":"studio-pro","expiresMs":1800000000000_i64}),
            "2026-12-28T18:12:00Z",
        )
        .unwrap();
        let page = feed_tx(&c, &buyer(), None).unwrap();
        assert_eq!(page.items[0].category, "service");
        for lang in ["summaryZh", "summaryEn"] {
            assert!(
                page.items[0].payload[lang]
                    .as_str()
                    .unwrap()
                    .contains("studio-pro")
            );
        }
        assert!(feed_tx(&c, &owner(), None).unwrap().items.is_empty());
    }

    #[test]
    fn only_the_seller_sees_the_offer_change_in_service_notices() {
        let c = memory();
        crate::market_notifications::enqueue_user_notification_tx(
            &c,
            "provider",
            buyer().user_id,
            "token_offer_changed",
            "token_offer",
            "42",
            "offer:42",
            json!({"items":[{"model":"astra","toPpm":null,"shares":["studio-pro"]}]}),
            "2026-12-28T18:12:00Z",
        )
        .unwrap();
        let feed = feed_tx(&c, &buyer(), None).unwrap();
        assert_eq!(feed.items[0].category, "service");
        for lang in ["summaryZh", "summaryEn"] {
            assert!(
                feed.items[0].payload[lang]
                    .as_str()
                    .unwrap()
                    .contains("studio-pro")
            );
        }
        assert!(feed_tx(&c, &owner(), None).unwrap().items.is_empty());
    }

    fn market(conn: &Connection, user: &str, key: &str, time: &str) -> String {
        crate::market_notifications::enqueue_user_notification_tx(
            conn,
            "buyer",
            user,
            "topup_credited",
            "topup",
            key,
            key,
            json!({ "amountMinor": 100 }),
            time,
        )
        .unwrap();
        conn.query_row(
            "SELECT 'market:' || id FROM market_notification_outbox WHERE dedupe_key = ?1",
            params![key],
            |row| row.get(0),
        )
        .unwrap()
    }
    fn termination_started(
        conn: &Connection,
        termination: &str,
        email: &str,
        millis: i64,
    ) -> String {
        let id = format!("termination:{termination}:started:provider");
        conn.execute(
            "INSERT INTO user_notification_events
            (id, scope, recipient_email, category, event_kind, object_kind, object_id, payload_json, created_at_ms)
            VALUES (?1, 'user', ?2, 'client', 'client_termination_started', 'client_termination', ?3, ?4, ?5)",
            params![
                id,
                email,
                termination,
                json!({"terminationId":termination,"clientLabel":"machine-1"}).to_string(),
                millis
            ],
        )
        .unwrap();
        id
    }

    fn termination_settled(
        conn: &Connection,
        user: &str,
        termination: &str,
        at: &str,
        payload: Value,
    ) {
        crate::market_notifications::enqueue_user_notification_tx(
            conn,
            "provider",
            user,
            "client_termination_settled",
            "client_termination",
            termination,
            &format!("test-settled:{user}:{termination}"),
            payload,
            at,
        )
        .unwrap();
    }

    fn personal(conn: &Connection, id: &str, email: &str, millis: i64) {
        conn.execute("INSERT INTO user_notification_events
            (id, scope, recipient_email, category, event_kind, object_kind, object_id, created_at_ms)
            VALUES (?1, 'user', ?2, 'client', 'client_offline', 'client', 'client-1', ?3)", params![id, email, millis]).unwrap();
    }
    fn owner_event(conn: &Connection, id: &str, millis: i64) {
        conn.execute(
            "INSERT INTO user_notification_events
            (id, scope, category, event_kind, object_kind, object_id, created_at_ms)
            VALUES (?1, 'owner', 'system', 'operator_alert_firing', 'incident', 'incident-1', ?2)",
            params![id, millis],
        )
        .unwrap();
    }

    #[test]
    fn email_checks_never_enter_the_bell_or_unread_count() {
        let conn = memory();
        let now = Utc::now().to_rfc3339();
        crate::market_notifications::enqueue_user_notification_tx(
            &conn,
            "buyer",
            "buyer",
            "email_check",
            "notification_channel",
            "email",
            "check",
            json!({}),
            &now,
        )
        .unwrap();
        let page = feed_tx(&conn, &buyer(), None).unwrap();
        assert!(page.items.is_empty() && page.unread == 0 && page.read_through.is_none());
        channel_unreachable_tx(
            &conn,
            buyer().email,
            "email",
            json!({"code":"bounced"}),
            &now,
        )
        .unwrap();
        let page = feed_tx(&conn, &buyer(), None).unwrap();
        assert_eq!(page.unread, 1);
        assert_eq!(page.items[0].event_kind, "email_unreachable");
        assert_eq!(unread_tx(&conn, &owner()).unwrap(), 0);
    }

    #[tokio::test]
    async fn owner_decisions_mirror_only_translated_fields_and_the_open_dashboard_path() {
        use crate::alerting::models::InAppAlertEvent;
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let id = "b".repeat(48);
        for (kind, path, zh, en) in [
            (
                "market_share_daily_claim",
                "/share-market/?view=manage#daily-claims-0",
                "太慢",
                "Too slow",
            ),
            (
                "market_token_dispute",
                "/token-market/?view=manage&tab=risk#tm-claims",
                "卖家不同意退款",
                "The seller declined",
            ),
            (
                "market_token_review_due",
                "/token-market/?view=manage&tab=risk",
                "收款身份待确认",
                "Payee needs verification",
            ),
            (
                "market_voucher_dispute",
                "/operations/?section=finance&view=vouchers&voucherOrder=",
                "买家在订单关闭后说已付款",
                "reported payment after",
            ),
            (
                "market_client_compensation_dispute",
                "/operations/?section=finance&view=client-terminations",
                "责任待定",
                "who is responsible",
            ),
            (
                "market_client_compensation_dispute_overdue",
                "/operations/?section=finance&view=client-terminations",
                "已等 3 天",
                "after 3 days",
            ),
        ] {
            let facts = json!({"share":"claude-five","model":"gpt-6.3-astra","amountUnits":777600,"capUnits":777600,
                "claimId":id,"terminationId":id,"orderId":id,"day":20814,"problem":"slow","response":"declined",
                "cause":"identity","waitDays":3,"action":"late","faceMinor":5000,"quantity":1,"payMinor":9,"currency":"USD",
                "reason":"private-claim","reply":"private-reply","buyer":"private@example.test","proof":"private-receipt"});
            let entity = if kind == "market_voucher_dispute" {
                "voucher_order"
            } else {
                "case"
            };
            for (i, state) in ["firing", "escalated", "resolved"].into_iter().enumerate() {
                let event = InAppAlertEvent {
                    sequence: i as i64 + 1,
                    id: format!("{kind}-{state}"),
                    incident_id: kind.into(),
                    transition: state.into(),
                    title: "private title".into(),
                    kind: kind.into(),
                    entity_kind: entity.into(),
                    entity_id: Some(id.clone()),
                    severity: "warning".into(),
                    occurred_at: 100 + i as i64,
                    details: if state == "resolved" {
                        json!({"trigger":facts,"durationSecs":120})
                    } else {
                        facts.clone()
                    },
                    related_user_event_id: None,
                };
                store_owner_alerts(&store, &[event]).await.unwrap();
                let c = store.conn.lock().await;
                let feed = feed_tx(&c, &owner(), None).unwrap();
                let payload = &feed
                    .items
                    .iter()
                    .find(|n| n.object_id == kind)
                    .unwrap()
                    .payload;
                assert!(
                    !payload.to_string().contains("private") && !payload.to_string().contains('@')
                );
                for (key, part) in [("summaryZh", zh), ("summaryEn", en)] {
                    let text = payload[key].as_str().unwrap();
                    assert!(
                        text.contains(part)
                            && text.contains("$0.09")
                            && text.matches(&id).count() == 1,
                        "{text}"
                    );
                }
                if state == "resolved" {
                    assert!(payload.get("actionPath").is_none());
                    assert!(
                        payload["summaryZh"]
                            .as_str()
                            .unwrap()
                            .starts_with("原告警：")
                    );
                } else {
                    let expected = if kind == "market_voucher_dispute" {
                        format!("{path}{id}")
                    } else {
                        path.to_owned()
                    };
                    assert_eq!(payload["actionPath"], expected);
                }
            }
        }
    }

    #[tokio::test]
    async fn notification_center_owner_export_retries_and_dual_role_client_events_are_deduplicated()
    {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let alert = crate::alerting::models::InAppAlertEvent {
            sequence: 1,
            id: "one".into(),
            incident_id: "incident".into(),
            transition: "firing".into(),
            severity: "critical".into(),
            title: "Client offline".into(),
            kind: "client_offline".into(),
            entity_kind: "client".into(),
            entity_id: None,
            details: serde_json::json!({"clientLabel": "client-one"}),
            occurred_at: 1793145600,
            related_user_event_id: Some("client:mine".into()),
        };
        store_owner_alerts(&store, std::slice::from_ref(&alert))
            .await
            .unwrap();
        store_owner_alerts(&store, std::slice::from_ref(&alert))
            .await
            .unwrap();
        let c = store.conn.lock().await;
        assert_eq!(feed_tx(&c, &owner(), None).unwrap().unread, 1);
        personal(&c, "client:mine", owner().email, 1793145600000);
        let feed = feed_tx(&c, &owner(), None).unwrap();
        assert_eq!(
            feed.unread, 1,
            "Owner/Client owner receives one entry for the same offline event"
        );
        assert_eq!(feed.items[0].id, "client:mine");
        let next_owner = Viewer {
            user_id: "next-owner",
            email: "next-owner@example.com",
            owner: true,
        };
        assert_eq!(
            feed_tx(&c, &next_owner, None).unwrap().items[0].id,
            "alert-incident:incident"
        );
        assert_eq!(
            mark_read_tx(
                &c,
                &next_owner,
                "alert-incident:incident",
                &ReadRequest::default()
            )
            .unwrap()
            .unread,
            0
        );
        assert_eq!(
            feed_tx(&c, &owner(), None).unwrap().unread,
            1,
            "Owner alerts have per-user read state, not one global read flag"
        );
        assert!(feed_tx(&c, &buyer(), None).unwrap().items.is_empty());
    }

    #[tokio::test]
    async fn notification_center_owner_batch_rolls_back_and_retries_without_partial_or_duplicate_events()
     {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        {
            let conn = store.conn.lock().await;
            conn.execute_batch("CREATE TRIGGER reject_second_notification BEFORE INSERT ON user_notification_events
                WHEN NEW.id = 'alert-incident:incident-two' BEGIN SELECT RAISE(ABORT, 'test batch failure'); END;").unwrap();
        }
        let first = crate::alerting::models::InAppAlertEvent {
            sequence: 1,
            id: "first".into(),
            incident_id: "incident".into(),
            transition: "firing".into(),
            severity: "warning".into(),
            title: "Test alert".into(),
            kind: "llm_error_rate".into(),
            entity_kind: "router".into(),
            entity_id: None,
            details: serde_json::json!({}),
            occurred_at: 1793145600,
            related_user_event_id: None,
        };
        let alerts = [
            first.clone(),
            crate::alerting::models::InAppAlertEvent {
                sequence: 1,
                id: "second".into(),
                incident_id: "incident-two".into(),
                ..first
            },
        ];
        assert!(store_owner_alerts(&store, &alerts).await.is_err());
        {
            let conn = store.conn.lock().await;
            assert!(feed_tx(&conn, &owner(), None).unwrap().items.is_empty());
            conn.execute_batch("DROP TRIGGER reject_second_notification;")
                .unwrap();
        }
        store_owner_alerts(&store, &alerts).await.unwrap();
        store_owner_alerts(&store, &alerts).await.unwrap();
        let conn = store.conn.lock().await;
        assert_eq!(feed_tx(&conn, &owner(), None).unwrap().unread, 2);
    }

    #[tokio::test]
    async fn owner_alert_resolves_fold_into_one_entry_and_flap_refires_refresh_it() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let firing = crate::alerting::models::InAppAlertEvent {
            sequence: 1,
            id: "t1".into(),
            incident_id: "incident-x".into(),
            transition: "firing".into(),
            severity: "critical".into(),
            title: "LLM request error rate".into(),
            kind: "llm_error_rate".into(),
            entity_kind: "router".into(),
            entity_id: None,
            details: serde_json::json!({"errorRate": 0.32, "rpm": 18.0}),
            occurred_at: 1793145600,
            related_user_event_id: None,
        };
        store_owner_alerts(&store, std::slice::from_ref(&firing))
            .await
            .unwrap();
        let resolved = crate::alerting::models::InAppAlertEvent {
            sequence: 2,
            id: "t2".into(),
            transition: "resolved".into(),
            occurred_at: 1793145660,
            ..firing.clone()
        };
        store_owner_alerts(&store, std::slice::from_ref(&resolved))
            .await
            .unwrap();
        let conn = store.conn.lock().await;
        let feed = feed_tx(&conn, &owner(), None).unwrap();
        assert_eq!(feed.items.len(), 1, "firing + resolved fold into one entry");
        assert_eq!(feed.unread, 0);
        assert!(feed.items[0].ended && feed.items[0].read_at.is_none());
        assert_eq!(feed.items[0].event_kind, "operator_alert_resolved");
        assert_eq!(feed.items[0].payload["level"], "attention");
        assert!(
            feed.items[0].payload["summaryZh"]
                .as_str()
                .unwrap()
                .contains("32%"),
            "summary renders translated facts"
        );
    }

    fn owner_transition(sequence: i64, state: &str) -> crate::alerting::models::InAppAlertEvent {
        crate::alerting::models::InAppAlertEvent {
            sequence,
            id: format!("t{sequence}"),
            incident_id: "incident".into(),
            transition: state.into(),
            severity: if state == "escalated" {
                "critical"
            } else {
                "warning"
            }
            .into(),
            title: "LLM request error rate".into(),
            kind: "llm_error_rate".into(),
            entity_kind: "router".into(),
            entity_id: None,
            details: json!({"ruleVersion": 2}),
            occurred_at: 1_793_145_600 + sequence * 60,
            related_user_event_id: None,
        }
    }

    fn read_event(c: &Connection, user: &str, id: &str, at: &str) {
        c.execute(
            "INSERT INTO user_notification_reads(user_id, notification_id, read_at) VALUES (?1, ?2, ?3)",
            params![user, id, at],
        ).unwrap();
    }

    #[tokio::test]
    async fn owner_alert_escalation_resets_all_readers_only_on_a_new_sequence() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let owners = [
            owner(),
            Viewer {
                user_id: "backup",
                email: "backup@example.com",
                owner: true,
            },
        ];
        let id = "alert-incident:incident";
        store_owner_alerts(&store, &[owner_transition(1, "firing")])
            .await
            .unwrap();
        {
            let c = store.conn.lock().await;
            for viewer in &owners {
                read_event(&c, viewer.user_id, id, "2026-10-28T00:01:05Z");
                assert_eq!(unread_tx(&c, viewer).unwrap(), 0);
            }
        }
        let escalation = owner_transition(3, "escalated");
        store_owner_alerts(&store, std::slice::from_ref(&escalation))
            .await
            .unwrap();
        let read_at = "2026-10-28T00:03:05Z";
        {
            let c = store.conn.lock().await;
            for viewer in &owners {
                let page = feed_tx(&c, viewer, None).unwrap();
                assert_eq!(page.items.len(), 1);
                assert_eq!(page.unread, 1);
                let item = &page.items[0];
                assert_eq!(item.id, id);
                assert!(item.read_at.is_none());
                assert_eq!(item.payload["severity"], "critical");
                assert_eq!(item.occurred_at, escalation.occurred_at);
                read_event(&c, viewer.user_id, id, read_at);
            }
        }
        let mut older = owner_transition(2, "escalated");
        older.occurred_at = escalation.occurred_at + 60;
        for replay in [escalation, older] {
            store_owner_alerts(&store, &[replay]).await.unwrap();
            let c = store.conn.lock().await;
            for viewer in &owners {
                let page = feed_tx(&c, viewer, None).unwrap();
                assert_eq!(page.unread, 0);
                assert_eq!(page.items[0].read_at.as_deref(), Some(read_at));
                assert_eq!(page.items[0].payload["sequence"], 3);
            }
        }
    }

    #[tokio::test]
    async fn owner_alert_reopening_resets_only_the_resolved_incident() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let id = "alert-incident:incident";
        let read_at = "2026-10-28T00:01:05Z";
        store_owner_alerts(&store, &[owner_transition(1, "firing")])
            .await
            .unwrap();
        {
            let c = store.conn.lock().await;
            owner_event(&c, "alert-incident:other", 1_793_145_600_000);
            personal(&c, "client:mine", owner().email, 1_793_145_600_000);
            for event in [id, "alert-incident:other", "client:mine"] {
                read_event(&c, owner().user_id, event, read_at);
            }
        }
        store_owner_alerts(&store, &[owner_transition(2, "resolved")])
            .await
            .unwrap();
        {
            let c = store.conn.lock().await;
            let page = feed_tx(&c, &owner(), None).unwrap();
            assert_eq!(page.unread, 0);
            assert_eq!(page.items[0].event_kind, "operator_alert_resolved");
            assert_eq!(page.items[0].read_at.as_deref(), Some(read_at));
        }
        store_owner_alerts(&store, &[owner_transition(3, "reopened")])
            .await
            .unwrap();
        let c = store.conn.lock().await;
        let page = feed_tx(&c, &owner(), None).unwrap();
        assert_eq!(page.items.len(), 3);
        assert_eq!(page.unread, 1);
        assert_eq!(page.items[0].id, id);
        assert_eq!(page.items[0].payload["state"], "reopened");
        assert!(page.items[0].read_at.is_none());
        assert!(
            page.items[1..]
                .iter()
                .all(|i| i.read_at.as_deref() == Some(read_at))
        );
    }

    #[tokio::test]
    async fn failed_owner_batch_rolls_back_escalation_and_reads_together() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let firing = owner_transition(1, "firing");
        store_owner_alerts(&store, std::slice::from_ref(&firing))
            .await
            .unwrap();
        let read_at = "2026-10-28T00:01:05Z";
        {
            let c = store.conn.lock().await;
            read_event(&c, owner().user_id, "alert-incident:incident", read_at);
            c.execute_batch("CREATE TRIGGER reject_next_alert BEFORE INSERT ON user_notification_events
                WHEN NEW.id = 'alert-incident:other' BEGIN SELECT RAISE(ABORT, 'test batch failure'); END;").unwrap();
        }
        let mut other = owner_transition(3, "firing");
        other.incident_id = "other".into();
        assert!(
            store_owner_alerts(&store, &[owner_transition(2, "escalated"), other])
                .await
                .is_err()
        );
        let c = store.conn.lock().await;
        let page = feed_tx(&c, &owner(), None).unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.unread, 0);
        assert_eq!(page.items[0].read_at.as_deref(), Some(read_at));
        assert_eq!(page.items[0].payload["severity"], "warning");
        assert_eq!(page.items[0].occurred_at, firing.occurred_at);
    }

    #[test]
    fn notification_center_unifies_events_without_leaking_other_users_or_owner_alerts() {
        let c = memory();
        market(&c, "buyer", "one", "2026-10-28T00:00:00Z");
        market(&c, "other", "two", "2026-10-28T00:00:00Z");
        personal(&c, "client:one", buyer().email, 1793145601000);
        personal(&c, "client:other", "other@example.com", 1793145602000);
        owner_event(&c, "alert:one", 1793145603000);
        let feed = feed_tx(&c, &buyer(), None).unwrap();
        assert_eq!(feed.unread, 2);
        assert_eq!(feed.items.len(), 2);
        assert!(feed.items.iter().all(|item| item.category != "system"));
        assert_eq!(
            feed.items
                .iter()
                .filter(|item| item.category == "wallet")
                .count(),
            1
        );
        let feed = feed_tx(&c, &owner(), None).unwrap();
        assert_eq!(feed.unread, 1);
        assert_eq!(feed.items[0].id, "alert:one");
        let admin_not_owner = Viewer {
            owner: false,
            ..owner()
        };
        assert!(
            feed_tx(&c, &admin_not_owner, None)
                .unwrap()
                .items
                .is_empty()
        );
        assert!(feed_tx(&c, &buyer(), Some("client:other")).is_err());
        assert!(feed_tx(&c, &buyer(), Some("alert:one")).is_err());
        assert!(mark_read_tx(&c, &buyer(), "alert:one", &ReadRequest::default()).is_err());
        assert!(mark_read_tx(&c, &buyer(), "client:other", &ReadRequest::default()).is_err());
    }

    #[test]
    fn notification_center_projects_share_adjudication_as_an_owner_only_service_action() {
        let c = memory();
        c.execute(
            "INSERT INTO user_notification_events
            (id,scope,category,event_kind,object_kind,object_id,payload_json,created_at_ms)
            VALUES ('share-review','owner','system','share_termination_updated',
                'share_termination','termination',?1,1793145600000)",
            params![json!({"terminationId":"termination","stage":"owner_review"}).to_string()],
        )
        .unwrap();
        owner_event(&c, "alert:one", 1793145601000);
        let feed = feed_tx(&c, &owner(), None).unwrap();
        assert_eq!(feed.unread, 2);
        let review = feed
            .items
            .iter()
            .find(|item| item.id == "share-review")
            .unwrap();
        assert_eq!(review.category, "service");
        assert_eq!(review.object_kind, "share_termination");
        assert_eq!(review.payload["terminationId"], "termination");
        assert_eq!(
            feed.items[0].category, "system",
            "alerts retain their own category"
        );
        for viewer in [
            buyer(),
            Viewer {
                owner: false,
                ..owner()
            },
        ] {
            assert!(feed_tx(&c, &viewer, None).unwrap().items.is_empty());
            assert!(feed_tx(&c, &viewer, Some("share-review")).is_err());
            assert!(mark_read_tx(&c, &viewer, "share-review", &ReadRequest::default()).is_err());
        }
        assert_eq!(
            mark_read_tx(&c, &owner(), "share-review", &ReadRequest::default())
                .unwrap()
                .unread,
            1
        );
        assert!(
            feed_tx(&c, &owner(), None)
                .unwrap()
                .items
                .iter()
                .find(|item| item.id == "share-review")
                .unwrap()
                .read_at
                .is_some()
        );
    }

    #[test]
    fn notification_center_uses_stable_cross_source_pagination_and_preserves_market_read_state() {
        let c = memory();
        let old = market(&c, "buyer", "old", "2026-10-28T00:00:00+00:00");
        mark_read_tx(&c, &buyer(), &old, &ReadRequest::default()).unwrap();
        for index in 0..104 {
            personal(
                &c,
                &format!("client:{index:03}"),
                buyer().email,
                1793145600000,
            );
        }
        let mut seen = std::collections::HashSet::new();
        let mut cursor = None;
        loop {
            let feed = feed_tx(&c, &buyer(), cursor.as_deref()).unwrap();
            assert_eq!(feed.unread, 104);
            for item in &feed.items {
                assert!(seen.insert(item.id.clone()), "duplicate {}", item.id);
            }
            cursor = feed.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(seen.len(), 105);
        assert!(feed_tx(&c, &buyer(), Some("missing")).is_err());
        let (read_at, delivery): (Option<String>, String) = c
            .query_row(
                "SELECT read_at, status FROM market_notification_outbox WHERE dedupe_key = 'old'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(read_at.is_some());
        assert_eq!(
            delivery, "queued",
            "in-app reads must not change delivery state"
        );
    }

    #[test]
    fn notification_center_mark_all_has_a_visible_boundary_and_never_consumes_new_events() {
        let c = memory();
        let old = market(&c, "buyer", "one", "2026-10-28T00:00:00Z");
        personal(&c, "client:old", buyer().email, 1793145599000);
        let boundary = feed_tx(&c, &buyer(), None).unwrap().read_through;
        assert!(
            mark_read_tx(
                &c,
                &owner(),
                "all",
                &ReadRequest {
                    through: boundary.clone()
                }
            )
            .is_err(),
            "another user's read snapshot cannot be reused"
        );
        for invalid in ["", "v1.not-json", "v2.unknown"] {
            assert!(
                mark_read_tx(
                    &c,
                    &buyer(),
                    "all",
                    &ReadRequest {
                        through: Some(invalid.into())
                    }
                )
                .is_err()
            );
        }
        // Same timestamp and an older sort key still represent a NEW event.
        personal(&c, "client:aaa-new", buyer().email, 1793145599000);
        personal(&c, "client:other", "other@example.com", 1793145601000);
        owner_event(&c, "alert:new", 1793145601000);
        assert!(mark_read_tx(&c, &buyer(), "all", &ReadRequest::default()).is_err());
        let result = mark_read_tx(&c, &buyer(), "all", &ReadRequest { through: boundary }).unwrap();
        assert_eq!(result.unread, 1);
        let feed = feed_tx(&c, &buyer(), None).unwrap();
        assert!(
            feed.items
                .iter()
                .find(|item| item.id == "client:aaa-new")
                .unwrap()
                .read_at
                .is_none()
        );
        assert!(
            feed.items
                .iter()
                .find(|item| item.id == old)
                .unwrap()
                .read_at
                .is_some()
        );
        mark_read_tx(&c, &buyer(), "client:old", &ReadRequest::default()).unwrap();
        assert_eq!(
            unread_tx(&c, &buyer()).unwrap(),
            1,
            "repeated reads are idempotent"
        );
        assert_eq!(feed_tx(&c, &owner(), None).unwrap().unread, 1);
        assert_eq!(
            c.query_row("SELECT COUNT(*) FROM user_notification_reads", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn client_termination_settlement_hides_only_that_sellers_cleanup_notice() {
        let c = memory();
        let hidden = termination_started(&c, "term-one", seller().email, 1_793_145_600_000);
        let other_termination =
            termination_started(&c, "term-two", seller().email, 1_793_145_601_000);
        let other_seller = Viewer {
            user_id: "other-seller",
            email: "other-seller@example.com",
            owner: false,
        };
        let other_seller_notice =
            termination_started(&c, "term-three", other_seller.email, 1_793_145_602_000);
        termination_settled(
            &c,
            seller().user_id,
            "term-one",
            "2026-10-28T00:03:00Z",
            json!({"terminationId":"term-one","role":"provider","reason":"voluntary","clientReference":"machine-1",
                "amountUnits":"0","walletReturnUnits":"0","compensationUnits":"0","heldUnits":"0"}),
        );

        let page = feed_tx(&c, &seller(), None).unwrap();
        assert!(!page.items.iter().any(|item| item.id == hidden));
        assert!(page.items.iter().any(|item| item.id == other_termination));
        let settled = page
            .items
            .iter()
            .find(|item| item.event_kind == "client_termination_settled")
            .unwrap();
        assert_eq!(settled.payload["titleZh"], "machine-1 的租约已结束");
        assert_eq!(settled.payload["title"], "Rental of machine-1 has ended");
        assert!(
            settled.payload["summaryZh"]
                .as_str()
                .unwrap()
                .contains("租客主动退租")
        );
        assert!(
            !settled.payload["summaryZh"]
                .as_str()
                .unwrap()
                .contains("$0.00")
        );
        assert_eq!(page.unread, 2);
        assert_eq!(unread_tx(&c, &seller()).unwrap(), 2);

        let other = feed_tx(&c, &other_seller, None).unwrap();
        assert_eq!(other.unread, 1);
        assert_eq!(other.items[0].id, other_seller_notice);
    }

    #[test]
    fn client_termination_feed_copy_is_generated_for_claims_and_legacy_buyer_rows() {
        let c = memory();
        crate::market_notifications::enqueue_user_notification_tx(
            &c,
            "provider",
            seller().user_id,
            "client_termination_claim",
            "client_termination",
            "term-claim",
            "test-claim",
            json!({"terminationId":"term-claim","role":"provider","action":"opened","clientReference":"machine-1",
                "responseDeadline":"2027-01-01T12:00:00Z","claim":"PRIVATE_CLAIM","note":"PRIVATE_NOTE"}),
            "2026-10-28T00:00:00Z",
        )
        .unwrap();
        crate::market_notifications::enqueue_user_notification_tx(
            &c,
            "buyer",
            buyer().user_id,
            "client_termination_settled",
            "client_termination",
            "term-old",
            "test-old-buyer",
            json!({"terminationId":"term-old","role":"buyer","reason":"voluntary","clientReference":"old-machine",
                "amountUnits":"0","walletReturnUnits":"0","compensationUnits":"0"}),
            "2026-10-28T00:01:00Z",
        )
        .unwrap();

        let seller_feed = feed_tx(&c, &seller(), None).unwrap();
        let claim = &seller_feed.items[0];
        assert_eq!(claim.event_kind, "client_termination_claim");
        assert!(
            claim.payload["titleZh"]
                .as_str()
                .unwrap()
                .contains("machine-1")
        );
        assert!(
            claim.payload["summaryZh"]
                .as_str()
                .unwrap()
                .contains("2027-01-01 12:00 UTC")
        );
        assert!(claim.payload.get("claim").is_none() && claim.payload.get("note").is_none());
        assert!(!claim.payload.to_string().contains("PRIVATE"));

        let buyer_feed = feed_tx(&c, &buyer(), None).unwrap();
        let old = &buyer_feed.items[0];
        assert_eq!(old.event_kind, "client_termination_settled");
        assert!(
            old.payload["summaryZh"]
                .as_str()
                .unwrap()
                .starts_with("old-machine · 你已退租。")
        );
        for bad in ["数据", "workspace data", "deletion", "$0.00"] {
            assert!(!old.payload["summaryZh"].as_str().unwrap().contains(bad));
            assert!(!old.payload["summaryEn"].as_str().unwrap().contains(bad));
        }

        let mut past = buyer_feed.items;
        past[0].ended = true;
        enrich_page(&c.page(), &buyer(), &mut past);
        assert_eq!(past[0].payload.get("rentalsPaused"), Some(&Value::Null));
    }

    #[test]
    fn hidden_client_cleanup_notice_keeps_cursor_and_read_target_scoped() {
        let c = memory();
        let older = market(&c, seller().user_id, "older", "2026-10-28T00:00:00Z");
        let millis = DateTime::parse_from_rfc3339("2026-10-28T00:01:00Z")
            .unwrap()
            .timestamp_millis();
        let hidden = termination_started(&c, "term-one", seller().email, millis);
        termination_settled(
            &c,
            seller().user_id,
            "term-one",
            "2026-10-28T00:02:00Z",
            json!({"terminationId":"term-one","role":"provider","reason":"voluntary","clientReference":"machine-1",
                "amountUnits":"0","walletReturnUnits":"0","compensationUnits":"0","heldUnits":"0"}),
        );

        let first = feed_tx(&c, &seller(), None).unwrap();
        assert!(!first.items.iter().any(|item| item.id == hidden));
        let page = feed_tx(&c, &seller(), Some(&hidden)).unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, older);

        let before = unread_tx(&c, &seller()).unwrap();
        let result = mark_read_tx(&c, &seller(), &hidden, &ReadRequest::default()).unwrap();
        assert_eq!(result.unread, before);
        assert!(mark_read_tx(&c, &buyer(), &hidden, &ReadRequest::default()).is_err());
        assert!(feed_tx(&c, &buyer(), Some(&hidden)).is_err());
    }

    #[test]
    fn notification_center_client_events_are_verified_deduplicated_and_transactional() {
        let c = memory();
        c.execute(
            "INSERT INTO installations (id, public_key, platform, app_version, owner_email,
            created_at, last_seen_at, control_secret_b64) VALUES ('client', 'key', 'linux', 'test',
            'Buyer@Example.com', '2026-10-28T00:00:00Z', '2026-10-28T00:00:00Z', 'secret')",
            [],
        )
        .unwrap();
        client_event_tx(&c, "client", "client_offline", 1, Utc::now()).unwrap();
        assert_eq!(
            unread_tx(&c, &buyer()).unwrap(),
            0,
            "unverified owner cannot receive a notice"
        );
        c.execute("UPDATE installations SET owner_verified_at = '2026-10-28T00:00:00Z' WHERE id = 'client'", []).unwrap();
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        client_event_tx(&tx, "client", "client_offline", 1, Utc::now()).unwrap();
        drop(tx);
        assert_eq!(unread_tx(&c, &buyer()).unwrap(), 0);
        for _ in 0..3 {
            client_event_tx(&c, "client", "client_offline", 1, Utc::now()).unwrap();
        }
        client_event_tx(&c, "client", "client_recovered", 1, Utc::now()).unwrap();
        client_event_tx(&c, "client", "client_offline", 2, Utc::now()).unwrap();
        let feed = feed_tx(&c, &buyer(), None).unwrap();
        assert_eq!(feed.unread, 2);
        assert_eq!(feed.items.iter().filter(|n| n.ended).count(), 1);
        let offline = feed
            .items
            .iter()
            .find(|n| n.ended && n.event_kind == "client_offline")
            .unwrap();
        assert_eq!(offline.payload, json!({"clientLabel":"client"}));
        assert!(feed.items.iter().all(|n| n.read_at.is_none()));
        assert!(
            feed.items
                .iter()
                .all(|item| item.payload.as_object().unwrap().len() == 1)
        );
        assert!(!serde_json::to_string(&feed).unwrap().contains("secret"));
        c.execute(
            "UPDATE installations SET owner_email = 'other@example.com' WHERE id = 'client'",
            [],
        )
        .unwrap();
        let other = Viewer {
            user_id: "other",
            email: "other@example.com",
            owner: false,
        };
        assert_eq!(
            unread_tx(&c, &other).unwrap(),
            0,
            "historical notices never transfer with Client ownership"
        );
    }
}
