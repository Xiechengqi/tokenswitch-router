use super::*;
use crate::{
    ServerState,
    api::{AdminModelPriceRatesRequest, parse_model_price_rates, require_admin_session},
    model_price_catalog::{
        PricingCatalog,
        supplier::{self, Edit},
    },
    model_pricing::{ContextTier, ModelPrice, ServiceTier},
};
use axum::{
    Json,
    extract::{Query, State},
    http::HeaderMap,
};
use chrono::Utc;
use serde_json::{Value, json};

type Answer = Result<Json<Value>>;

fn rates(p: &ModelPrice) -> Option<Value> {
    let r = p.rate_at(ServiceTier::Standard, ContextTier::Base)?;
    Some(
        json!({"input":r.input_micros_per_1m,"output":r.output_micros_per_1m,
        "cacheRead":r.cache_read_micros_per_1m,"cacheWrite5m":r.cache_write_5m_micros_per_1m,"cacheWrite1h":r.cache_write_1h_micros_per_1m}),
    )
}
fn entry(p: &ModelPrice) -> Value {
    json!({"priceKey":p.price_key,"displayName":p.display_name,"ratesMicrosPer1m":rates(p)})
}
#[derive(Deserialize)]
pub(crate) struct Search {
    q: Option<String>,
    limit: Option<usize>,
}
pub(crate) async fn search(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(input): Query<Search>,
) -> Answer {
    require_admin_session(&state, &headers).await?;
    let q = input.q.unwrap_or_default().trim().to_ascii_lowercase();
    if q.len() > 250 {
        return Err(AppError::BadRequest("invalid price query".into()));
    }
    let catalog = state.store.pricing_catalog();
    let parts: Vec<_> = q.split_whitespace().collect();
    let name = parts.join("-");
    let mut entries: Vec<_> = catalog
        .entries()
        .filter(|p| {
            let label = p.display_name.to_ascii_lowercase();
            parts
                .iter()
                .all(|term| p.price_key.contains(term) || label.contains(term))
        })
        .collect();
    entries.sort_by_cached_key(|p| {
        let key = &p.price_key;
        let leaf = key.rsplit('/').next().unwrap_or(key);
        let canonical = catalog.canonical(leaf) == Some(key.as_str());
        (
            leaf != name && *key != q,
            !canonical,
            key.len(),
            key.as_str(),
        )
    });
    Ok(Json(
        json!({"entries":entries.into_iter().take(input.limit.unwrap_or(20).clamp(1,100)).map(entry).collect::<Vec<_>>()}),
    ))
}

#[derive(Default)]
struct Group {
    provider: Option<String>,
    family: Option<String>,
    fetched: Option<i64>,
    stale: bool,
    models: BTreeMap<String, (Option<String>, i64)>,
}
type Groups = BTreeMap<String, Group>;
fn gather(c: &Connection, catalog: &PricingCatalog, at: i64) -> Result<(Groups, quota::Inputs)> {
    let mut groups = Groups::new();
    let inputs = quota::Inputs::read(c)?;
    for (model, keys) in &inputs.models {
        for key in keys {
            groups
                .entry(key.clone())
                .or_default()
                .models
                .entry(model.clone())
                .or_default();
        }
    }
    for (s, m) in catalog.choices() {
        groups
            .entry(s.into())
            .or_default()
            .models
            .entry(m.into())
            .or_default();
    }
    for (s, m, count) in usage::recent(c, at)? {
        groups.entry(s).or_default().models.entry(m).or_default().1 = count;
    }
    let mut stmt = c.prepare(
        "SELECT supplier,model,display_name,family_id,provider_type,fetched_ms,stale
        FROM supplier_models ORDER BY fetched_ms,installation_id",
    )?;
    for row in stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
        ))
    })? {
        let (s, m, name, family, provider, ms, stale) = row?;
        let group = groups.entry(s).or_default();
        group.provider = provider;
        group.family = Some(family);
        group.fetched = ms;
        group.stale = stale;
        if !m.is_empty() {
            let model = group.models.entry(m).or_default();
            if name.is_some() {
                model.0 = name;
            }
        }
    }
    Ok((groups, inputs))
}

#[cfg(test)]
pub(crate) fn ingest_for_test(
    c: &Connection,
    installation: &str,
    body: Value,
    at: i64,
) -> BTreeMap<String, Vec<String>> {
    let rows = client::parse(body.to_string().as_bytes()).unwrap();
    client::replace(c, installation, &serde_json::to_string(&rows).unwrap()).unwrap();
    gather(c, &PricingCatalog::default(), at)
        .unwrap()
        .0
        .into_iter()
        .map(|(id, group)| (id, group.models.into_keys().collect()))
        .collect()
}

