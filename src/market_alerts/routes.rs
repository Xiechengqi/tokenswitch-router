//! `/v1/market-alerts`. Buyers manage their own alerts; sellers read only
//! anonymous headcounts. An object of someone else answers like one that
//! does not exist.
use super::*;
use crate::{ServerState, models::AuthSession};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::{delete, get},
};
use serde::Deserialize;

pub(crate) fn router() -> Router<ServerState> {
    Router::new()
        .route("/v1/market-alerts", get(list).post(create))
        .route("/v1/market-alerts/demand", get(demand))
        .route("/v1/market-alerts/:id", delete(cancel))
}

type Answer = Result<Json<Value>>;

async fn session(state: &ServerState, headers: &HeaderMap) -> Result<AuthSession> {
    crate::api::resolve_router_session(state, headers)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))
}

fn view(alert: &Alert) -> Value {
    json!({
        "id": alert.id,
        "market": alert.market,
        "criteria": alert.criteria_json,
        "status": alert.status,
        "createdMs": alert.created_ms,
        "expiresMs": alert.expires_ms,
        "notifiedMs": alert.notified_ms,
    })
}

fn by_id(c: &Connection, id: &str) -> Result<Option<Alert>> {
    c.query_row(
        &format!("SELECT {ALERT_ROW} FROM market_alerts WHERE id=?1"),
        params![id],
        alert_row,
    )
    .optional()
    .map_err(Into::into)
}

