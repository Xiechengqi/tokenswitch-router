//! Saved rules only. Resolve the viewer and read the page in one read snapshot.
use super::{AppError, Connection, MAX_USER_MODEL_ROUTE_EVENTS_PER_USER, params};
use crate::ServerState;
use crate::models::{UserModelRouteInput, UserModelRoutingAgentLayerInput};
use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, header};
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

const PAGE_BYTES: i64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HistoryQuery {
    before: Option<String>,
}

#[derive(Serialize)]
struct Page {
    versions: Vec<Version>,
    next: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Version {
    revision: i64,
    created_at: String,
    #[serde(flatten)]
    rules: Rules,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Rules {
    routes: Vec<UserModelRouteInput>,
    agent_layers: Vec<UserModelRoutingAgentLayerInput>,
}

fn parse_rules(raw: &str) -> serde_json::Result<Rules> {
    if raw.trim_start().starts_with('[') {
        Ok(Rules {
            routes: serde_json::from_str(raw)?,
            agent_layers: vec![],
        })
    } else {
        serde_json::from_str(raw)
    }
}

pub(crate) async fn get(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<HistoryQuery>,
) -> Result<impl IntoResponse, AppError> {
    let before = query
        .before
        .map(|s| {
            s.parse::<i64>()
                .ok()
                .filter(|&n| n > 0 && s.bytes().all(|b| b.is_ascii_digit()))
                .ok_or_else(|| AppError::BadRequest("invalid history revision".into()))
        })
        .transpose()?;
    let reader = state.clone();
    let page = state
        .store
        .read(move |c| {
            let session = crate::api::read_router_session_tx(&reader, c, &headers, false)?
                .ok_or_else(|| AppError::Unauthorized("session not found".into()))?;
            reader.store.check_non_market_email(&session.email)?;
            read_page(c, &session.user_id, before)
        })
        .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(page)))
}

fn read_page(c: &Connection, user: &str, before: Option<i64>) -> Result<Page, AppError> {
    // query_map materializes its result. Size the range first without loading
    // the JSON bodies. The extra revision is a lookahead for the next cursor.
    let limit = MAX_USER_MODEL_ROUTE_EVENTS_PER_USER;
    let sizes = c
        .prepare(
            "SELECT revision, octet_length(routes_json) FROM user_model_route_events
         WHERE user_id=?1 AND revision<=?2 ORDER BY revision DESC LIMIT ?3",
        )?
        .query_map(
            params![user, before.map_or(i64::MAX, |n| n - 1), (limit + 1) as i64],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )?
        .collect::<Result<Vec<_>, _>>()?;

    let mut remaining = sizes.as_slice();
    let mut versions = vec![];
    while let Some(&(first, mut bytes)) = remaining.first() {
        let mut count = 1;
        while count < remaining.len() && count < limit && bytes + remaining[count].1 <= PAGE_BYTES {
            bytes += remaining[count].1;
            count += 1;
        }
        let last = remaining[count - 1].0;
        remaining = &remaining[count..];
        let mut statement = c.prepare(
            "SELECT revision, created_at, routes_json FROM user_model_route_events
             WHERE user_id=?1 AND revision BETWEEN ?2 AND ?3 ORDER BY revision DESC",
        )?;
        for row in statement.query_map(params![user, last, first], |r| {
            Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get::<_, String>(2)?))
        })? {
            let (revision, created_at, raw) = row?;
            match parse_rules(&raw) {
                Ok(rules) => versions.push(Version {
                    revision,
                    created_at,
                    rules,
                }),
                Err(_) => tracing::warn!(revision, "skipping invalid model routing snapshot"),
            }
        }
        // Even a page-sized corrupt snapshot must not hide older versions.
        if !versions.is_empty() {
            break;
        }
    }
    let next = versions
        .last()
        .filter(|_| !remaining.is_empty())
        .map(|v| v.revision);
    Ok(Page { versions, next })
}
