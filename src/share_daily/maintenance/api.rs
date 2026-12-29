use super::*;
use crate::{ServerState, market_finance_auth as auth};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::{get, patch, post},
};

type Answer = Result<Json<Value>>;

pub(crate) fn router() -> Router<ServerState> {
    Router::new()
        .route("/v1/market-maintenance", get(preview).post(schedule))
        .route("/v1/market-maintenance/clients", get(clients))
        .route("/v1/market-maintenance/:id", patch(update))
        .route("/v1/market-maintenance/:id/cancel", post(cancel))
        .route("/v1/market-maintenance/:id/finish", post(finish))
        .layer(axum::middleware::map_response(routes::private))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Preview {
    client_id: String,
    #[serde(default)]
    offset_minutes: i64,
}

// One covering range scan. Rotate the 1,440 minute bins into local time,
// then slide each window around midnight. Ties go to the earliest local start.
pub(super) fn quiet(c: &Connection, client: &str, offset: i64, ts: i64) -> Result<Value> {
    if !(-840..=840).contains(&offset) {
        return Err(invalid_plan());
    }
    let data = rows(
        c,
        "SELECT created_at/60+?4 AS minute,count(*) FROM share_request_logs
        INDEXED BY maintenance_requests WHERE installation_id=?1 AND is_health_check=0
        AND created_at>=?2 AND created_at<?3 GROUP BY minute",
        params![client, (ts - WEEK_MS) / 1000, ts / 1000, offset],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )?;
    let mut days = std::collections::HashSet::new();
    let mut counts = [0_i64; 1440];
    for (minute, n) in data {
        days.insert(minute.div_euclid(1440));
        counts[minute.rem_euclid(1440) as usize] += n;
    }
    if days.len() < 3 {
        return Ok(Value::Null);
    }
    let mut suggestions = json!({});
    for length in DURATIONS {
        let n = length as usize;
        let mut total: i64 = counts[..n].iter().sum();
        let mut best = (total, 0);
        for i in 1..1440 {
            total += counts[(i + n - 1) % 1440] - counts[i - 1];
            best = best.min((total, i));
        }
        suggestions[length.to_string()] = json!(best.1);
    }
    Ok(suggestions)
}

pub(super) fn plan(c: &Connection, client: &str, ts: i64) -> Result<Value> {
    if let Some(p) = c.query_row("SELECT id,start_ms,end_ms,reason,extended,revision FROM market_maintenance
        WHERE installation_id=?1 AND status='open' AND end_ms>?2",params![client,ts],|r|Ok(json!({
        "id":r.get::<_,String>(0)?,"startMs":r.get::<_,i64>(1)?,"endMs":r.get::<_,i64>(2)?,
        "reason":r.get::<_,String>(3)?,"extended":r.get::<_,bool>(4)?,"revision":r.get::<_,i64>(5)?
    }))).optional()? { return Ok(p); }
    let Some(end) = c.query_row(
        "SELECT max(end_ms) FROM market_maintenance WHERE installation_id=?1
        AND status IN ('open','finished') AND end_ms<=?2 AND end_ms>start_ms",
        params![client, ts],
        |r| r.get::<_, Option<i64>>(0),
    )?
    else {
        return Ok(Value::Null);
    };
    let mut down=exists(c,"SELECT EXISTS(SELECT 1 FROM shares s JOIN share_daily_outages o USING(share_id)
        WHERE s.installation_id=?1 AND o.ended_ms IS NULL AND o.started_ms<?2 AND o.reason NOT IN (SELECT value FROM json_each(?3)))",
        params![client,end,outage::PLATFORM_JSON.as_str()])?;
    down |= offline_since(c, client, ts)?.is_some_and(|at| at < end);
    if !down
        && let Some(lease) = c
            .query_row(
                "SELECT id FROM online_client_leases
        WHERE installation_id=?1 AND released_at IS NULL",
                params![client],
                |r| r.get::<_, String>(0),
            )
            .optional()?
    {
        down = crate::online_client_market::outage::status_tx(c, &lease, ts / 1000)?
            .and_then(|s| s.started_at)
            .is_some_and(|at| at * 1000 < end);
    }
    Ok(if down {
        json!({"endMs":end,"overdue":true})
    } else {
        Value::Null
    })
}

