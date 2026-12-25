//! What the Router owner sees of live routing: every request with the Shares it
//! went through, how traffic spreads, and where the next request would go.
//! Read only. Orders and attempts come from the market database, the Shares
//! that were passed over from the observation database.
use super::*;
use crate::{
    ServerState,
    metrics::market_routes::{RETENTION_MS, RouteDecision, RouteFilter, RouteRefusal},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use std::collections::{BTreeMap, BTreeSet};
use supply::Snapshot;

const PAGE: usize = 50;
/// No sign of life for this long is worth a look, even for slow reasoning.
const SILENT_MS: i64 = 30_000;
/// Endings that say nothing about the choice of a Share.
const BUYER_SIDE: &str = "'invalid_request','content_refusal','content_filtered','other_cancellation','downstream_closed','downstream_stalled'";

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Filter {
    model: Option<String>,
    supplier: Option<String>,
    share: Option<String>,
    problem: Option<bool>,
    /// `{ms}-{order id}` or `{ms}-r{seq}`, from the last row of a page.
    before: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Window {
    range: Option<String>,
}

fn rows(c: &Connection, sql: &str, values: impl crate::db::Params) -> Result<Vec<Value>> {
    c.prepare(sql)?
        .query_map(values, |r| r.get::<_, String>(0))?
        .collect::<crate::db::Result<Vec<_>>>()?
        .iter()
        .map(|s| decode(s))
        .collect()
}

/// Share subdomains and buyer emails. Only the owner gets here.
fn names(c: &Connection, ids: BTreeSet<&str>) -> Result<BTreeMap<String, String>> {
    Ok(c.prepare(
        "SELECT share_id,subdomain FROM shares WHERE share_id IN (SELECT value FROM json_each(?1))
         UNION ALL SELECT id,email_normalized FROM users WHERE id IN (SELECT value FROM json_each(?1))
         UNION ALL SELECT id,label FROM token_market_keys WHERE id IN (SELECT value FROM json_each(?1))",
    )?
    .query_map(params![encode(&ids)?], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect::<crate::db::Result<_>>()?)
}

fn cursor(before: Option<&str>) -> Result<Option<(i64, &str)>> {
    before
        .map(|v| {
            v.split_once('-')
                .and_then(|(ms, id)| Some((ms.parse().ok()?, id)))
                .ok_or_else(|| invalid("invalid cursor"))
        })
        .transpose()
}

pub(super) fn orders(c: &Connection, f: &Filter, ts: i64) -> Result<Vec<Value>> {
    // Refusals sort after the orders of the same millisecond, so an order
    // cursor is exact and a refusal cursor has passed all of them.
    let (ms, id) = cursor(f.before.as_deref())?.unzip();
    let id = id.map(|id| if id.starts_with('r') { "" } else { id });
    rows(
        c,
        &format!(
            "SELECT json_object('id',o.id,'atMs',o.started_ms,'model',o.model,'api',o.api,'buyer',o.buyer,'keyId',o.key_id,
               'status',o.status,'reason',o.reason,'paidUnits',cast(o.paid_units AS TEXT),'completedMs',o.completed_ms,
               'attempts',(SELECT json_group_array(json(item)) FROM (SELECT json_object('id',a.id,'position',a.position,'shareId',a.share_id,
                 'supplier',coalesce(a.binding->'admission'->>'supplier',a.binding->>'providerType'),
                 'startedMs',a.started_ms,'headMs',a.dispatched_ms,'outputMs',a.output_ms,'finishedMs',a.finished_ms,
                 'result',a.result,'effect',a.effect,'http',a.http_status,'retrySafe',a.retry_safe,
                 'why',a.decision_json->>'reason','ppm',a.decision_json->>'coefficientPpm','waitedMs',a.decision_json->>'waitedMs',
                 'offered',a.decision_json->>'offered') AS item
                 FROM token_market_attempts a WHERE a.order_id=o.id ORDER BY a.position)))
             FROM token_market_orders o
             WHERE o.started_ms>=?9 AND (?1 IS NULL OR (o.started_ms,o.id)<(?1,?2)) AND (?3 IS NULL OR o.model=?3)
               AND ((?4 IS NULL AND ?5 IS NULL) OR EXISTS(SELECT 1 FROM token_market_attempts a WHERE a.order_id=o.id
                 AND (?4 IS NULL OR coalesce(a.binding->'admission'->>'supplier',a.binding->>'providerType')=?4)
                 AND (?5 IS NULL OR a.share_id=?5)))
               AND (NOT ?6 OR (o.status IN ('failed','interrupted') AND coalesce(o.reason,'') NOT IN ({BUYER_SIDE}))
                 OR EXISTS(SELECT 1 FROM token_market_attempts a WHERE a.order_id=o.id AND (a.position>1
                   OR (a.finished_ms IS NULL AND a.dispatched_ms IS NULL AND a.started_ms<?7))))
             ORDER BY o.started_ms DESC,o.id DESC LIMIT ?8"
        ),
        params![
            ms,
            id,
            f.model,
            f.supplier,
            f.share,
            f.problem.unwrap_or(false),
            ts - SILENT_MS,
            PAGE as i64 + 1,
            // As far back as the choices are kept, which also bounds the search
            // for a rare match.
            ts - RETENTION_MS
        ],
    )
}

fn refusal(r: &RouteRefusal) -> Value {
    let d = &r.decision;
    // Say what stood in the way without sending every Share.
    let mut why = BTreeMap::<String, usize>::new();
    for x in d.candidates.as_array().into_iter().flatten() {
        let part = |key: &str| x[key].as_str().unwrap_or_default();
        *why.entry(format!("{}:{}", part("state"), part("reason")))
            .or_default() += 1;
    }
    json!({"id":format!("r{}",r.seq),"atMs":d.at_ms,"model":d.model,"api":d.api,"buyer":d.buyer,"keyId":d.key_id,
        "status":"refused","reason":d.reason,"requests":d.requests,"obstacles":why,"attempts":[]})
}

pub(super) async fn list(
    State(state): State<ServerState>,
    Query(f): Query<Filter>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    control::reader(&state, &h, true).await?;
    let before = match cursor(f.before.as_deref())? {
        None => None,
        Some((ms, id)) => Some((
            ms,
            match id.strip_prefix('r') {
                Some(seq) => seq.parse().map_err(|_| invalid("invalid cursor"))?,
                // All refusals of this millisecond are still to come.
                None => i64::MAX,
            },
        )),
    };
    let refused = state
        .metrics
        .store()
        .refused_routes(RouteFilter {
            before,
            model: f.model.clone(),
            supplier: f.supplier.clone(),
            share: f.share.clone(),
            limit: PAGE as i64 + 1,
        })
        .await?;
    let c = state.store.conn.lock().await;
    let ts = now();
    let mut items = orders(&c, &f, ts)?;
    items.extend(refused.iter().map(refusal));
    // Stable: at the same millisecond the orders stay in front.
    items.sort_by_key(|v| std::cmp::Reverse(v["atMs"].as_i64()));
    let more = items.len() > PAGE;
    items.truncate(PAGE);
    let mut ids = BTreeSet::new();
    for v in &items {
        ids.extend(v["buyer"].as_str());
        ids.extend(v["keyId"].as_str());
        for a in v["attempts"].as_array().into_iter().flatten() {
            ids.extend(a["shareId"].as_str());
        }
    }
    let names = names(&c, ids)?;
    Ok(Json(
        json!({"items":items,"hasMore":more,"names":names,"nowMs":ts}),
    ))
}

/// Every Share weighed for one request, decision by decision.
pub(super) async fn detail(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    control::reader(&state, &h, true).await?;
    let store = state.metrics.store();
    let decisions: Vec<RouteDecision> = match id.strip_prefix('r').map(str::parse) {
        Some(Ok(seq)) => store.refused_route(seq).await?.into_iter().collect(),
        _ => store.order_routes(id).await?,
    };
    let ids = decisions
        .iter()
        .flat_map(|d| d.candidates.as_array().into_iter().flatten())
        .filter_map(|v| v["share"].as_str())
        .collect();
    let names = names(&*state.store.conn.lock().await, ids)?;
    Ok(Json(
        json!({"decisions":decisions,"names":names,"nowMs":now()}),
    ))
}

pub(super) fn traffic(c: &Connection, from: i64) -> Result<(Value, Vec<Value>)> {
    let stats: String = c.query_row(
        &format!(
            "SELECT json_object('orders',count(*),'active',coalesce(sum(o.status='active'),0),
               'judged',coalesce(sum(judged),0),'succeeded',coalesce(sum(o.status='success' AND judged),0),
               'switched',coalesce(sum(a.position>1),0),'rescued',coalesce(sum(o.status='success' AND a.position>1),0))
             FROM (SELECT *,status IN ('success','failed','interrupted') AND coalesce(reason,'') NOT IN ({BUYER_SIDE}) AS judged
               FROM token_market_orders WHERE started_ms>=?1) o
             LEFT JOIN token_market_attempts a ON a.id=o.attempt_id"
        ),
        params![from],
        |r| r.get(0),
    )?;
    let flows = rows(
        c,
        "SELECT json_object('model',model,'supplier',supplier,'shareId',share_id,'attempts',count(*),
           'failed',sum(effect IS NOT NULL AND effect NOT IN ('neutral','success','verifying')),'active',sum(finished_ms IS NULL),
           'firstMs',cast(avg(CASE WHEN effect='success' THEN output_ms-started_ms END) AS INTEGER))
         FROM (SELECT *,coalesce(binding->'admission'->>'supplier',binding->>'providerType') AS supplier
           FROM token_market_attempts WHERE started_ms>=?1)
         GROUP BY model,supplier,share_id ORDER BY count(*) DESC",
        params![from],
    )?;
    Ok((decode(&stats)?, flows))
}