fn suggestion<'a>(catalog: &'a PricingCatalog, name: &str) -> Option<&'a ModelPrice> {
    // Only a hint. A suffix must never silently start costing money.
    let stem = name
        .split_once('@')
        .map(|(s, _)| s)
        .or_else(|| name.rsplit_once('-').map(|(s, _)| s))?;
    catalog.canonical(stem).and_then(|key| catalog.derived(key))
}
fn row(
    catalog: &PricingCatalog,
    s: &str,
    m: &str,
    meta: (Option<String>, i64),
    conflict: bool,
    at: i64,
) -> Value {
    let price = catalog.supplier_price(s, m, at);
    let choice = catalog.choice(s, m, at);
    let (status, key) = match choice {
        Some(choice) if choice.anchor.is_some() => ("anchored", choice.anchor.as_deref()),
        Some(_) => ("manual", None),
        None => match price {
            Some(p) => ("auto", Some(p.price_key.as_str())),
            None => ("unpriced", None),
        },
    };
    json!({"model":m,"displayName":meta.0,"status":status,"priceKey":key,
        "ratesMicrosPer1m":price.and_then(rates),"settingRevision":choice.map(|v|v.revision),
        "anchorMissing":status=="anchored" && key.and_then(|k|catalog.derived(k)).is_none(),
        "quotaConflict":conflict,"requests7d":meta.1,
        "suggestion":if price.is_none(){suggestion(catalog,m).map(entry)}else{None}})
}

async fn view(state: &ServerState, one: Option<(String, String)>) -> Answer {
    let at = Utc::now().timestamp();
    let (catalog, mut groups, inputs) = {
        let c = state.store.conn.lock().await;
        let catalog = state.store.pricing_catalog();
        let (groups, inputs) = gather(&c, &catalog, at)?;
        (catalog, groups, inputs)
    };
    tokio::task::spawn_blocking(move || {
        let conflicts = inputs.derive(&catalog, at, &BTreeMap::new()).conflicts;
        if let Some((s, m)) = one {
            let meta = groups
                .get_mut(&s)
                .and_then(|g| g.models.remove(&m))
                .unwrap_or_default();
            return Json(row(
                &catalog,
                &s,
                &m,
                meta,
                conflicts.contains(&(s.clone(), m.clone())),
                at,
            ));
        }
        let suppliers: Vec<_> = groups
            .into_iter()
            .map(|(s, group)| {
                let family = group
                    .family
                    .as_deref()
                    .or_else(|| families().get(&s).map(|f| f.family_id.as_str()));
                let models: Vec<_> = group
                    .models
                    .into_iter()
                    .map(|(m, meta)| {
                        row(
                            &catalog,
                            &s,
                            &m,
                            meta,
                            conflicts.contains(&(s.clone(), m.clone())),
                            at,
                        )
                    })
                    .collect();
                json!({"supplier":s,"providerType":group.provider,"familyId":family,
                "listFetchedAtMs":group.fetched,"listStale":group.stale,"models":models})
            })
            .collect();
        Json(json!({"revision":catalog.revision(),"suppliers":suppliers}))
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))
}
pub(crate) async fn list(State(state): State<ServerState>, headers: HeaderMap) -> Answer {
    require_admin_session(&state, &headers).await?;
    view(&state, None).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    supplier: String,
    model: String,
    expected_revision: Option<i64>,
    kind: Option<String>,
    price_key: Option<String>,
    rates: Option<AdminModelPriceRatesRequest>,
}
pub(crate) async fn write(
    State(state): State<ServerState>,
    headers: HeaderMap,
    method: axum::http::Method,
    Json(input): Json<Request>,
) -> Answer {
    let session = require_admin_session(&state, &headers).await?;
    let invalid = || AppError::BadRequest("invalid supplier model price".into());
    let s = input.supplier;
    if !valid_supplier(&s) {
        return Err(invalid());
    }
    let m = model_key(&input.model).ok_or_else(invalid)?;
    let edit = match (method, input.kind.as_deref(), input.price_key, input.rates) {
        (axum::http::Method::PUT, Some("manual"), None, Some(r)) => {
            Edit::Manual(parse_model_price_rates(&r)?)
        }
        (axum::http::Method::PUT, Some("anchor"), Some(k), None) => Edit::Anchor(k),
        (axum::http::Method::DELETE, None, None, None) if input.expected_revision.is_some() => {
            Edit::Restore
        }
        _ => return Err(invalid()),
    };
    {
        let conn = state.store.conn.lock().await;
        let catalog = supplier::edit(
            &conn,
            &s,
            &m,
            input.expected_revision,
            edit,
            &session.email,
            Utc::now().timestamp_millis(),
        )?;
        state.store.install_catalog(&catalog);
    }
    state.store.publish_price_edit().await;
    let _=state.store.record_admin_audit(Some(&session.email),"supplier_model_price.edit",
        Some(&json!({"supplier":s,"model":m,"kind":input.kind,"expectedRevision":input.expected_revision})),None).await;
    view(&state, Some((s, m))).await
}