// The list deliberately omits the log scan. Only an opened editor needs it.
async fn clients(State(state): State<ServerState>, headers: HeaderMap) -> Answer {
    let seller = routes::session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    let ts = now();
    let items = rows(
        &c,
        "SELECT i.id,coalesce(t.subdomain,i.id), EXISTS(SELECT 1 FROM market_maintenance m
             WHERE m.installation_id=i.id AND m.status IN ('open','finished'))
        FROM installations i
        LEFT JOIN installation_client_tunnels t ON t.installation_id=i.id AND t.enabled=1
          AND lower(trim(t.owner_email))=lower(trim(i.owner_email))
        WHERE i.lifecycle='active' AND i.owner_verified_at IS NOT NULL
          AND lower(trim(i.owner_email))=lower(trim(?1)) ORDER BY 2",
        params![seller.email],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        },
    )?;
    let items = items
        .into_iter()
        .map(|(client, label, has_plan)| {
            let current = if has_plan {
                plan(&c, &client, ts)?
            } else {
                Value::Null
            };
            Ok(json!({"clientId":client,"label":label,"plan":current}))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Json(json!({"items":items})))
}

async fn preview(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<Preview>,
) -> Answer {
    let who = routes::seller(&routes::session(&state, &headers).await?);
    let ts = now();
    let client = q.client_id;
    let (reader, mut out) = {
        let c = state.store.conn.lock().await;
        owner(&c, &who, &client)?;
        (
            c.open_reader()?,
            json!({"plan":plan(&c,&client,ts)?,"impact":notices::impact(&c,&client,ts)?}),
        )
    };
    // A week of a busy Client's requests must not hold up the shared connection.
    out["suggestions"] =
        tokio::task::spawn_blocking(move || quiet(&reader, &client, q.offset_minutes, ts))
            .await
            .map_err(|e| AppError::Internal(format!("quiet hours failed: {e}")))??;
    Ok(Json(out))
}

async fn write(
    state: ServerState,
    headers: HeaderMap,
    f: impl FnOnce(&Connection, &Seller, i64) -> Result<String>,
) -> Answer {
    let session = auth::write_session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    let ts = now();
    let id = atomic(&c, |c| {
        auth::require_live_session_tx(c, &session, &time(ts)?)?;
        f(c, &routes::seller(&session), ts)
    })?;
    refresh(&c, ts)?;
    Ok(Json(json!({"id":id})))
}

async fn schedule(State(s): State<ServerState>, h: HeaderMap, Json(input): Json<Create>) -> Answer {
    write(s, h, |c, who, ts| create(c, who, input, ts)).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Update {
    revision: i64,
    start_ms: Option<i64>,
    duration_minutes: Option<i64>,
    extend_minutes: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    revision: i64,
}

async fn modify(s: ServerState, h: HeaderMap, id: String, revision: i64, action: Edit) -> Answer {
    write(s, h, |c, who, ts| {
        edit(c, who, &id, revision, action, ts)?;
        Ok(id)
    })
    .await
}

async fn update(
    State(s): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(v): Json<Update>,
) -> Answer {
    let action = match (v.start_ms, v.duration_minutes, v.extend_minutes) {
        (Some(at), Some(minutes), None) => Edit::Reschedule(at, minutes),
        (None, None, Some(minutes)) => Edit::Extend(minutes),
        _ => return Err(invalid_plan()),
    };
    modify(s, h, id, v.revision, action).await
}

async fn cancel(
    State(s): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(v): Json<Revision>,
) -> Answer {
    modify(s, h, id, v.revision, Edit::Cancel).await
}

async fn finish(
    State(s): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(v): Json<Revision>,
) -> Answer {
    modify(s, h, id, v.revision, Edit::Finish).await
}