pub(super) async fn overview(
    State(state): State<ServerState>,
    Query(q): Query<Window>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    control::reader(&state, &h, true).await?;
    let ts = now();
    let from = ts
        - match q.range.as_deref().unwrap_or("day") {
            "quarter" => 900_000,
            "day" => 86_400_000,
            "week" => RETENTION_MS,
            _ => return Err(invalid("invalid range")),
        };
    let refused = state.metrics.store().refused_route_counts(from).await?;
    let network = Snapshot::new(&state).await;
    let c = state.store.conn.lock().await;
    let (mut stats, flows) = traffic(&c, from)?;
    stats["refused"] = json!(refused.values().sum::<i64>());
    let items = crate::store::matching_shares(&c, None, Some(&state.store.market_email))?;
    let mut supply = Vec::new();
    let mut unlisted = BTreeSet::new();
    for p in supply::products(&c)?
        .iter()
        .filter(|p| p.enabled)
        .flat_map(|p| p.variants())
    {
        let view = supply::evaluate(
            &c,
            &state.store,
            &network,
            &items,
            &p,
            ts,
            supply::View::Dispatch,
        )?;
        let mut shares = scheduler::survey(&c, &view.offers, &p.model, ts)?;
        shares.extend(view.excluded);
        if shares.is_empty() {
            unlisted.insert(p.model);
        } else {
            supply.push(json!({"model":p.model,"api":p.api,"shares":shares}));
        }
    }
    // Listed for one API is listed.
    unlisted.retain(|model| supply.iter().all(|v| v["model"] != model.as_str()));
    let mut ids = BTreeSet::new();
    ids.extend(flows.iter().filter_map(|v| v["shareId"].as_str()));
    for v in &supply {
        for x in v["shares"].as_array().into_iter().flatten() {
            ids.extend(x["share"].as_str());
        }
    }
    let names = names(&c, ids)?;
    Ok(Json(
        json!({"stats":stats,"flows":flows,"refused":refused,"supply":supply,"unlisted":unlisted,"names":names,"nowMs":ts}),
    ))
}