async fn list(State(state): State<ServerState>, headers: HeaderMap) -> Answer {
    let me = session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    let since = now() - PERIOD_MS;
    let items = rows(
        &c,
        &format!(
            "SELECT {ALERT_ROW} FROM market_alerts WHERE user_id=?1
             AND (status='active' OR (status='notified' AND notified_ms>=?2))
             ORDER BY created_ms DESC"
        ),
        params![me.user_id, since],
        alert_row,
    )?;
    Ok(Json(
        json!({"items": items.iter().map(view).collect::<Vec<_>>(), "limit": LIMIT}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Create {
    market: String,
    criteria: Value,
}

async fn create(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<Create>,
) -> Answer {
    let me = session(&state, &headers).await?;
    if !matches!(
        input.market.as_str(),
        "token" | "share" | "client" | "voucher"
    ) {
        return Err(invalid("unknown market"));
    }
    let (criteria, canonical, key) = validate(&input.market, &input.criteria)?;
    let ts = now();
    let email = me.email.trim().to_ascii_lowercase();
    let probe = Alert {
        id: String::new(),
        user_id: me.user_id.clone(),
        market: input.market.clone(),
        criteria: criteria.clone(),
        criteria_json: canonical.clone(),
        criteria_key: key.clone(),
        status: "active".into(),
        matched_ms: None,
        created_ms: ts,
        expires_ms: ts + PERIOD_MS,
        notified_ms: None,
    };
    if input.market == "token"
        && let Criteria::Token { model: Some(model) } = &criteria
    {
        // A model the catalog does not carry can never come into stock.
        let catalog = crate::token_market::control::cached_catalog(&state).await?;
        let known = catalog["models"].as_array().is_some_and(|models| {
            models
                .iter()
                .any(|row| row["model"].as_str() == Some(model.as_str()))
        });
        if !known {
            return Err(invalid("model is not in the enabled catalog"));
        }
    }
    // Submitting the same condition again returns the existing alert rather
    // than an error; that is not a creation, so it wins over the stock check.
    // Both reads are expiry-aware: a row past its end is retired on the spot
    // instead of answering as if it still counted. The cap check here is the
    // cheap early copy of the transactional one in insert_tx, so a full
    // account cannot keep triggering whole-catalog scans.
    let existing = {
        let c = state.store.conn.lock().await;
        c.execute(
            "UPDATE market_alerts SET status='expired' WHERE user_id=?1 AND status='active' AND expires_ms<=?2",
            params![me.user_id, ts],
        )?;
        let existing = c
            .query_row(
                &format!(
                    "SELECT {ALERT_ROW} FROM market_alerts WHERE user_id=?1 AND market=?2 AND criteria_key=?3 AND status='active'"
                ),
                params![me.user_id, input.market, key],
                alert_row,
            )
            .optional()?;
        if existing.is_some() {
            existing
        } else {
            let active: i64 = c.query_row(
                "SELECT COUNT(*) FROM market_alerts WHERE user_id=?1 AND status='active'",
                params![me.user_id],
                |r| r.get(0),
            )?;
            if active >= LIMIT {
                return Err(AppError::Coded {
                    status: StatusCode::TOO_MANY_REQUESTS,
                    code: "MARKET_ALERT_LIMIT",
                    message: format!("at most {LIMIT} active alerts per person"),
                    details: json!({"limit": LIMIT}),
                });
            }
            None
        }
    };
    if let Some(existing) = existing {
        return Ok(Json(json!({"alert": view(&existing)})));
    }
    if worker::available(&state, &probe, &email).await? {
        return Ok(Json(json!({"available": true})));
    }
    let c = state.store.conn.lock().await;
    let alert = atomic(&c, |c| insert_tx(c, &me.user_id, probe))?;
    Ok(Json(json!({"alert": view(&alert)})))
}

/// Insert after the per-person limit check; a lost race with the same
/// condition answers with the winner, never an error.
pub(crate) fn insert_tx(c: &Connection, user_id: &str, probe: Alert) -> Result<Alert> {
    // An expired row still occupies the unique index until the worker sweeps
    // it; retire this user's due rows first so a fresh one can take the slot.
    c.execute(
        "UPDATE market_alerts SET status='expired' WHERE user_id=?1 AND status='active' AND expires_ms<=?2",
        params![user_id, probe.created_ms],
    )?;
    let active: i64 = c.query_row(
        "SELECT COUNT(*) FROM market_alerts WHERE user_id=?1 AND status='active' AND expires_ms>?2",
        params![user_id, probe.created_ms],
        |r| r.get(0),
    )?;
    if active >= LIMIT {
        return Err(AppError::Coded {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: "MARKET_ALERT_LIMIT",
            message: format!("at most {LIMIT} active alerts per person"),
            details: json!({"limit": LIMIT}),
        });
    }
    let alert = Alert {
        id: id(),
        user_id: user_id.to_owned(),
        ..probe
    };
    let inserted = c.execute(
        "INSERT OR IGNORE INTO market_alerts
         (id,user_id,market,criteria_json,criteria_key,status,matched_ms,created_ms,expires_ms,notified_ms)
         VALUES (?1,?2,?3,?4,?5,'active',NULL,?6,?7,NULL)",
        params![
            alert.id,
            user_id,
            alert.market,
            alert.criteria_json.to_string(),
            alert.criteria_key,
            alert.created_ms,
            alert.expires_ms
        ],
    )?;
    if inserted == 1 {
        return Ok(alert);
    }
    c.query_row(
        &format!(
            "SELECT {ALERT_ROW} FROM market_alerts WHERE user_id=?1 AND market=?2 AND criteria_key=?3 AND status='active'"
        ),
        params![user_id, alert.market, alert.criteria_key],
        alert_row,
    )
    .optional()?
    .ok_or_else(|| AppError::Conflict("market alert changed while creating".into()))
}

async fn cancel(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let me = session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    atomic(&c, |c| cancel_tx(c, &id, &me.user_id))?;
    Ok(Json(json!({"ok": true})))
}

/// Cancelling is idempotent for the owner; someone else's alert answers like
/// one that does not exist.
pub(crate) fn cancel_tx(c: &Connection, id: &str, user_id: &str) -> Result<()> {
    let Some(existing) = by_id(c, id)? else {
        return Err(AppError::NotFound("market alert not found".into()));
    };
    if existing.user_id != user_id {
        return Err(AppError::NotFound("market alert not found".into()));
    }
    if existing.status != "cancelled" {
        c.execute(
            "UPDATE market_alerts SET status='cancelled' WHERE id=?1 AND status IN ('active','notified')",
            params![id],
        )?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DemandQuery {
    market: String,
}

async fn demand(
    State(state): State<ServerState>,
    Query(query): Query<DemandQuery>,
    headers: HeaderMap,
) -> Answer {
    let me = session(&state, &headers).await?;
    if !matches!(
        query.market.as_str(),
        "token" | "share" | "client" | "voucher"
    ) {
        return Err(invalid("unknown market"));
    }
    let c = state.store.conn.lock().await;
    Ok(Json(
        json!({"items": demand_tx(&c, &query.market, &me.user_id, now())?}),
    ))
}

/// Counts and conditions only. The query never selects a user column, so no
/// identity can leak into the response by accident.
pub(crate) fn demand_tx(c: &Connection, market: &str, viewer: &str, ts: i64) -> Result<Vec<Value>> {
    rows(
        c,
        "SELECT criteria_json, COUNT(DISTINCT user_id) FROM market_alerts
         WHERE market=?1 AND status='active' AND expires_ms>?2 AND user_id!=?3
           AND user_id IN (SELECT id FROM users WHERE status='active' AND email_verified_at IS NOT NULL)
         GROUP BY market, criteria_key ORDER BY 2 DESC, criteria_key LIMIT 20",
        params![market, ts, viewer],
        |r| {
            let criteria: String = r.get(0)?;
            Ok(json!({
                "criteria": serde_json::from_str::<Value>(&criteria).unwrap_or(json!({})),
                "people": r.get::<_, i64>(1)?,
            }))
        },
    )
}
