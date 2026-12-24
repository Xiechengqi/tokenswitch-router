//! Read-only projections. Count independent pools, not cards or model rows.
//! No enrollment, finance identity creation, paid probe or upstream fetch.
use super::*;
use crate::{ServerState, market_finance_auth as auth};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::token_market) struct Filter {
    status: Option<String>,
    q: Option<String>,
    verified: Option<bool>,
    sort: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    summary: Option<bool>,
}
#[derive(Default)]
struct Group {
    rows: Vec<Value>,
    sellers: BTreeSet<String>,
    pools: BTreeSet<String>,
    ready: BTreeSet<String>,
    oldest: u128,
}

fn options(
    store: &AppStore,
    i: &str,
    s: &Share,
    products: &[Product],
    source: &Source,
    ts: i64,
) -> (BTreeMap<String, &'static str>, Option<i64>, bool) {
    let mut entries = BTreeMap::new();
    let mut at = None;
    let mut more = false;
    if let Some(p) = provider(s) {
        match &p.model_policy {
            Some(Policy::Single { upstream_model }) => {
                entries.insert(upstream_model.clone(), "fixed");
            }
            Some(Policy::Passthrough { request_filter }) => {
                if let Some((models, time, limited)) =
                    store
                        .catalogs
                        .market_models(&s.share_id, i, s.config_revision, &p.id)
                {
                    at = Some(time * 1000);
                    more = limited;
                    for model in models {
                        entries.insert(model, "catalog");
                    }
                } else if let Some(f) = request_filter
                    && f.mode == crate::request_model_filter::FilterMode::Allowlist
                {
                    for model in &f.models {
                        entries.insert(model.clone(), "configured");
                    }
                }
                for product in products {
                    if source
                        .route(&product.model, ts)
                        .is_some_and(|supplier| product.sources.contains_key(supplier))
                    {
                        match store.catalogs.market_support(
                            &s.share_id,
                            i,
                            s.config_revision,
                            &p.id,
                            &product.model,
                        ) {
                            Some((true, _)) => {
                                entries.insert(product.model.clone(), "catalog");
                            }
                            Some((false, _)) => {
                                entries.insert(product.model.clone(), "denied");
                            }
                            None => {
                                entries
                                    .entry(product.model.clone())
                                    .or_insert("unconfirmed");
                            }
                        }
                    }
                }
            }
            None => (),
        }
    }
    entries.retain(|model, _| {
        crate::share_value_pricing::valid_model_key(model) && allowed(s, model, store)
    });
    if entries.is_empty() {
        entries.insert(
            String::new(),
            if at.is_some() { "empty" } else { "unknown" },
        );
    }
    (entries, at, more)
}
fn inspect(
    c: &Connection,
    state: &ServerState,
    net: &Snapshot,
    ts: i64,
    f: Filter,
    one: Option<&str>,
) -> Result<Value> {
    let store = &state.store;
    let market = store.market_email.as_str();
    let products = supply::products(c)?;
    let index: BTreeMap<_, _> = products.iter().map(|p| (p.model.as_str(), p)).collect();
    let revision: i64 = c.query_row(
        "SELECT revision FROM token_market_settings WHERE id=1",
        [],
        |r| r.get(0),
    )?;
    let mut items = crate::store::select_shares(c, None, None, one)?;
    items.retain(|(_, s)| grant(s, market).is_some());
    let mut groups = BTreeMap::<(String, String, String), Group>::new();
    let mut counts = BTreeMap::<&str, usize>::new();
    let q = f.q.as_deref().unwrap_or_default().trim().to_lowercase();
    let mut limited = false;
    let mut total = 0;
    let mut details = Value::Null;
    let mut selected = 0;
    let mut cached_sellers = HashMap::new();
    let mut status_by_model = HashMap::<String, HashMap<String, String>>::new();
    for (install, s) in &items {
        let g = grant(s, market).ok_or_else(changed)?;
        let owner = s.owner_email.as_deref().unwrap_or("");
        if authority::state(c, install, &s.share_id, owner, market)?.is_some() {
            continue;
        }
        total += 1;
        let source = net.source(c, install, s, market)?;
        let (entries, evidence_ms, more) = options(store, install, s, &products, &source, ts);
        limited |= more;
        let issue = issue(s, market, ts)
            .or_else(|| source.standard.is_none().then(|| source.waiting(s, ts)));
        let mut matched = 0;
        let mut pending = 0;
        let mut rows = Vec::new();
        for (model, evidence) in entries {
            let supplier = source
                .route(&model, ts)
                .or(source.standard)
                .unwrap_or("unknown");
            let product = index.get(model.as_str()).copied();
            let published = product.is_some_and(|p| p.sources.contains_key(supplier));
            let verified = source.route(&model, ts) == Some(VERIFIED);
            let accepted = published && (supplier != VERIFIED || verified);
            let (status, reason) = if let Some(r) = issue {
                ("action", r)
            } else if model.is_empty() {
                ("action", "catalog_unknown")
            } else if evidence == "denied" {
                ("action", "not_in_catalog")
            } else if accepted {
                if !product.is_some_and(|p| p.enabled) {
                    ("accepted", "product_paused")
                } else if product.is_some_and(|p| supply::terms(c, store, p, ts).is_err()) {
                    ("pending", "price_missing")
                } else {
                    ("accepted", "accepted")
                }
            } else if evidence == "configured" {
                ("action", "catalog_unknown")
            } else if supplier == VERIFIED {
                ("pending", source.waiting(s, ts))
            } else if product.is_none() {
                ("pending", "model_missing")
            } else {
                ("pending", "supplier_missing")
            };
            if status == "pending" {
                pending += 1
            } else if status == "accepted" {
                matched += 1
            }
            rows.push((
                model,
                supplier,
                status,
                reason,
                evidence,
                status == "accepted",
            ));
        }
        let primary = if matched > 0 {
            "accepted"
        } else if pending > 0 {
            "pending"
        } else {
            "action"
        };
        *counts.entry(primary).or_default() += 1;
        if primary == "accepted" && pending > 0 {
            *counts.entry("expand").or_default() += 1
        }
        if f.summary == Some(true) {
            continue;
        }
        let status = f.status.as_deref().unwrap_or("pending");
        if one.is_none()
            && status != "all"
            && primary != status
            && !(status == "expand" && primary == "accepted" && pending > 0)
        {
            continue;
        }
        if !cached_sellers.contains_key(owner) {
            let user: Option<String> = c
                .query_row(
                    "SELECT id FROM users WHERE email_normalized=?1",
                    params![owner],
                    |r| r.get(0),
                )
                .optional()?;
            cached_sellers.insert(owner, user);
        }
        let seller = &cached_sellers[owner];
        let mut visible = false;
        let mut models = Vec::new();
        for (model, supplier, kind, reason, evidence, accepted) in rows {
            let mut live = reason.to_owned();
            if one.is_none() {
                if status != "all" && kind != status && !(status == "expand" && kind == "pending") {
                    continue;
                }
                if f.verified == Some(true) && supplier != VERIFIED {
                    continue;
                }
                if !q.is_empty()
                    && ![
                        supplier,
                        &model,
                        &s.share_name,
                        &s.subdomain,
                        &s.share_id,
                        s.market_source.as_ref().map_or("", |v| v.profile.as_str()),
                    ]
                    .iter()
                    .any(|v| v.to_lowercase().contains(&q))
                {
                    continue;
                }
            }
            visible = true;
            let mut ready = false;
            if kind == "accepted" && reason == "accepted" {
                // Pool load must be computed against all candidates for a
                // model. Reuse the batch across every group in this response.
                if !status_by_model.contains_key(&model) {
                    let out = supply::evaluate(
                        c,
                        store,
                        net,
                        &items,
                        index[model.as_str()],
                        ts,
                        supply::View::Manage,
                    )?;
                    let statuses = out
                        .rows
                        .iter()
                        .filter_map(|row| {
                            Some((
                                row["shareId"].as_str()?.to_owned(),
                                row["reason"].as_str()?.to_owned(),
                            ))
                        })
                        .collect();
                    status_by_model.insert(model.clone(), statuses);
                }
                if let Some(status) = status_by_model[&model].get(&s.share_id) {
                    live = status.clone();
                    ready = live == "ready";
                }
            }
            let model_info = json!({"model":model,"supplier":supplier,"state":kind,"reason":live,"evidence":evidence,"accepted":accepted});
            if one.is_some() {
                models.push(model_info);
                continue;
            }
            let group = groups
                .entry((supplier.into(), model, kind.into()))
                .or_default();
            if let Some(id) = seller {
                group.sellers.insert(id.clone());
            }
            if !s.capacity_pool_id.is_empty() {
                group.pools.insert(s.capacity_pool_id.clone());
            }
            if ready {
                group.ready.insert(s.capacity_pool_id.clone());
            }
            if group.oldest == 0 || g.created_at_ms > 0 && g.created_at_ms < group.oldest {
                group.oldest = g.created_at_ms
            }
            group.rows.push(json!({"shareId":s.share_id,"name":s.share_name,"subdomain":s.subdomain,"seller":seller,
            "reason":live,"authorizedMs":g.created_at_ms,"expiresMs":g.policy.expires_at,"evidence":evidence,"evidenceMs":evidence_ms,
            "profile":s.market_source.as_ref().map(|x|&x.profile),"matched":matched,"expand":pending,"verification":source.badge(ts),
            "version":source.review.id,"verificationState":source.review.status(ts)}));
        }
        if visible {
            selected += 1
        }
        if one.is_some() {
            let history=c.prepare("SELECT id,created_ms,expires_ms,retired_ms,reason,private_note,models,actor,explanation FROM token_market_verifications WHERE share_id=?1 ORDER BY id DESC LIMIT 20")?
                .query_map(params![s.share_id],|r|Ok(json!({"version":r.get::<_,i64>(0)?,"createdMs":r.get::<_,i64>(1)?,"expiresMs":r.get::<_,i64>(2)?,
                "retiredMs":r.get::<_,Option<i64>>(3)?,"reason":r.get::<_,Option<String>>(4)?,"notes":serde_json::from_str::<Value>(&r.get::<_,String>(5)?).ok(),
                "models":serde_json::from_str::<Value>(&r.get::<_,String>(6)?).ok(),"actor":r.get::<_,String>(7)?,"explanation":r.get::<_,String>(8)?})))?.collect::<crate::db::Result<Vec<_>>>()?;
            details = json!({"shareId":s.share_id,"name":s.share_name,"subdomain":s.subdomain,"seller":seller,"identity":source.key,
                "profile":s.market_source.as_ref().map(|x|&x.profile),"driver":s.market_source.as_ref().map(|x|&x.driver),
                "models":models,"passthrough":provider(s).is_some_and(|p|matches!(p.model_policy,Some(Policy::Passthrough{..}))),
                "evidenceMs":evidence_ms,"limited":more,"issue":issue,"authorizedMs":g.created_at_ms,"expiresMs":g.policy.expires_at,
                "history":history,"version":source.review.id,"verification":source.badge(ts),"verificationState":source.review.status(ts),
                "revision":revision,"serverNowMs":ts,"healthy":net.healthy(c,s,DateTime::from_timestamp_millis(ts).ok_or_else(inactive)?)?});
        }
    }
    if one.is_some() {
        return if details.is_null() {
            Err(AppError::NotFound("authorized Share not found".into()))
        } else {
            Ok(details)
        };
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(_, g)| {
        if f.sort.as_deref() == Some("oldest") {
            (0, 0, if g.oldest == 0 { u128::MAX } else { g.oldest })
        } else {
            (
                usize::MAX - g.pools.len(),
                usize::MAX - g.ready.len(),
                g.oldest,
            )
        }
    });
    let n = groups.len();
    let chunk = f.limit.unwrap_or(20).clamp(1, 50);
    let fields=groups.into_iter().skip(f.offset.unwrap_or(0)).take(chunk).map(|((supplier,model,state),g)|json!({
        "model":model,"supplier":supplier,"state":state,"count":g.rows.len(),"pools":g.pools.len(),"sellers":g.sellers.len(),"ready":g.ready.len(),"shares":g.rows
    })).collect::<Vec<_>>();
    Ok(
        json!({"revision":revision,"serverNowMs":ts,"counts":counts,"total":total,"selected":selected,"limited":limited,"groups":fields,"groupCount":n}),
    )
}
async fn response(
    s: ServerState,
    h: HeaderMap,
    f: Filter,
    id: Option<String>,
) -> Result<Json<Value>> {
    let u = control::reader(&s, &h, true).await?;
    let net = Snapshot::new(&s).await;
    let c = s.store.conn.lock().await;
    let ts = now();
    auth::require_live_session_tx(&c, &u, &time(ts)?)?;
    Ok(Json(inspect(&c, &s, &net, ts, f, id.as_deref())?))
}
pub(in crate::token_market) async fn list(
    State(s): State<ServerState>,
    h: HeaderMap,
    Query(f): Query<Filter>,
) -> Result<Json<Value>> {
    response(s, h, f, None).await
}
pub(in crate::token_market) async fn detail(
    State(s): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    response(s, h, Filter::default(), Some(id)).await
}

pub(in crate::token_market) fn impact(
    items: &[(String, Share)],
    before: &supply::Projection,
    after: &supply::Projection,
) -> Value {
    fn matched(p: &supply::Projection) -> BTreeSet<&str> {
        p.rows
            .iter()
            .filter(|r| r["matched"] == true)
            .filter_map(|r| r["shareId"].as_str())
            .collect()
    }
    let existing = matched(before);
    let proposed = matched(after);
    let mut owners = BTreeSet::new();
    let mut previous = BTreeSet::new();
    let mut pools = BTreeSet::new();
    for (_, s) in items {
        let id = s.share_id.as_str();
        if existing.contains(id) {
            if !s.capacity_pool_id.is_empty() {
                previous.insert(&s.capacity_pool_id);
            }
        } else if proposed.contains(id) {
            if let Some(o) = &s.owner_email {
                owners.insert(o);
            }
            if !s.capacity_pool_id.is_empty() {
                pools.insert(&s.capacity_pool_id);
            }
        }
    }
    json!({"added":proposed.difference(&existing).count(),"lost":existing.difference(&proposed).count(),
        "sellers":owners.len(),"pools":pools.difference(&previous).count(),
        "beforeReady":before.pools,"afterReady":after.pools})
}

pub(in crate::token_market) async fn refresh(
    State(s): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let actor = auth::write_owner_session(&s, &h).await?;
    let market = &s.store.market_email;
    let (installation, revision) = {
        let c = s.store.conn.lock().await;
        auth::require_live_session_tx(&c, &actor, &time(now())?)?;
        let items = crate::store::matching_share(&c, &id, market)?;
        let (i, share) = items.first().ok_or_else(changed)?;
        if identity(i, share, market).is_none()
            || authority::state(
                &c,
                i,
                &id,
                share.owner_email.as_deref().unwrap_or(""),
                market,
            )?
            .is_some()
            || !provider(share)
                .is_some_and(|v| matches!(v.model_policy, Some(Policy::Passthrough { .. })))
        {
            return Err(changed());
        }
        (i.clone(), share.config_revision)
    };
    let updated = s
        .store
        .refresh_market_catalog(&s.config, &id, &installation, revision)
        .await
        .ok_or_else(inactive)?;
    Ok(Json(json!({"updatedMs":updated})))
}
