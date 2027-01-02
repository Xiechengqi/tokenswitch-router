//! Browser/control plane. The paid host is intercepted before this router.
use super::*;
use crate::{
    ServerState, market_finance_auth as auth,
    models::{
        AuthSession, ShareSettingsPatch, ShareSettingsUpdateRequest, ShareUserGrantEdit,
        ShareUserPolicy,
    },
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, Path, Query, State},
    http::HeaderMap,
    response::Response,
    routing::{get, post, put},
};
use chrono::Datelike;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
};
use supply::{Product, Snapshot};

const CATALOG_TTL: std::time::Duration = std::time::Duration::from_secs(3);

pub(crate) fn router() -> Router<ServerState> {
    Router::new()
        .merge(Token.routes())
        .route("/v1/token-market/models", get(models))
        .route("/v1/token-market/me/supply", get(supply_rows))
        .route(
            "/v1/token-market/me/supply/:share/schedule",
            put(schedule::update),
        )
        .route(
            "/v1/token-market/me/supply/:share/schedule/preview",
            post(schedule::preview),
        )
        .route(
            "/v1/token-market/me/supply/:share",
            put(enroll).delete(leave),
        )
        .route(
            "/v1/token-market/me/supply/:share/review",
            post(source_requests::ask).delete(source_requests::withdraw),
        )
        .route(
            "/v1/token-market/me/keys",
            get(keys::list).post(keys::create),
        )
        .route(
            "/v1/token-market/me/keys/:key",
            put(keys::update).delete(keys::revoke),
        )
        .route("/v1/token-market/me/keys/:key/rotate", post(keys::rotate))
        .route("/v1/token-market/me/keys/:key/reveal", get(keys::reveal))
        .route(
            "/v1/token-market/me/routing",
            get(routing::own).put(routing::arrange_own),
        )
        .route("/v1/token-market/me/spend", get(spend::me))
        .route("/v1/token-market/me/plan-advice", get(spend::plan_advice))
        .route("/v1/token-market/me/usage-mix", get(estimates::mine))
        .route("/v1/token-market/me/try", post(experience))
        .route("/v1/token-market/me/intents/:action", post(intent))
        .route("/v1/token-market/me/orders", get(orders))
        .route(
            "/v1/token-market/me/avoided-sellers",
            get(avoid::list).post(avoid::add),
        )
        .route(
            "/v1/token-market/me/avoided-sellers/:id",
            axum::routing::delete(avoid::remove),
        )
        .route(
            "/v1/token-market/me/conversations",
            get(buyer_conversations),
        )
        .route("/v1/token-market/me/orders/:id/cancel", post(cancel))
        .route("/v1/token-market/me/orders/:id/dispute", post(dispute))
        .route("/v1/token-market/me/earnings", get(earnings))
        .route("/v1/admin/token-market/verifications", get(admission::list))
        .route(
            "/v1/admin/token-market/verifications/:id",
            get(admission::lookup),
        )
        .route(
            "/v1/admin/token-market/verifications/requests/:id/decline",
            post(source_requests::decline),
        )
        .route("/v1/admin/token-market/verifications/revoke", post(revoke))
        .route("/v1/admin/token-market/settings", get(settings).put(update))
        .route("/v1/admin/token-market/settings/trials", put(toggle_trials))
        .route("/v1/admin/token-market/suggestions", get(suggest::list))
        .route("/v1/admin/token-market/preview", post(preview))
        .route("/v1/admin/token-market/orders", get(history))
        .route("/v1/admin/token-market/scheduling", get(scheduling))
        .route(
            "/v1/admin/token-market/routing",
            get(routing::all).put(routing::arrange),
        )
        .route("/v1/admin/token-market/routes", get(panel::list))
        .route(
            "/v1/admin/token-market/routes/overview",
            get(panel::overview),
        )
        .route(
            "/v1/admin/token-market/routes/affinity",
            get(panel::affinity),
        )
        .route("/v1/admin/token-market/routes/:id", get(panel::detail))
        .route("/v1/admin/token-market/actions", post(action))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                keep_open::no_store(&mut response);
                response
            },
        ))
}
pub(super) async fn reader(state: &ServerState, h: &HeaderMap, admin: bool) -> Result<AuthSession> {
    let s = crate::api::resolve_router_session(state, h)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))?;
    if admin && !crate::api::is_finance_owner(&state.config, &s.email) {
        return Err(AppError::Forbidden("Router owner required".into()));
    }
    state.store.check_non_market_email(&s.email)?;
    Ok(s)
}
pub(super) fn list(
    c: &Connection,
    sql: &str,
    values: impl crate::db::Params,
) -> Result<Vec<Value>> {
    let mut stmt = c.prepare(sql)?;
    let rows = stmt
        .query_map(values, |r| r.get::<_, String>(0))?
        .collect::<crate::db::Result<Vec<_>>>()?;
    rows.into_iter().map(|s| decode(&s)).collect()
}
fn policy(c: &Connection, state: &ServerState, network: &Snapshot, ts: i64) -> Result<Value> {
    let (enabled, revision): (bool, i64) = c.query_row(
        "SELECT enabled,revision FROM token_market_settings",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let commission = crate::market_commission::terms_at_tx(c, &time(ts)?)?;
    Ok(
        json!({"enabled":enabled,"open":network.open(c,&state.store)?,"revision":revision,
        "commissionBps":commission.rate_bps,"email":state.store.market_email.as_str(),
        "baseUrl":state.config.tunnel_url("token"),"stopLimitUnits":evidence::STOP_LIMIT,"minimumUnits":billing::MINIMUM}),
    )
}

/// Anonymous and expensive, so visitors share one projection. Holding the
/// slot while it is rebuilt also makes concurrent misses wait for one read.
pub(crate) async fn models(State(state): State<ServerState>) -> Result<Json<Value>> {
    Ok(Json(cached_catalog(&state).await?))
}

/// The public catalog projection, shared by the endpoint and by background
/// matching so both use exactly the same availability rules and cache.
pub(crate) async fn cached_catalog(state: &ServerState) -> Result<Value> {
    let mut cached = state.store.token_market_catalog.lock().await;
    if let Some((at, until, value)) = cached.as_ref()
        && now() < *until
        && at.elapsed() < CATALOG_TTL
    {
        return Ok(value.clone());
    }
    let (value, until) = catalog(state).await?;
    *cached = Some((std::time::Instant::now(), until, value.clone()));
    Ok(value)
}

async fn catalog(state: &ServerState) -> Result<(Value, i64)> {
    let network = Snapshot::new(state).await;
    let page = state.clone();
    state
        .store
        .read(move |c| catalog_tx(c, &page, network))
        .await
}

fn catalog_tx(c: &Connection, state: &ServerState, network: Snapshot) -> Result<(Value, i64)> {
    let ts = now();
    let mut data = policy(c, state, &network, ts)?;
    let items = crate::store::matching_shares(c, None, Some(&state.store.market_email))?;
    supply::prepare(c, &items)?;
    let mut rows = Vec::new();
    let products = supply::products(c)?;
    let burns = usage_check::Burns::read(c, "token")?;
    let (_, official) = official_prices::read(c, &products, ts, None)?;
    let trials = trial::enabled(c)?;
    let mut trial_sellers = BTreeMap::new();
    // Pin one sample generation across all suppliers for this response.
    let estimates = state
        .store
        .token_market_estimates
        .read()
        .unwrap_or_else(|e| e.into_inner());
    let speeds = state
        .store
        .token_market_speed
        .read()
        .unwrap_or_else(|e| e.into_inner());
    // One row for each supplier of a model, because each has its own price.
    let endpoints = products
        .iter()
        .filter(|p| p.enabled)
        .flat_map(|p| p.endpoints())
        .collect::<Vec<_>>();
    let keys: Vec<_> = endpoints
        .iter()
        .map(|(supplier, p)| endpoint_key(&p.model, supplier, p.api))
        .collect();
    c.page_keys(crate::db::By::Endpoint, keys.iter().map(String::as_str));
    let comparisons: Vec<_> = endpoints
        .iter()
        .map(|(supplier, p)| json!([supplier, p.model, null]).to_string())
        .collect();
    c.page_keys(
        crate::db::By::Comparison,
        comparisons.iter().map(String::as_str),
    );
    for (supplier, p) in endpoints {
        let view = supply::evaluate(
            c,
            &state.store,
            &network,
            &items,
            &p,
            ts,
            supply::View::Catalog,
        )?;
        let terms = supply::terms(c, &state.store, &p, ts).ok();
        let change = official_prices::for_source(&official, &p.model, supplier);
        let (n,ok):(i64,i64)=c.batch_row(crate::db::By::Endpoint,
           "SELECT count(*),coalesce(sum(o.status='success'),0),k.value FROM json_each(?1) k
            JOIN token_market_orders o ON o.model=k.value->>0 AND o.supplier=k.value->>1 AND o.api=k.value->>2
            WHERE o.started_ms>=?2 AND o.status IN ('success','failed','interrupted')
              AND o.reason NOT IN ('invalid_request','content_refusal','content_filtered','other_cancellation','downstream_closed','downstream_stalled')
            GROUP BY k.value",params![endpoint_key(&p.model,supplier,p.api),ts-86400000],
            |r|Ok((r.get(0)?,r.get(1)?))).optional()?.unwrap_or_default();
        let windows = hours(c, &p.model, supplier, p.api, ts)?;
        let Hour {
            samples,
            ready,
            busy,
        } = windows
            .iter()
            .flatten()
            .fold(Hour::default(), |sum, h| Hour {
                ready: sum.ready + h.ready,
                busy: sum.busy + h.busy,
                samples: sum.samples + h.samples,
            });
        let up = ready + busy;
        // Keep the original supply-online ratio for older readers.
        let online: Vec<_> = windows
            .iter()
            .map(|h| {
                h.as_ref()
                    .map(|x| (x.ready + x.busy) as f64 / x.samples as f64)
            })
            .collect();
        let mixes = terms
            .as_ref()
            .map(|terms| estimates.get(&p.model, terms, ts))
            .unwrap_or_default();
        let search = view.offers.iter().find_map(|o| o.search);
        let mut trial_available = false;
        if trials {
            for (i, _) in &view.open {
                let o = &view.offers[*i];
                if !o.allow_trial {
                    continue;
                }
                if let std::collections::btree_map::Entry::Vacant(e) =
                    trial_sellers.entry(o.seller.clone())
                {
                    e.insert(trial::can_give(c, &o.seller, ts, None)?);
                }
                if trial_sellers[&o.seller] {
                    trial_available = true;
                    break;
                }
            }
        }
        let mut capabilities = crate::store::catalog::Capabilities::default();
        for (i, _) in &view.open {
            let o = &view.offers[*i];
            let b = &o.binding;
            if o.quote.is_some()
                && let Some(facts) =
                    state
                        .store
                        .catalogs
                        .facts(&o.share, &b.installation, &b.provider, &b.app)
                && let Some(model) = facts.models.get(&p.model)
            {
                capabilities.merge(model);
            }
        }
        rows.push(json!({"capabilities":capabilities,"trialAvailable":trial_available,"officialChange":change,"searchPicos":search.map(|n|n.to_string()),"quote":terms.as_ref().map(|t|inference::quote(t,&p.model,supplier,p.api)).transpose()?,"model":p.model,"hours":online,"windows":windows,"readyMinutes":ready,"supplier":supplier,"coefficientPpm":p.coefficient(supplier),"sources":[supplier],"price":terms.map(|t|t.price),"estimateMixes":mixes,"available":view.pools,"busy":view.busy,
            "usageComparison":usage_check::public(c,"token",supplier,Some(&p.model),None)?,
            "burnMilli":view.burn(&burns,supplier,&p.model),
            "speed":speeds.public(&p.model,supplier,p.api,ts),
            "requests":n,"successes":ok,"sampleMinutes":samples,"availableMinutes":up,"busyMinutes":busy,
            "protocol":p.api,"api":p.api,"stream":true,"textOnly":true,"tools":if search.is_some() {"web_search"}else{"local"}}));
    }
    data["models"] = json!(rows);
    Ok((data, network.next_transition()))
}

#[derive(Serialize, Clone, Default)]
struct Hour {
    samples: i64,
    ready: i64,
    busy: i64,
}
fn endpoint_key(model: &str, supplier: &str, api: Api) -> String {
    json!([model, supplier, api.id()]).to_string()
}

/// Missing samples never count as a successful or a failed minute.
fn hours(
    c: &Connection,
    model: &str,
    supplier: &str,
    api: Api,
    ts: i64,
) -> Result<Vec<Option<Hour>>> {
    let first = ts / 60000 - 1439;
    let mut all = vec![None; 24];
    for (hour, window) in c.batch_rows(
        crate::db::By::Endpoint,
        "SELECT (a.minute-?2)/60,count(*),sum(a.pools>0),sum(a.pools=0 AND a.busy>0),k.value
         FROM json_each(?1) k JOIN token_market_availability a ON a.model=k.value->>0
           AND a.supplier=k.value->>1 AND a.api=k.value->>2
         WHERE a.minute BETWEEN ?2 AND ?2+1439 GROUP BY k.value,1",
        params![endpoint_key(model, supplier, api), first],
        |r| {
            Ok((
                r.get::<_, usize>(0)?,
                Hour {
                    samples: r.get(1)?,
                    ready: r.get(2)?,
                    busy: r.get(3)?,
                },
            ))
        },
    )? {
        all[hour] = Some(window);
    }
    Ok(all)
}

// This is a separate, on-demand read. Order pages, polling and risk
// checks should never compute percentiles over the entire trading day.
async fn scheduling(State(state): State<ServerState>, h: HeaderMap) -> Result<Json<Value>> {
    reader(&state, &h, true).await?;
    let c = state.store.conn.lock().await;
    Ok(Json(scheduling_summary(&c, now())?))
}

pub(super) fn scheduling_summary(c: &Connection, ts: i64) -> Result<Value> {
    let from = ts - 86_400_000;
    let row:String=c.query_row("WITH attempts AS (
          SELECT a.id,a.order_id,a.position,a.result,a.effect,a.output_ms,a.started_ms,a.seller,a.pool,
            a.model,coalesce(a.binding->'admission'->>'supplier',a.binding->>'providerType') AS source,a.decision_json,o.status,o.attempt_id,o.trial_value_units
            FROM token_market_attempts a JOIN token_market_orders o ON o.id=a.order_id
           WHERE a.started_ms>=?1 AND a.decision_json IS NOT NULL
        ), delays AS (SELECT output_ms-started_ms AS ms FROM attempts WHERE output_ms>=started_ms AND effect='success'),
        failures AS (
            SELECT model,source,effect,result,count(*) AS n FROM attempts WHERE effect IS NOT NULL
            AND effect NOT IN ('neutral','success') GROUP BY model,source,effect,result
            ORDER BY n DESC,model,source,effect,result LIMIT 12
        ), waits AS (
            SELECT max(decision_json->>'waitedMs') AS ms FROM attempts
            WHERE decision_json->>'waitedMs'>0 GROUP BY order_id
        ), refusals AS (
            SELECT reason,sum(requests) AS n FROM token_market_refusals WHERE minute>?1/60000 GROUP BY reason
        )
        SELECT json_object('attempts',count(*),
          'orders',count(*) FILTER(WHERE position=1),
          'finished',count(*) FILTER(WHERE position=1 AND status NOT IN ('active','awaiting_usage')),
          'retried',count(*) FILTER(WHERE position=2 AND status NOT IN ('active','awaiting_usage')),
          'successful',count(*) FILTER(WHERE position=1 AND status='success'),
          'sales',count(*) FILTER(WHERE position=1 AND status='success' AND trial_value_units IS NULL),
          'firstSuccess',count(*) FILTER(WHERE position=1 AND status='success' AND attempt_id=id),
          'rescued',count(*) FILTER(WHERE position>1 AND status='success' AND attempt_id=id),
          'higher',count(*) FILTER(WHERE status='success' AND trial_value_units IS NULL AND attempt_id=id AND
            coalesce(decision_json->>'aboveLowest',(decision_json->>'coefficientPpm')>(decision_json->>'lowestPpm'))),
          'sticky',count(*) FILTER(WHERE decision_json->>'sticky'=1),
          'different',count(*) FILTER(WHERE decision_json->>'shadowDiffers'=1),
          'qualityDifferent',count(*) FILTER(WHERE decision_json->>'qualityDiffers'=1),
          'failures',(SELECT json_group_array(json_object('model',model,'supplier',source,'effect',effect,'reason',result,'count',n)) FROM failures),
          'streamErrors',count(*) FILTER(WHERE result IN ('stream_error','incomplete_response','invalid_stream') AND decision_json->>'class' IN ('stream','reasoning')),
          'streams',count(*) FILTER(WHERE decision_json->>'class' IN ('stream','reasoning') AND result IS NOT NULL),
          'topSeller',(SELECT count(*) FROM attempts GROUP BY seller ORDER BY count(*) DESC LIMIT 1),
          'topPool',(SELECT count(*) FROM attempts GROUP BY pool ORDER BY count(*) DESC LIMIT 1),
          'capacityRefusals',count(*) FILTER(WHERE result IN ('account_busy','share_busy','client_busy','grant_busy')),
          'waited',(SELECT count(*) FROM waits),
          'meanWaitMs',(SELECT cast(round(avg(ms)) AS INTEGER) FROM waits),
          'firstOutputP95',(SELECT ms FROM delays ORDER BY ms LIMIT 1 OFFSET (SELECT max(0,(count(*)*95+99)/100-1) FROM delays)),
          'unavailable',(SELECT coalesce(sum(n),0) FROM refusals WHERE reason IN ('model_temporarily_unavailable','market_busy')),
          'busy',coalesce((SELECT n FROM refusals WHERE reason='market_busy'),0),
          'capped',coalesce((SELECT n FROM refusals WHERE reason='token_market_price_limit'),0)
        ) FROM attempts",params![from],|r|r.get(0))?;
    decode(&row)
}

/// A model can be listed through multiple APIs on one Share. Count it once,
/// including models picked up by a listing that follows its supplier.
pub(super) fn busy_today(c: &Connection, rows: &[Value], ts: i64) -> Result<BTreeMap<String, i64>> {
    let counts = c
        .prepare(
            "SELECT model,sum(requests) FROM token_market_refusals
        WHERE reason='market_busy' AND minute BETWEEN ?1 AND ?2 GROUP BY model",
        )?
        .query_map(params![ts / 86_400_000 * 1440, ts / 60_000], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<crate::db::Result<BTreeMap<_, _>>>()?;
    let mut seen = BTreeSet::new();
    let mut totals = BTreeMap::new();
    for row in rows.iter().filter(|r| r["matched"] == true) {
        if let (Some(share), Some(model)) = (row["shareId"].as_str(), row["model"].as_str())
            && let Some(n) = counts.get(model)
            && seen.insert((share, model))
        {
            *totals.entry(share.to_owned()).or_default() += n;
        }
    }
    Ok(totals)
}

fn seller_rows(
    c: &Connection,
    state: &ServerState,
    network: &Snapshot,
    items: &[(String, crate::models::ShareDescriptor)],
    owner: &str,
    ts: i64,
) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    let products = supply::products(c)?;
    for p in products.iter().flat_map(|p| p.variants()) {
        let view = supply::evaluate(
            c,
            &state.store,
            network,
            items,
            &p,
            ts,
            supply::View::Manage,
        )?;
        rows.extend(view.rows.into_iter().filter(|r| {
            r["authorized"] == true
                || r["stopped"] == true
                || (p.enabled && r["policyMatch"] == true)
        }));
    }
    for (installation, s) in items {
        if rows.iter().any(|r| r["shareId"] == s.share_id) {
            continue;
        }
        // Removing the last product or changing the binding must not remove
        // the seller's means to monitor or retry an outstanding withdrawal.
        let email = state.store.market_email.as_str();
        let grant = s.user_grants.get(email);
        let active = admission::grant(s, email);
        let stop = authority::state(c, installation, &s.share_id, owner, email)?;
        let stopped = stop
            .as_ref()
            .is_some_and(|(_, step)| step != "removed" || active.is_some());
        let source = network.source(c, installation, s, email)?;
        if active.is_some() || stopped || !s.free_access {
            let reason = if stopped {
                "stopped"
            } else if supply::rental_blocked(c, installation, s)? {
                "rental"
            } else {
                admission::issue(s, email, ts).unwrap_or_else(|| source.mismatch(s, &products, ts))
            };
            rows.push(json!({"shareId":s.share_id,"name":s.share_name,"subdomain":s.subdomain,"authorized":active.is_some(),
                "stopped":stopped,"controlRevision":stop.as_ref().map(|s|s.0),
                "syncState":stop.as_ref().map(|s|if s.1=="removed" && active.is_some(){"changed"}else{s.1.as_str()}),
                "defaultExpiresAt":supply::date(&s.expires_at).unwrap_or(i64::MAX).min(ts+86_400_000),
                "verification":source.badge(ts),
                "reason":reason,"needsConsent":active.is_some_and(|g|g.role=="token_market_paused"),
                "policy":active.map(|g|&g.policy),"configRevision":s.config_revision,"grantRevision":grant.map_or(0,|g|g.revision)}));
        }
    }
    // Prefer real matches. When every product is unrelated, show just
    // the Share and its highest-priority status (including stop/sync).
    let matching = rows
        .iter()
        .filter(|r| r["policyMatch"] == true)
        .filter_map(|r| r["shareId"].as_str().map(str::to_owned))
        .collect::<std::collections::HashSet<_>>();
    let mut unmatched = std::collections::HashSet::new();
    rows.retain_mut(|r| {
        if r["policyMatch"] != false {
            return true;
        }
        let id = r["shareId"].as_str().unwrap_or_default().to_owned();
        r["model"] = Value::Null;
        !matching.contains(&id) && unmatched.insert(id)
    });
    for row in &mut rows {
        if row["reason"] == "model_mismatch"
            && let Some((install, s)) = items.iter().find(|(_, s)| row["shareId"] == s.share_id)
        {
            let source = network.source(c, install, s, &state.store.market_email)?;
            row["reason"] = json!(
                admission::issue(s, &state.store.market_email, ts)
                    .unwrap_or_else(|| source.mismatch(s, &products, ts))
            );
            row["verification"] = json!(source.badge(ts));
        }
    }
    Ok(rows)
}

// Only selected models contribute a price. A busy pool is still on sale, and an
// account that is offline or out of quota is `unavailable`: nobody paused it.
fn sale_summary(rows: &[&Value], open: bool) -> Value {
    let price = |r: &&Value| {
        Some((
            r["outputCost"].as_str()?.parse::<i128>().ok()?,
            r["coefficientPpm"].as_i64()?,
        ))
    };
    let live = rows
        .iter()
        .filter(|r| r["matched"] == true && matches!(r["reason"].as_str(), Some("ready" | "busy")))
        .filter_map(price)
        .min();
    let listed = rows
        .iter()
        .any(|r| r["authorized"] == true || r["stopped"] == true || r["reason"] == "syncing");
    let paused = !open
        || rows
            .iter()
            .any(|r| r["stopped"] == true || r["needsConsent"] == true);
    let can_list = open && !listed && rows.iter().any(|r| r["eligible"] == true);
    let reason = if !open {
        Some("paused")
    } else if can_list || live.is_some() {
        None
    } else {
        rows.iter()
            .find(|r| r["selected"] == true)
            .or(rows.first())
            .and_then(|r| r["reason"].as_str())
    };
    let status = match (listed, live) {
        (false, _) => "unlisted",
        (true, Some(_)) if open => "active",
        _ if paused => "paused",
        _ => "unavailable",
    };
    json!({
        "status": status,
        "coefficientPpm": live.or_else(|| rows.iter().filter(|r| r["selected"] == true).filter_map(price).min()).map(|(_, ppm)|ppm),
        "canList": can_list, "blockedReason": reason,
    })
}

pub(crate) async fn installation_sales(
    state: &ServerState,
    installation: &str,
    owner: &str,
) -> Result<BTreeMap<String, Value>> {
    let network = Snapshot::new(state).await;
    let c = state.store.conn.lock().await;
    let items = supply::workspace_shares(&c, Some(owner), Some(installation))?;
    let rows = seller_rows(&c, state, &network, &items, owner, now())?;
    let open = network.open(&c, &state.store)?;
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for row in &rows {
        if let Some(id) = row["shareId"].as_str() {
            groups.entry(id).or_default().push(row);
        }
    }
    Ok(items
        .into_iter()
        .map(|(_, s)| {
            let group = groups.remove(s.share_id.as_str()).unwrap_or_default();
            (s.share_id, sale_summary(&group, open))
        })
        .collect())
}

async fn supply_rows(State(state): State<ServerState>, h: HeaderMap) -> Result<Json<Value>> {
    let user = reader(&state, &h, false).await?;
    let network = Snapshot::new(&state).await;
    {
        let c = state.store.conn.lock().await;
        auth::require_live_session_tx(&c, &user, &time(now())?)?;
    }
    let metrics = state.metrics.clone();
    let (mut page, waiting) = state
        .store
        .clone()
        .read(move |c| supply_page(c, &state, &user, network))
        .await?;
    waiting.annotate(metrics.store(), &mut page).await;
    Ok(Json(page))
}

fn supply_page(
    c: &Connection,
    state: &ServerState,
    user: &AuthSession,
    network: Snapshot,
) -> Result<(Value, suggest::WaitingModels)> {
    let ts = now();
    let items = crate::store::matching_shares(c, Some(&user.email), None)?;
    supply::prepare(c, &items)?;
    let mut rows = seller_rows(c, state, &network, &items, &user.email, ts)?;
    let rentals = crate::online_client_market::rented_shares(c, &user.user_id)?;
    let history = offer_changes::History::recent(c, ts)?;
    let given = trial::given(c, &user.user_id, ts, None)?.0.to_string();
    let mut schedules = serde_json::Map::new();
    let mut pools = std::collections::HashMap::<_, Vec<_>>::new();
    for (_, s) in &items {
        if !s.capacity_pool_id.is_empty()
            && s.user_grants
                .get(state.store.market_email.as_str())
                .is_some_and(|g| g.active && g.role == "token_market")
        {
            pools
                .entry(&s.capacity_pool_id)
                .or_default()
                .push(s.share_id.as_str());
        }
    }
    let inflight=c.prepare("SELECT share_id,count(*) FROM token_market_attempts WHERE seller=?1 AND finished_ms IS NULL GROUP BY share_id")?
        .query_map(params![user.user_id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?)))?.collect::<crate::db::Result<std::collections::HashMap<_,_>>>()?;
    for item @ (installation, s) in &items {
        let view = network.schedule(c, installation, s, &state.store.market_email, ts)?;
        let mut summary = view.summary(ts);
        if view.problem == Some("schedule_unconfirmed") {
            summary["previousPlan"] = json!(schedule::previous_plan(
                c,
                installation,
                s,
                user,
                &state.store.market_email
            )?);
        }
        summary["inFlight"] = json!(inflight.get(&s.share_id).copied().unwrap_or_default());
        summary["siblings"] = json!(
            pools
                .get(&s.capacity_pool_id)
                .into_iter()
                .flatten()
                .copied()
                .filter(|id| *id != s.share_id)
                .collect::<Vec<_>>()
        );
        let source = network.source(c, installation, s, &state.store.market_email)?;
        history.annotate(
            c,
            &state.store.market_email,
            item,
            &source,
            &user.user_id,
            ts,
            &mut summary,
        )?;
        let listing = &source.listing;
        if listing.current && !listing.declined.is_empty() {
            summary["declined"] = json!(listing.declined);
        }
        summary["allowWebSearch"] = json!(listing.current && listing.allow_web_search);
        summary["allowTrial"] = json!(listing.allow_trial);
        if listing.allow_trial {
            summary["trialTodayUnits"] = json!(given);
        }
        summary["listedScope"] = json!(
            listing
                .targets
                .iter()
                .map(
                    |t| json!({"api":t.api,"model":t.model,"supplier":t.supplier,"follow":t.follow})
                )
                .collect::<Vec<_>>()
        );
        if !listing.current {
            summary["ended"] = json!(listing::last_end(c, installation, s, &user.email)?);
        } else if let Some(at) =
            crate::store::market_restore_by_tx(c, &state.config, &s.share_id, ts)?
        {
            summary["restoreByMs"] = json!(at);
        }
        summary["confirmed"] = json!(
            listing.current
                && admission::grant(s, &state.store.market_email)
                    .is_some_and(|g| g.policy.expires_at.is_none_or(|end| end > ts))
        );
        schedules.insert(s.share_id.clone(), summary);
    }
    let busy = busy_today(c, &rows, ts)?;
    let speeds = state
        .store
        .token_market_speed
        .read()
        .unwrap_or_else(|e| e.into_inner());
    speeds.add_demand(c, &user.user_id, &mut rows, &mut schedules, ts)?;
    let mut waiting = suggest::WaitingModels::default();
    for row in &mut rows {
        if let Some((install, s)) = items.iter().find(|(_, s)| row["shareId"] == s.share_id) {
            if row["reason"] == "market_waiting" {
                waiting.add(&state.store, install, s, ts);
            }
            if let Some(own) = speeds.own(&user.user_id, row, ts) {
                row["speed"] = own.clone();
            }
            row["shareParallelLimit"] = json!(s.parallel_limit);
            if let Some(client) = rentals.get(&s.share_id) {
                row["rentedClient"] = client.clone();
            }
            row["busyToday"] = json!(busy.get(&s.share_id).copied().unwrap_or_default());
            let fixed = source_requests::fixed_models(s);
            if !fixed.is_empty() {
                row["customModels"] = json!(fixed);
            }
            if row["verification"]["expiring"] == true {
                let market = &state.store.market_email;
                let source = network.source(c, install, s, market)?;
                row["verification"]["listed"] = json!(source.listed_verified(s, market, ts));
            }
            if let Some(review) =
                source_requests::view(c, &user.user_id, install, s, &state.store.market_email)?
            {
                row["review"] = review;
            }
        }
    }
    let (revision, trials_enabled): (i64, bool) = c.query_row(
        "SELECT revision,trials_enabled FROM token_market_settings WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((
        json!({"items":rows,"serverNowMs":ts,"schedules":schedules,"scheduleVersion":1,
            "revision":revision,"trialsEnabled":trials_enabled}),
        waiting,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Edit {
    operation_id: Uuid,
    config_revision: u64,
    grant_revision: u64,
    #[serde(default)]
    policy: Option<ShareUserPolicy>,
    #[serde(default)]
    revision: Option<i64>,
    #[serde(default)]
    selected: Vec<listing::Selection>,
    #[serde(default)]
    preserve_scope: bool,
    allow_web_search: Option<bool>,
    allow_trial: Option<bool>,
    #[serde(default)]
    initialization: Option<crate::models::ShareUserValueUsageInitialization>,
    #[serde(default)]
    conversion: Option<crate::models::ShareUserQuotaConversion>,
    #[serde(default, deserialize_with = "schedule::present")]
    schedule_edit: Option<schedule::Edit>,
}
async fn enroll(
    State(s): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(edit): Json<Edit>,
) -> Result<Json<Value>> {
    change(&s, &h, &id, edit, true).await
}
async fn leave(
    State(s): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(edit): Json<Edit>,
) -> Result<Json<Value>> {
    change(&s, &h, &id, edit, false).await
}
fn change<'a>(
    state: &'a ServerState,
    h: &'a HeaderMap,
    id: &'a str,
    edit: Edit,
    active: bool,
) -> futures_util::future::BoxFuture<'a, Result<Json<Value>>> {
    Box::pin(change_unboxed(state, h, id, edit, active))
}

async fn change_unboxed(
    state: &ServerState,
    h: &HeaderMap,
    id: &str,
    edit: Edit,
    active: bool,
) -> Result<Json<Value>> {
    let u = auth::write_session(state, h).await?;
    let email = state.store.market_email.as_str();
    if !active
        && (edit.policy.is_some()
            || edit.schedule_edit.is_some()
            || edit.preserve_scope
            || edit.allow_web_search.is_some()
            || edit.allow_trial.is_some()
            || edit.conversion.is_some()
            || edit.initialization.is_some()
            || !edit.selected.is_empty())
    {
        return Err(invalid("a revocation cannot include a replacement policy"));
    }
    if !active {
        let c = state.store.conn.lock().await;
        auth::require_live_session_tx(&c, &u, &time(now())?)?;
        let result = authority::stop(
            &c,
            id,
            &u.email,
            email,
            edit.grant_revision,
            &edit.operation_id.to_string(),
        )?;
        drop(c);
        *state.store.token_market_catalog.lock().await = None;
        return Ok(Json(result));
    }
    let net = Snapshot::new(state).await;
    let intent = listing::Intent::new(
        &u,
        net,
        edit.selected,
        edit.preserve_scope,
        edit.allow_web_search,
        edit.allow_trial,
        edit.revision
            .ok_or_else(|| invalid("market revision required"))?,
        edit.schedule_edit,
    )?;
    let requested = edit
        .policy
        .ok_or_else(|| invalid("listing limits required"))?;
    if !requested.allowed_apps.is_empty() {
        return Err(invalid("use listing selections to scope APIs"));
    }
    let patch = ShareSettingsPatch {
        user_value_usage_initializations: edit
            .initialization
            .map(|x| BTreeMap::from([(email.to_string(), x)])),
        user_quota_conversions: edit
            .conversion
            .map(|x| BTreeMap::from([(email.to_string(), x)])),
        user_grant_edits: Some(BTreeMap::from([(
            email.to_string(),
            ShareUserGrantEdit {
                expected_revision: edit.grant_revision,
                policy: Some(requested),
            },
        )])),
        ..Default::default()
    };
    let saved = crate::api::update_share_with_schedule(
        state,
        id,
        &u.email,
        ShareSettingsUpdateRequest {
            patch,
            base_config_revision: Some(edit.config_revision),
            operation_id: Some(edit.operation_id),
        },
        Some(intent),
    )
    .await?;
    Ok(Json(
        json!({"status":saved.edit.status,"operationId":saved.edit.id}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Experience {
    #[serde(default)]
    api: Api,
    model: Option<String>,
    #[serde(default)]
    stream: bool,
    /// The card the visitor opened, which also set the price they saw.
    supplier: Option<String>,
}
async fn experience(
    State(s): State<ServerState>,
    Query(q): Query<Experience>,
    h: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    raw: Bytes,
) -> Result<Response> {
    let received = tokio::time::Instant::now();
    let u = auth::write_session(&s, &h).await?;
    if !matches!(
        h.get("x-token-market-consent")
            .and_then(|h| h.to_str().ok()),
        Some("paid" | "trial")
    ) {
        return Err(invalid("request confirmation required"));
    }
    let gemini = if q.api == Api::Gemini {
        Some((
            q.model
                .filter(|m| request::gemini_model(m))
                .ok_or_else(|| invalid("Gemini model required"))?,
            q.stream,
        ))
    } else {
        None
    };
    inference::preview(
        received,
        s,
        u,
        peer,
        h,
        raw,
        q.supplier,
        request::Endpoint { api: q.api, gemini },
    )
    .await
}
async fn intent(
    State(s): State<ServerState>,
    h: HeaderMap,
    Path(action): Path<String>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let data = atomic(&c, |c| {
        auth::require_live_session_tx(c, &u, &time(now())?)?;
        inference::intent_tx(c, &h, &u.user_id, "web", &action, now())
    })?;
    inference::wake(&data);
    Ok(Json(data))
}
async fn cancel(
    State(s): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let report = atomic(&c, |c| {
        let ts = now();
        auth::require_live_session_tx(c, &u, &time(ts)?)?;
        inference::cancel_report(c, &u.user_id, None, &id, ts)
    })?;
    inference::wake(&report);
    Ok(Json(report))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    #[serde(default = "market_claims::other")]
    problem: String,
    #[serde(default)]
    reason: String,
}
async fn dispute(
    State(s): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(claim): Json<Claim>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&s, &h).await?;
    let reason = claim.reason.trim();
    let c = s.store.conn.lock().await;
    let result = atomic(&c, |c| {
        let ts = now();
        auth::require_live_session_tx(c, &u, &time(ts)?)?;
        billing::claim_tx(c, &u.user_id, &id, &claim.problem, reason, ts)?;
        let response:String=c.query_row("SELECT json_object('ok',json('true'),'orderId',o.id,'payout',o.payout,
          'allowedActions',json_array(),'revision',coalesce((SELECT revision FROM token_market_reviews WHERE order_id=o.id),0),
          'unlockMs',o.unlock_ms,'paidOutMs',o.paid_out_ms,'claimStatus',coalesce(k.resolution,'open'),'closeReason',k.close_reason,
          'claim',json_object('reason',k.reason,'createdMs',k.created_ms,'resolution',k.resolution,'closeReason',k.close_reason))
          FROM token_market_orders o JOIN token_market_claims k ON k.order_id=o.id WHERE o.id=?1 AND o.buyer=?2",
          params![id,u.user_id],|r|r.get(0))?;
        let mut row = decode::<Value>(&response)?;
        Token.attach(c, &id, &mut row["claim"])?;
        row["allowedActions"] = review::buyer_actions(&row, ts, 0);
        Ok(row)
    })?;
    Ok(Json(result))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Filter {
    id: Option<String>,
    session: Option<String>,
    before: Option<String>,
    model: Option<String>,
    seller: Option<String>,
    status: Option<String>,
    reason: Option<String>,
    /// The owner's one search box: an order ID, an account ID, part of a
    /// buyer's or seller's email, or a failure code.
    q: Option<String>,
    /// Failure codes whose displayed text matches `q`, separated by commas.
    codes: Option<String>,
    key: Option<String>,
    shortfall: Option<bool>,
    mismatch: Option<bool>,
    claimed: Option<bool>,
    review: Option<bool>,
    review_kind: Option<String>,
    cursor_ms: Option<i64>,
    cursor_id: Option<String>,
    offset: Option<i64>,
    summary_only: Option<bool>,
}
async fn buyer_conversations(
    State(s): State<ServerState>,
    h: HeaderMap,
    Query(f): Query<Filter>,
) -> Result<Json<Value>> {
    let u = reader(&s, &h, false).await?;
    let c = s.store.conn.lock().await;
    auth::require_live_session_tx(&c, &u, &time(now())?)?;
    conversations::list_tx(
        &c,
        &u.user_id,
        f.model.as_deref(),
        f.key.as_deref(),
        f.before.as_deref(),
    )
    .map(Json)
}
async fn orders(
    State(s): State<ServerState>,
    h: HeaderMap,
    Query(f): Query<Filter>,
) -> Result<Json<Value>> {
    ledger(&s, &h, f, "buyer").await
}
async fn earnings(
    State(s): State<ServerState>,
    h: HeaderMap,
    Query(f): Query<Filter>,
) -> Result<Json<Value>> {
    ledger(&s, &h, f, "seller").await
}
async fn history(
    State(s): State<ServerState>,
    h: HeaderMap,
    Query(f): Query<Filter>,
) -> Result<Json<Value>> {
    ledger(&s, &h, f, "admin").await
}

// Settlement and payout maintain daily counters transactionally. Only
// in-flight orders are read live, including their current seller on retry.
pub(super) fn summary_tx(
    c: &Connection,
    role: &str,
    uid: &str,
    day: i64,
    month: i64,
) -> Result<Vec<Value>> {
    let subject = if role == "admin" { "" } else { uid };
    let active = match role {
        "buyer" => "buyer=?1",
        "seller" => "seller=?1",
        _ => "1",
    };
    let share = if role == "seller" { "share_id" } else { "''" };
    list(c,&format!("WITH totals AS (
        SELECT model,share_id,requests,(start_day>=?2)*requests AS today,
           (settlement_day>=?2)*(gross-(?4='seller')*fee) AS today_units,
           (settlement_day>=?3)*(gross-(?4='seller')*fee) AS month_units,
           pending,disputed,0 AS held,successes,shortfalls,first_sale_ms,cache_reads,inputs,
           shortfall_units,cancelled,dropped,NULL AS started_ms
        FROM token_market_daily WHERE audience=?4 AND subject=?1
        UNION ALL SELECT model,{share},1,started_ms/86400000>=?2,0,0,0,0,864000,0,0,NULL,0,0,0,0,0,started_ms
        FROM token_market_orders WHERE settlement_seq IS NULL AND trial_value_units IS NULL AND {active})
        SELECT json_object('model',model,'shareId',nullif(share_id,''),'requests',sum(requests),'todayRequests',sum(today),
        'todayUnits',cast(sum(today_units) AS TEXT),'monthUnits',cast(sum(month_units) AS TEXT),
        'pendingUnits',cast(sum(pending) AS TEXT),'disputedUnits',cast(sum(disputed) AS TEXT),'heldUnits',cast(sum(held) AS TEXT),
        'successes',sum(successes),'shortfalls',sum(shortfalls),'firstSaleMs',min(first_sale_ms),
        'cacheReads',sum(cache_reads),'inputs',sum(inputs),'shortfallUnits',cast(sum(shortfall_units) AS TEXT),
        'cancelled',sum(cancelled),'dropped',sum(dropped),'unsettledSince',min(started_ms))
        FROM totals GROUP BY model,share_id"),params![subject,day,month,role])
}

const CHART_DAYS: i64 = 30;

/// Settled money per model and day for the chart, today included. Refunds
/// count as nothing, as in the summary. A buyer may narrow it to one key.
fn daily_tx(
    c: &Connection,
    role: &str,
    uid: &str,
    key: Option<&str>,
    today: i64,
) -> Result<Vec<Value>> {
    let since = today - CHART_DAYS + 1;
    let row = "json_object('day',day,'model',model,'requests',sum(requests),'units',cast(sum(units) AS TEXT))";
    if let Some(key) = key {
        return list(
            c,
            &format!(
                "SELECT {row} FROM (SELECT settled_ms/86400000 AS day,model,1 AS requests,
                iif(payout='refunded',0,paid_units) AS units FROM token_market_orders
                WHERE buyer=?1 AND key_id=?2 AND trial_value_units IS NULL AND settlement_seq IS NOT NULL AND settled_ms>=?3*86400000)
                GROUP BY day,model ORDER BY day,model"
            ),
            params![uid, key, since],
        );
    }
    let subject = if role == "admin" { "" } else { uid };
    list(
        c,
        &format!(
            "SELECT {row} FROM (SELECT settlement_day AS day,model,requests,gross-(?1='seller')*fee AS units
            FROM token_market_daily WHERE audience=?1 AND subject=?2 AND settlement_day>=?3)
            GROUP BY day,model ORDER BY day,model"
        ),
        params![role, subject, since],
    )
}

/// Readable names for the raw ids in a ledger answer: a Share's subdomain, and
/// for the Router owner the email behind a buyer or seller. A buyer gets none.
fn labels_tx(c: &Connection, role: &str, data: &Value) -> Result<Value> {
    let mut ids = BTreeSet::new();
    for (list, fields) in [
        ("items", &["shareId", "seller", "buyer"][..]),
        ("summary", &["shareId"]),
        ("blocks", &["subject"]),
    ] {
        for row in data[list].as_array().into_iter().flatten() {
            ids.extend(fields.iter().filter_map(|f| row[f].as_str()));
        }
    }
    let ids = json!(ids).to_string();
    let mut found = serde_json::Map::new();
    let mut add = |sql: &str| -> Result<()> {
        for row in list(c, sql, params![ids])? {
            if let (Some(id), Some(_)) = (row["id"].as_str(), row["name"].as_str()) {
                found.insert(id.to_owned(), row["name"].clone());
            }
        }
        Ok(())
    };
    if role != "buyer" {
        add(
            "SELECT json_object('id',share_id,'name',subdomain) FROM shares WHERE share_id IN (SELECT value FROM json_each(?1))",
        )?;
    }
    if role == "admin" {
        add(
            "SELECT json_object('id',id,'name',email_normalized) FROM users WHERE id IN (SELECT value FROM json_each(?1))",
        )?;
    }
    Ok(Value::Object(found))
}

async fn ledger(s: &ServerState, h: &HeaderMap, f: Filter, role: &str) -> Result<Json<Value>> {
    let admin = role == "admin";
    let u = reader(s, h, admin).await?;
    let c = s.store.conn.lock().await;
    auth::require_live_session_tx(&c, &u, &time(now())?)?;
    ledger_tx(&c, &u.user_id, f, role, Utc::now()).map(Json)
}

// Include cases opened independently by wallet reconciliation before the
// incremental verifier has run. Deduplicate both counts and unpaid amounts.
const REVIEW_QUEUE: &str = "WITH finance(id) AS (
        SELECT order_id FROM token_market_reviews WHERE valid=0
        UNION SELECT object_id FROM market_finance_reconciliation_cases
            WHERE code='token_order_mismatch' AND status='open'
    ), waiting(id) AS (
        SELECT claim_id FROM market_claim_feedback WHERE market='token' AND response='waiting' AND closed_ms IS NULL
    ), queue AS (
        SELECT id,frozen,stuck,units FROM token_market_review_queue q WHERE q.id NOT IN (SELECT id FROM waiting)
            OR q.stuck OR EXISTS(SELECT 1 FROM token_market_restrictions h WHERE h.order_id=q.id AND h.kind!='claim' AND h.released_ms IS NULL)
            OR EXISTS(SELECT 1 FROM token_market_exceptions e WHERE e.order_id=q.id AND e.closed_ms IS NULL)
        UNION SELECT o.id,coalesce(o.payout='disputed',0),r.blocked IS NOT NULL,
            CASE WHEN o.payout IN ('pending','disputed') THEN o.paid_units ELSE 0 END
        FROM finance f JOIN token_market_orders o ON o.id=f.id LEFT JOIN token_market_reviews r ON r.order_id=o.id
    )";

#[cfg(test)]
pub(super) fn inspect_ledger(
    c: &Connection,
    uid: &str,
    role: &str,
    filter: Value,
    ts: i64,
) -> Result<Value> {
    ledger_tx(
        c,
        uid,
        decode(&filter.to_string())?,
        role,
        DateTime::from_timestamp_millis(ts).unwrap(),
    )
}

pub(super) fn order_sql(role: &str, review: Option<&str>, by_session: bool) -> String {
    let scope = match role {
        "buyer" => "o.buyer=?1",
        "seller" => "o.seller=?1",
        _ => "?1 IS NOT NULL",
    };
    let scope = if let Some(category) = review {
        match category {
            "waiting" => "?1 IS NOT NULL AND o.id IN (SELECT id FROM waiting)",
            "resolved" => scope,
            _ => "?1 IS NOT NULL AND o.id IN (SELECT id FROM queue)",
        }
    } else {
        scope
    };
    let projection = match role {
        "admin" => {
            ",'referenceId',o.reference_id,'buyer',o.buyer,'seller',o.seller,'shareId',o.share_id,'keyId',o.key_id,'attemptId',o.attempt_id,
            'restrictions',(SELECT json_group_array(json_object('id',h.id,'kind',h.kind,'reason',h.reason,'actor',h.actor,'createdMs',h.created_ms,'reviewMs',h.review_ms)) FROM token_market_restrictions h WHERE h.order_id=o.id AND released_ms IS NULL),
            'exception',(SELECT json_object('reason',reason,'createdMs',created_ms,'closedMs',closed_ms,'disposition',disposition) FROM token_market_exceptions WHERE order_id=o.id),
            'claim',(SELECT json_object('reason',k.reason,'createdMs',k.created_ms,'resolution',k.resolution,'closeReason',k.close_reason) FROM token_market_claims k WHERE k.order_id=o.id)"
        }
        "seller" => ",'shareId',o.share_id,'payoutRestricted',o.payout='disputed','nextReviewMs',(SELECT min(review_ms) FROM token_market_restrictions WHERE order_id=o.id AND released_ms IS NULL)",
        _ => {
            // Admission creates the order after its first wait. Later waits are
            // already inside the order, and retries can repeat the same waitedMs.
            ",'canStop',o.status='active' AND o.cancel_ms IS NULL AND o.deadline_ms>?16 AND NOT EXISTS(SELECT 1 FROM token_market_contracts WHERE order_id=o.id AND candidate_ms IS NOT NULL),
            'timing',CASE WHEN o.completed_ms IS NOT NULL THEN (SELECT json_object(
                'totalMs',max(0,o.completed_ms-o.started_ms+initial),
                'firstMs',max(0,output-o.started_ms+initial),'waitedMs',coalesce(waited,0))
              FROM (SELECT coalesce(max(a.decision_json->>'waitedMs') FILTER(WHERE a.position=1),0) AS initial,
                max(a.output_ms) FILTER(WHERE a.id=o.attempt_id) AS output,
                max(a.decision_json->>'waitedMs') FILTER(WHERE a.decision_json->>'class' IN ('stream','reasoning') OR a.output_ms IS NOT NULL) AS waited
                FROM token_market_attempts a WHERE a.order_id=o.id)) END,
            'referenceId',o.reference_id,'keyId',o.key_id,'keyLabel',(SELECT k.label FROM token_market_keys k WHERE k.id=o.key_id),
            'claim',(SELECT json_object('reason',k.reason,'createdMs',k.created_ms,'resolution',k.resolution,'closeReason',k.close_reason) FROM token_market_claims k WHERE k.order_id=o.id)"
        }
    };
    let buyer_prices = if role == "seller" {
        ""
    } else {
        ",'requestedModel',o.requested_model,'cancelMs',o.cancel_ms,'stop',(SELECT json(stop_json) FROM token_market_contracts WHERE order_id=o.id),'ceilingPpm',coalesce((SELECT json_extract(decision_json,'$.ceilingPpm') FROM token_market_attempts WHERE id=o.attempt_id),o.max_coefficient_ppm),
           'lowestCost',(SELECT decision_json->>'lowestCost' FROM token_market_attempts WHERE id=o.attempt_id),
           'lowestPpm',(SELECT json_extract(decision_json,'$.lowestPpm') FROM token_market_attempts WHERE id=o.attempt_id)"
    };
    let (session, ordering) = if by_session {
        ("o.session=?19", "o.started_ms DESC,o.id")
    } else {
        (
            "?19 IS NULL",
            "CASE WHEN ?12 THEN coalesce(o.unlock_ms,o.started_ms) ELSE -o.started_ms END,o.id",
        )
    };
    format!("{REVIEW_QUEUE}, people(id) AS (
        SELECT id FROM users WHERE id=?17 OR (length(?17)>2 AND instr(email_normalized,lower(?17))>0)
        UNION SELECT ?17 WHERE ?17 IS NOT NULL)
      SELECT json_object('id',o.id,'model',o.model,'api',o.api,'status',o.status,'startedMs',o.started_ms,'settledMs',o.settled_ms,
      'trialValueUnits',cast(o.trial_value_units AS TEXT),'searchState',o.search_state,'searchCount',o.search_count,'reason',o.reason,'supplier',o.supplier,'dueUnits',cast(o.due_units as text),'paidUnits',cast(o.paid_units as text),'feeUnits',cast(o.fee_units as text),
      'payout',o.payout,'paidOutMs',o.paid_out_ms,'unlockMs',o.unlock_ms,'usage',json(o.usage_json),'price',json(o.terms_json),
      'routerEstimate',json(coalesce((SELECT json_object('input',input_count,'output',output_count,'thinkingOff',thinking_off)
          FROM usage_observations WHERE market='token' AND request_id=o.id),
          (SELECT decision_json->'pdfEstimate' FROM token_market_attempts WHERE id=o.attempt_id))),
      'rule',coalesce((SELECT version FROM token_market_contracts WHERE order_id=o.id),1),
      'stopRule',CASE WHEN EXISTS(SELECT 1 FROM token_market_contracts WHERE order_id=o.id) THEN 2 ELSE 1 END,
      'evidence',(SELECT json(decision_json) FROM token_market_contracts WHERE order_id=o.id),
      'evidenceDueMs',(SELECT due_ms FROM token_market_contracts WHERE order_id=o.id),
      'attempts',(SELECT count(*) FROM token_market_attempts a WHERE a.order_id=o.id){buyer_prices}{projection})
      FROM token_market_orders o WHERE {scope} AND {session} AND (?2 IS NULL OR o.id=?2) AND (?3 IS NULL OR o.model=?3) AND (?4 IS NULL OR o.seller=?4)
      AND (?5 IS NULL OR o.status=?5 OR o.payout=?5) AND (?6 IS NULL OR o.reason=?6 OR EXISTS(SELECT 1 FROM token_market_attempts a WHERE a.order_id=o.id AND a.result=?6))
      AND (NOT ?7 OR o.due_units>o.paid_units) AND (NOT ?8 OR (o.settlement_seq IS NOT NULL AND (NOT EXISTS(SELECT 1 FROM token_market_verified_orders v WHERE v.id=o.id) OR EXISTS(SELECT 1 FROM token_market_reviews WHERE order_id=o.id AND valid=0) OR
         EXISTS(SELECT 1 FROM market_finance_reconciliation_cases x WHERE x.code='token_order_mismatch' AND x.object_id=o.id AND x.status='open'))))
      AND (NOT ?10 OR EXISTS(SELECT 1 FROM token_market_claims k WHERE k.order_id=o.id AND k.resolved_ms IS NULL))
      AND (?11 IS NULL OR o.key_id=?11)
      AND ?16 IS NOT NULL
      AND (?17 IS NULL OR o.id=?17 OR o.buyer IN (SELECT id FROM people) OR o.seller IN (SELECT id FROM people)
        OR o.reason IN (SELECT value FROM json_each(?18))
        OR EXISTS(SELECT 1 FROM token_market_attempts a WHERE a.order_id=o.id AND a.result IN (SELECT value FROM json_each(?18))))
      AND (NOT ?12 OR CASE ?15
       WHEN 'waiting' THEN 1
       WHEN 'claim' THEN o.id IN (SELECT order_id FROM token_market_claims WHERE resolved_ms IS NULL) AND o.id NOT IN (SELECT id FROM waiting)
       WHEN 'frozen' THEN o.payout='disputed'
       WHEN 'blocked' THEN o.id IN (SELECT order_id FROM token_market_reviews WHERE blocked IS NOT NULL)
       WHEN 'evidence' THEN o.id IN (SELECT order_id FROM token_market_exceptions WHERE closed_ms IS NULL)
       WHEN 'finance' THEN o.id IN (SELECT id FROM finance)
       WHEN 'resolved' THEN o.id IN (SELECT order_id FROM token_market_claims WHERE resolved_ms IS NOT NULL
          UNION SELECT order_id FROM token_market_exceptions WHERE closed_ms IS NOT NULL
          UNION SELECT order_id FROM token_market_restrictions WHERE released_ms IS NOT NULL)
          AND o.id NOT IN (SELECT id FROM queue)
       ELSE o.id IN (SELECT id FROM queue) END)
      AND (?13 IS NULL OR (coalesce(o.unlock_ms,o.started_ms),o.id)>(?13,?14))
      ORDER BY {ordering} LIMIT 51 OFFSET ?9")
}

fn ledger_tx(
    c: &Connection,
    uid: &str,
    f: Filter,
    role: &str,
    now: DateTime<Utc>,
) -> Result<Value> {
    let admin = role == "admin";
    let reviewing = admin && f.review == Some(true);
    let category = if reviewing {
        f.review_kind.as_deref().unwrap_or("all")
    } else {
        "all"
    };
    if !matches!(
        category,
        "all" | "claim" | "waiting" | "frozen" | "blocked" | "evidence" | "finance" | "resolved"
    ) || (reviewing && f.cursor_ms.is_some() != f.cursor_id.is_some())
    {
        return Err(invalid("invalid review category or cursor"));
    }
    let day = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_millis();
    let month = now
        .date_naive()
        .with_day(1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_millis();
    let session = f
        .session
        .as_deref()
        .filter(|s| role == "buyer" && !s.is_empty());
    let query = order_sql(role, reviewing.then_some(category), session.is_some());
    let search = f.q.filter(|q| admin && !q.is_empty());
    let codes = search.as_deref().map_or_else(Vec::new, |q| {
        f.codes
            .iter()
            .flat_map(|c| c.split(','))
            .chain([q])
            .collect()
    });
    // A seller never learns which key bought the request.
    let key = f.key.filter(|_| role != "seller");
    let daily = if reviewing {
        Vec::new()
    } else {
        let key = key.as_deref().filter(|_| role == "buyer");
        daily_tx(c, role, uid, key, day / 86400000)?
    };
    let mut rows = if f.summary_only == Some(true) {
        Vec::new()
    } else {
        list(
            c,
            &query,
            params![
                uid,
                f.id,
                f.model,
                f.seller.filter(|_| admin),
                f.status,
                f.reason,
                f.shortfall.unwrap_or(false),
                admin && f.mismatch.unwrap_or(false),
                f.offset.unwrap_or(0).clamp(0, 1_000_000),
                f.claimed.unwrap_or(false),
                key,
                reviewing,
                f.cursor_ms.filter(|_| reviewing),
                f.cursor_id,
                category,
                now.timestamp_millis(),
                search,
                json!(codes).to_string(),
                session
            ],
        )?
    };
    let more = rows.len() > 50;
    rows.truncate(50);
    for row in &mut rows {
        if row["claim"].is_object() {
            let id = row["id"].as_str().unwrap_or_default().to_owned();
            Token.attach(c, &id, &mut row["claim"])?;
        }
    }
    let mut slots = None;
    if role == "buyer" {
        let pending: i64 = c.query_row(
            "SELECT count(*) FROM token_market_claims WHERE buyer=?1 AND resolved_ms IS NULL",
            params![uid],
            |r| r.get(0),
        )?;
        let remaining = (billing::OPEN_CLAIMS - pending).max(0);
        slots = Some(remaining);
        for r in &mut rows {
            r["allowedActions"] = review::buyer_actions(r, now.timestamp_millis(), remaining);
        }
    }
    if admin {
        for r in &mut rows {
            if let Some(id) = r["id"].as_str() {
                let state = review::admin_state(c, id)?;
                let events=list(c,"SELECT json_object('action',action,'at',created_ms,'actor',actor,'details',json(details_json))
                    FROM token_market_audit WHERE subject=?1 AND action IN
                    ('restrict','claim','review','repair_claim','usage_exception','resolve_exception','credited','refunded')
                    ORDER BY seq DESC LIMIT 30",params![id])?;
                if let (Some(row), Value::Object(fields)) = (r.as_object_mut(), state) {
                    row.extend(fields)
                }
                r["reviewHistory"] = json!(events);
            }
            r["trace"]=json!(list(c,"SELECT json_object('id',id,'seller',seller,'shareId',share_id,'result',result,'http',http_status,
                'scheduleRevision',schedule_revision,'windowStartMs',window_start_ms,'windowEndMs',window_end_ms,'permitDeadlineMs',permit_deadline_ms,'orderDeadlineMs',order_deadline_ms,
                'startedMs',started_ms,'permitMs',permit_ms,'dispatchedMs',dispatched_ms,'outputMs',output_ms,'finishedMs',finished_ms,'revision',usage_revision,
                'supplier',coalesce(json_extract(binding,'$.admission.supplier'),json_extract(binding,'$.providerType')),'verification',json_extract(binding,'$.admission.verification'),'admissionVersion',admission_version,'decision',json(decision_json),
                'effect',effect,'retrySafe',retry_safe,'retryAtMs',nullif(retry_at_ms,9223372036854775807))
                FROM token_market_attempts WHERE order_id=?1 ORDER BY position",params![r["id"].as_str()])?)
        }
    }
    let mut summary = summary_tx(c, role, uid, day / 86400000, month / 86400000)?;
    if role == "buyer" && !summary.is_empty() {
        price_notices::annotate(c, uid, now.timestamp_millis(), &mut summary)?;
    }
    let mut data =
        json!({"items":rows,"hasMore":more,"summary":summary,"daily":daily,"day":day/86400000});
    if role == "buyer" {
        if let Some(id) = session {
            data["conversation"] = conversations::one_tx(c, uid, id)?;
        }
        data["claimSlots"] = json!(slots);
        data["wallet"] = json!(crate::market_wallet::wallet_snapshot_tx(c, uid)?)
    }
    if admin {
        data["events"]=json!(list(c,"SELECT json_object('at',created_ms,'actor',actor,'action',action,'subject',subject,'details',json(details_json))
            FROM token_market_audit WHERE action NOT IN ('settle','credited','listing_state','listing_notice_cursor','offer_notice_cursor') ORDER BY seq DESC LIMIT 50",[])?);
        data["blocks"] = json!(list(
            c,
            "SELECT json_object('kind',kind,'subject',subject,'reason',reason) FROM token_market_blocks",
            []
        )?);
        data["circuits"] = json!(list(
            c,
            "SELECT json_object('scope',scope,'until',until_ms,'reason',reason,'failures',failures)
            FROM token_market_circuits WHERE failures>0 ORDER BY touched_ms DESC LIMIT 100",
            []
        )?);
        data["alerts"]=json!(list(c,"SELECT json_object('code',code,'subject',object_id) FROM market_finance_reconciliation_cases
            WHERE status='open' AND code LIKE 'token_order_%' LIMIT 100",[])?);
        if f.review == Some(true) {
            let stats:String=c.query_row(&format!("{REVIEW_QUEUE} SELECT json_object('count',count(*),'restricted',coalesce(sum(frozen),0),'blocked',coalesce(sum(stuck),0),
               'evidence',(SELECT count(*) FROM token_market_exceptions WHERE closed_ms IS NULL),
               'overdue',(SELECT count(DISTINCT order_id) FROM token_market_restrictions WHERE released_ms IS NULL AND review_ms<=?1 AND (kind!='claim' OR order_id NOT IN (SELECT id FROM waiting))),
               'finance',(SELECT count(*) FROM finance),
               'units',cast(coalesce(sum(units),0) as text)) FROM queue"),params![now.timestamp_millis()],|r|r.get(0))?;
            data["review"] = decode(&stats)?;
        }
        data["openClaims"] = json!(crate::market_claims::Market::Token.owner_count(c)?);
    }
    data["names"] = labels_tx(c, role, &data)?;
    Ok(data)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    api_rules: routes::Rules,
    enabled: bool,
    /// Coefficient of each provider type, in millionths of the list price.
    suppliers: BTreeMap<String, i64>,
    revision: i64,
    products: Vec<Product>,
    rights_confirmed: bool,
    #[serde(default)]
    operation_id: Option<Uuid>,
    #[serde(default)]
    verifications: Vec<admission::Decision>,
    #[serde(default)]
    price_stamp: Option<String>,
    #[serde(default)]
    confirm_pause: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrialSwitch {
    revision: i64,
    enabled: bool,
}

async fn toggle_trials(
    State(s): State<ServerState>,
    h: HeaderMap,
    Json(edit): Json<TrialSwitch>,
) -> Result<Json<Value>> {
    let actor = auth::write_owner_session(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let revision = atomic(&c, |c| {
        let ts = now();
        auth::require_live_session_tx(c, &actor, &time(ts)?)?;
        let revision:i64=c.query_row("UPDATE token_market_settings SET trials_enabled=?1,revision=revision+1 WHERE id=1 AND revision=?2 RETURNING revision",
            params![edit.enabled,edit.revision],|r|r.get(0)).optional()?.ok_or_else(||AppError::Conflict("settings changed, refresh required".into()))?;
        audit(
            c,
            &actor.user_id,
            "trials",
            "market",
            json!({"enabled":edit.enabled,"revision":revision}),
            ts,
        )?;
        Ok(revision)
    })?;
    drop(c);
    *s.store.token_market_catalog.lock().await = None;
    Ok(Json(json!({"revision":revision})))
}

async fn settings(State(s): State<ServerState>, h: HeaderMap) -> Result<Json<Value>> {
    reader(&s, &h, true).await?;
    let network = Snapshot::new(&s).await;
    let c = s.store.conn.lock().await;
    let ts = now();
    let mut value = policy(&c, &s, &network, ts)?;
    value["trialsEnabled"] = json!(trial::enabled(&c)?);
    value["trialStats"] = trial::stats(&c, ts)?;
    value["products"] = json!(supply::products(&c)?);
    let rates = supply::suppliers(&c)?;
    value["suppliers"] = json!(rates);
    let available = routes::available();
    value["apiCapabilities"] = json!(available);
    value["apiBlocks"] = json!(
        routes::capabilities()
            .iter()
            .filter(|row| !available.contains_key(&row.supplier))
            .filter_map(|row| row.blocked.as_ref().map(|reason| (&row.supplier, reason)))
            .collect::<BTreeMap<_, _>>()
    );
    value["apiRules"] = json!(saved_rules(&c, &rates)?);
    let catalog = s.store.pricing_catalog();
    value["priceKeys"] = json!(
        catalog
            .effective_models(ts / 1000)
            .into_iter()
            .map(|(key, _)| key)
            .chain(catalog.choices().map(|(_, model)| model))
            .collect::<std::collections::BTreeSet<_>>()
    );
    value["providerTypes"] = json!(supplier_catalog());
    Ok(Json(value))
}

/// One frozen Client picker for both halves of the settings UI. Only the
/// identifiers are needed here. Labels and logos confer no execution rights.
fn supplier_catalog() -> &'static std::collections::BTreeSet<&'static str> {
    static IDS: std::sync::OnceLock<std::collections::BTreeSet<&str>> = std::sync::OnceLock::new();
    IDS.get_or_init(|| {
        serde_json::from_str::<BTreeMap<&str, serde::de::IgnoredAny>>(include_str!(
            "../../frontend/lib/generated/token-market-suppliers.json"
        ))
        .expect("checked Token Market supplier catalog")
        .into_keys()
        .collect()
    })
}

fn saved_rules(c: &Connection, suppliers: &BTreeMap<String, i64>) -> Result<routes::Rules> {
    let mut rules = routes::read(c)?.remove("").unwrap_or_else(routes::defaults);
    rules.retain(|id, _| suppliers.contains_key(id));
    Ok(rules)
}

// The emergency switch can always stop new orders without a price preview.
// A request carrying any other change must match the full published draft.
fn only_switch(
    c: &Connection,
    config: &Settings,
    current: &[Product],
    rates: &BTreeMap<String, i64>,
) -> Result<bool> {
    Ok(config.verifications.is_empty()
        && config.enabled
            != c.query_row(
                "SELECT enabled FROM token_market_settings WHERE id=1",
                [],
                |r| r.get::<_, bool>(0),
            )?
        && &config.suppliers == rates
        && config.api_rules == saved_rules(c, rates)?
        && json!(config.products) == json!(current))
}

fn loses_last_api(current: &[Product], next: &[Product]) -> bool {
    current.iter().filter(|old| old.enabled).any(|old| {
        let Some(new) = next.iter().find(|p| p.model == old.model) else {
            return true;
        };
        old.effective
            .iter()
            .any(|(id, map)| !map.is_empty() && new.effective.get(id).is_none_or(|v| v.is_empty()))
    })
}

fn validate_suppliers(
    config: &Settings,
    old: &BTreeMap<String, i64>,
    current: &[Product],
) -> Result<()> {
    if config.suppliers.keys().any(|id| {
        !old.contains_key(id)
            && (!supplier_catalog().contains(id.as_str())
                || config.api_rules.get(id).is_none_or(|map| map.is_empty()))
    }) {
        return Err(invalid("unsupported supplier"));
    }
    // Keep historical settings editable, but never activate an unreviewed API.
    let eligible = routes::available();
    routes::validate_subset(
        &config
            .suppliers
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        &config.api_rules,
        &eligible,
    )?;
    for product in &config.products {
        routes::validate_subset(
            &product
                .sources
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            &product.api_rules,
            &config.api_rules,
        )?;
        let mut active = product.clone();
        active.configure(&config.api_rules);
        if active.effective.values().any(|v| v.contains(&Api::Gemini))
            && !request::gemini_model(&product.model)
        {
            return Err(invalid("invalid Gemini model ID"));
        }
        let previous = current.iter().find(|p| p.model == product.model);
        if product.sources.keys().any(|id| {
            let previous_source = previous.filter(|p| p.sources.contains_key(id));
            (!eligible.contains_key(id) && previous_source.is_none())
                || (product.enabled
                    && !previous_source.is_some_and(|p| p.enabled)
                    && active.effective.get(id).is_none_or(|v| v.is_empty()))
        }) {
            return Err(invalid("supplier does not support market orders"));
        }
    }
    Ok(())
}

pub(super) fn valid_model_id(model: &str) -> bool {
    model.len() <= 200
        && !matches!(
            model.to_ascii_lowercase().as_str(),
            "auto" | "default" | "default-model" | "*" | "latest"
        )
        && !model.contains(char::is_whitespace)
        && crate::share_value_pricing::valid_model_key(model)
}

fn validate(config: &Settings) -> Result<()> {
    let mut unique = std::collections::HashSet::new();
    let priced = |ppm: &i64| (1..=100_000_000).contains(ppm);
    if config.products.len() > 100
        || config.suppliers.len() > 50
        || config.suppliers.iter().any(|(id, ppm)| {
            id.is_empty()
                || id.len() > 100
                || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || !priced(ppm)
        })
    {
        return Err(invalid("invalid supplier price or product count"));
    }
    for p in &config.products {
        if !valid_model_id(&p.model)
            || p.sources.is_empty()
            || p.sources.iter().any(|(id, own)| {
                !config.suppliers.contains_key(id) || own.as_ref().is_some_and(|v| !priced(v))
            })
            || !unique.insert(&p.model)
            || !crate::share_value_pricing::valid_model_key(&p.price_key)
        {
            return Err(invalid(
                "unique product, exact price key and priced suppliers required",
            ));
        }
    }
    Ok(())
}
/// Compare the actual relevant tariffs, including scheduled price changes.
/// Busy pools and ordinary heartbeat updates cannot invalidate a draft.
fn price_stamp(
    c: &Connection,
    store: &crate::store::AppStore,
    cfg: &Settings,
    ts: i64,
) -> Result<String> {
    let mut entries = BTreeMap::new();
    for p in &cfg.products {
        let mut p = p.clone();
        p.configure(&cfg.api_rules);
        p.rates = cfg.suppliers.clone();
        let quotes = supply::quotes(c, store, &p, ts)?;
        let value = p
            .sources
            .keys()
            .map(|s| {
                (
                    s.to_string(),
                    quotes.get(s).map(|v| {
                        json!([v.price_key, v.price, v.commission_bps, v.commission_version])
                    }),
                )
            })
            .collect::<BTreeMap<_, _>>();
        entries.insert(
            p.model,
            json!([p.price_key, p.sources, p.api_rules, p.enabled, value]),
        );
    }
    Ok(hash(encode(&(
        &cfg.suppliers,
        &cfg.api_rules,
        &routes::available(),
        cfg.revision,
        cfg.enabled,
        &cfg.verifications,
        entries,
    ))?))
}
/// Count active Keys with an accessible combination being removed. The
/// result is aggregate only and does not imply loss of every alternative.
fn affected_keys(c: &Connection, old: &[Product], next: &[Product], ts: i64) -> Result<usize> {
    let mut changes = Vec::new();
    for p in old.iter().filter(|p| p.enabled) {
        let Some(new) = next.iter().find(|v| v.model == p.model) else {
            continue;
        };
        for (supplier, one) in p.endpoints() {
            let prior = one.coefficient(supplier).ok_or_else(inactive)?;
            let current = new
                .enabled
                .then(|| new.effective.get(supplier))
                .flatten()
                .filter(|rules| rules.contains(&one.api))
                .and_then(|_| new.coefficient(supplier));
            if current.is_none_or(|v| v > prior) {
                changes.push((supplier, p.model.as_str(), prior, current));
            }
        }
    }
    if changes.is_empty() {
        return Ok(0);
    }
    let mut q=c.prepare("SELECT k.scope_json,k.max_coefficient_ppm FROM token_market_keys k JOIN users u ON u.id=k.buyer
        WHERE u.status='active' AND k.auth_version=u.auth_version AND k.revoked_ms IS NULL AND k.paused=0 AND (k.expires_ms IS NULL OR k.expires_ms>?1)")?;
    let mut n = 0;
    for row in q.query_map(params![ts], |r| {
        Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?))
    })? {
        let (raw, cap) = row?;
        let scope = raw.map(|v| decode::<keys::Scope>(&v)).transpose()?;
        if changes.iter().any(|(supplier, model, prior, current)| {
            scope.as_ref().is_none_or(|s| s.allows(supplier, model))
                && cap.is_none_or(|max| *prior <= max)
                && current.is_none_or(|now| cap.is_some_and(|max| now > max))
        }) {
            n += 1
        }
    }
    Ok(n)
}

async fn preview(
    State(s): State<ServerState>,
    h: HeaderMap,
    Json(mut cfg): Json<Settings>,
) -> Result<Json<Value>> {
    reader(&s, &h, true).await?;
    validate(&cfg)?;
    let before = Snapshot::new(&s).await;
    let network = before.fork_preview();
    let c = s.store.conn.lock().await;
    let ts = now();
    let live = supply::products(&c)?;
    validate_suppliers(&cfg, &supply::suppliers(&c)?, &live)?;
    let data = crate::store::matching_shares(&c, None, None)?;
    let stamp = price_stamp(&c, &s.store, &cfg, ts)?;
    for p in &mut cfg.products {
        p.configure(&cfg.api_rules);
        p.rates = cfg.suppliers.clone();
    }
    admission::Batch {
        store: &s.store,
        products: &cfg.products,
        decisions: &cfg.verifications,
        ts,
    }
    .apply(&c, &network, None)?;
    let mut rows = Vec::new();
    let mut removed = Vec::new();
    let affected = affected_keys(&c, &live, &cfg.products, ts)?;
    let sellers =
        offer_changes::preview(&c, &s.store.market_email, &data, &live, &cfg.products, ts)?;
    let mut ready_pools = std::collections::HashSet::new();
    let (_, official) = official_prices::read(&c, &cfg.products, ts, None)?;
    for product in cfg.products {
        let previous = live.iter().find(|p| p.model == product.model);
        // Source removal is an impact too, including the case where a
        // different supplier still serves this model at the same price.
        if let Some(old) = previous {
            for (id, one) in old.endpoints().filter(|(id, one)| {
                !product
                    .effective
                    .get(*id)
                    .is_some_and(|a| a.contains(&one.api))
            }) {
                let prior =
                    supply::evaluate(&c, &s.store, &before, &data, &one, ts, supply::View::Manage)?;
                let lost = prior.rows.iter().filter(|r| r["matched"] == true).count();
                removed.push(json!({"model":product.model,"api":one.api,"supplier":id,"removed":true,"actualReady":0,"ready":0,
                "impact":{"added":0,"sellers":0,"pools":0,"lost":lost,"beforeReady":prior.pools,"afterReady":0}}));
            }
        }
        for (supplier, product) in product.endpoints() {
            let projection = supply::evaluate(
                &c,
                &s.store,
                &network,
                &data,
                &product,
                ts,
                supply::View::Manage,
            )?;
            let old = previous
                .and_then(|p| {
                    p.endpoints()
                        .find(|(id, one)| *id == supplier && one.api == product.api)
                        .map(|(_, p)| p)
                })
                .unwrap_or_else(|| {
                    let mut p = product.clone();
                    p.sources.clear();
                    p.enabled = false;
                    p
                });
            let prior =
                supply::evaluate(&c, &s.store, &before, &data, &old, ts, supply::View::Manage)?;
            if cfg.enabled && product.enabled {
                ready_pools.extend(projection.ready_pools.iter().cloned());
            }
            rows.push(json!({"officialChange":official_prices::for_source(&official,&product.model,supplier),"priceStamp":stamp,"blocked":projection.blocked,"api":product.api,"impact":admission::impact(&data,&prior,&projection),"actualReady":if cfg.enabled&&product.enabled{projection.pools}else{0},"model":product.model,"supplier":supplier,"price":supply::terms(&c,&s.store,&product,ts).ok().map(|t|t.price),"potential":projection.potential,
            "authorized":projection.authorized,"outsideSchedule":projection.outside_schedule,"ready":projection.pools}));
        }
    }
    Ok(Json(
        json!({"items":rows,"removed":removed,"priceStamp":stamp,"affectedKeys":affected,"sellerImpact":sellers,"readyPools":ready_pools.len()}),
    ))
}

/// A model that is already published stays published, unsold, while its list
/// price is missing. Only publishing it or editing its own row needs the price:
/// a supplier's shared discount or API range must stay editable.
fn check_product_price(
    c: &Connection,
    store: &crate::store::AppStore,
    p: &Product,
    old: Option<&Product>,
    ts: i64,
) -> Result<()> {
    let own_row = |v: &Product| {
        v.enabled
            && p.price_key == v.price_key
            && p.sources == v.sources
            && p.api_rules == v.api_rules
    };
    let untouched = old.is_some_and(own_row);
    if !p.enabled || untouched && old.is_some_and(|v| p.same_terms(v)) {
        return Ok(());
    }
    match supply::require_price(c, store, p, ts) {
        Err(AppError::Coded {
            code: "market_price_unavailable",
            ..
        }) if untouched => Ok(()),
        other => other,
    }
}

async fn update(
    State(state): State<ServerState>,
    h: HeaderMap,
    Json(mut config): Json<Settings>,
) -> Result<Json<Value>> {
    let actor = auth::write_owner_session(&state, &h).await?;
    validate(&config)?;
    let network = Snapshot::new(&state).await;
    let c = state.store.conn.lock().await;
    let ts = now();
    let operation = config.operation_id.map(|op| op.to_string());
    let digest = hash(encode(&config)?);
    let revision = atomic(&c, |c| {
        auth::require_live_session_tx(c, &actor, &time(ts)?)?;
        if let Some(op) = &operation
            && let Some(revision) = receipt(c, op, &actor.user_id, &digest)?
        {
            return Ok(revision);
        }
        if !config.verifications.is_empty() && (operation.is_none() || !config.rights_confirmed) {
            return Err(invalid(
                "verification requires operation and explicit rights confirmation",
            ));
        }
        let current = supply::products(c)?;
        let rates = supply::suppliers(c)?;
        let fresh = match &config.price_stamp {
            Some(stamp) => stamp == &price_stamp(c, &state.store, &config, ts)?,
            None => only_switch(c, &config, &current, &rates)?,
        };
        if !fresh {
            return Err(AppError::Conflict(
                "preview current market prices before publishing".into(),
            ));
        }
        validate_suppliers(&config, &rates, &current)?;
        for p in &mut config.products {
            p.configure(&config.api_rules);
        }
        let accepts_orders =
            |p: &Product| p.enabled && p.effective.values().any(|apis| !apis.is_empty());
        if config.enabled
            && (!current.iter().any(accepts_orders) || !config.products.iter().any(accepts_orders))
            && !c.query_row(
                "SELECT enabled FROM token_market_settings WHERE id=1",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(invalid(
                "save at least one enabled model before accepting orders",
            ));
        }
        if !config.confirm_pause && loses_last_api(&current, &config.products) {
            return Err(AppError::Conflict(
                "confirm pausing offers that lose their last API".into(),
            ));
        }
        if current
            .iter()
            .any(|old| !config.products.iter().any(|p| p.model == old.model))
        {
            return Err(invalid(
                "disable old products before introducing new model IDs; history must be retained",
            ));
        }
        let rev = config
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("invalid revision"))?;
        if c.execute(
            "UPDATE token_market_settings SET enabled=?1,revision=?2 WHERE id=1 AND revision=?3",
            params![config.enabled, rev, config.revision],
        )? != 1
        {
            return Err(AppError::Conflict(
                "settings changed, refresh required".into(),
            ));
        }
        if config.enabled && (!config.rights_confirmed || !network.open(c, &state.store)?) {
            return Err(AppError::Conflict(
                "market identity conflict or supply permission not confirmed".into(),
            ));
        }
        c.execute("DELETE FROM token_market_suppliers", [])?;
        for (id, ppm) in &config.suppliers {
            c.execute(
                "INSERT INTO token_market_suppliers VALUES(?1,?2)",
                params![id, ppm],
            )?;
        }
        routes::save(c, &config.api_rules, &config.products)?;
        for p in &mut config.products {
            p.rates = config.suppliers.clone();
            let old = current.iter().find(|v| v.model == p.model);
            check_product_price(c, &state.store, p, old, ts)?;
            // An order keeps the revision it was priced under.
            let rev = old.filter(|v| p.same_terms(v)).map_or(rev, |v| v.revision);
            c.execute("INSERT INTO token_market_products(model,price_key,enabled,sources_json,revision) VALUES(?1,?2,?3,?4,?5)
                ON CONFLICT(model) DO UPDATE SET price_key=?2,enabled=?3,sources_json=?4,revision=?5",
                params![p.model,p.price_key,p.enabled,encode(&p.sources)?,rev])?;
        }
        if let Some(op) = &operation {
            admission::Batch {
                store: &state.store,
                products: &config.products,
                decisions: &config.verifications,
                ts,
            }
            .apply(c, &network, Some((&actor.user_id, op)))?;
            record(c, op, &actor.user_id, &digest, rev, ts)?;
        }
        // Private evidence and notes belong only in the restricted history.
        config.verifications.clear();
        audit(c, &actor.user_id, "settings", "market", json!(config), ts)?;
        Ok(rev)
    })?;
    drop(c);
    *state.store.token_market_catalog.lock().await = None;
    Ok(Json(json!({"ok":true,"revision":revision})))
}

fn receipt(c: &Connection, op: &str, actor: &str, digest: &str) -> Result<Option<i64>> {
    let old=c.query_row("SELECT revision,actor=?2 AND digest=?3 FROM token_market_admission_changes WHERE operation=?1",params![op,actor,digest],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?))).optional()?;
    match old {
        Some((_, false)) => Err(AppError::Conflict("operation already used".into())),
        _ => Ok(old.map(|v| v.0)),
    }
}
fn record(c: &Connection, op: &str, actor: &str, digest: &str, rev: i64, ts: i64) -> Result<()> {
    c.execute(
        "INSERT INTO token_market_admission_changes VALUES(?1,?2,?3,?4,?5)",
        params![op, actor, digest, rev, ts],
    )?;
    Ok(())
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Revoke {
    share_id: String,
    expected_version: i64,
    operation_id: Uuid,
}
async fn revoke(
    State(s): State<ServerState>,
    h: HeaderMap,
    Json(d): Json<Revoke>,
) -> Result<Json<Value>> {
    let actor = auth::write_owner_session(&s, &h).await?;
    let op = d.operation_id.to_string();
    let digest = hash(encode(&d)?);
    let c = s.store.conn.lock().await;
    let ts = now();
    let revision = atomic(&c, |c| {
        auth::require_live_session_tx(c, &actor, &time(ts)?)?;
        if let Some(rev) = receipt(c, &op, &actor.user_id, &digest)? {
            return Ok(rev);
        }
        if c.execute("UPDATE token_market_verifications SET retired_ms=?3,reason='revoked' WHERE share_id=?1 AND id=?2 AND retired_ms IS NULL",params![d.share_id,d.expected_version,ts])?!=1{return Err(AppError::Conflict("verification changed".into()))}
        let rev = c.query_row(
            "UPDATE token_market_settings SET revision=revision+1 WHERE id=1 RETURNING revision",
            [],
            |r| r.get(0),
        )?;
        record(c, &op, &actor.user_id, &digest, rev, ts)?;
        audit(
            c,
            &actor.user_id,
            "revoke_source",
            &d.share_id,
            json!({"version":d.expected_version,"operation":op}),
            ts,
        )?;
        Ok(rev)
    })?;
    drop(c);
    *s.store.token_market_catalog.lock().await = None;
    Ok(Json(json!({"ok":true,"revision":revision})))
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Action {
    #[serde(rename = "operationId")]
    operation: Option<Uuid>,
    #[serde(rename = "expectedRevision")]
    revision: Option<i64>,
    #[serde(rename = "holdId")]
    hold: Option<String>,
    action: String,
    subject: String,
    kind: Option<String>,
    reason: String,
}
async fn action(
    State(s): State<ServerState>,
    h: HeaderMap,
    Json(a): Json<Action>,
) -> Result<Json<Value>> {
    let u = auth::write_owner_session(&s, &h).await?;
    if a.subject.is_empty()
        || a.subject.len() > 512
        || a.reason.trim().is_empty()
        || a.reason.chars().count() > 500
    {
        return Err(invalid("subject and reason required"));
    }
    let c = s.store.conn.lock().await;
    let mut share = String::new();
    let response = atomic(&c, |c| {
        let ts = now();
        auth::require_live_session_tx(c, &u, &time(ts)?)?;
        match a.action.as_str(){
            // These only touch the observation database, after the audit.
            "mark_account" if a.kind.as_deref().is_some_and(|k|panel::KINDS.contains(&k))=>{
                share=c.query_row("SELECT share_id FROM shares WHERE capacity_pool_id=?1 ORDER BY share_id LIMIT 1",params![a.subject],|r|r.get(0))
                    .optional()?.ok_or_else(||invalid("unknown account"))?;
            }
            "dismiss_account_event" if a.subject.parse::<i64>().is_ok()=>{}
            "disputed"|"refunded"|"pending"|"risk_hold"|"dismiss_claim"|"resolve_exception"=>return review::operate(c,&u.user_id,&a.subject,&a.action,&a.reason,a.hold.as_deref(),a.operation,a.revision,ts),
            "block"|"unblock" if matches!(a.kind.as_deref(),Some("seller"|"buyer"|"share"))=>{
                if a.action=="block"{c.execute("INSERT INTO token_market_blocks VALUES(?1,?2,?3) ON CONFLICT(kind,subject) DO UPDATE SET reason=?3",params![a.kind,a.subject,a.reason])?;}
                else{c.execute("DELETE FROM token_market_blocks WHERE kind=?1 AND subject=?2",params![a.kind,a.subject])?;}
            }
            "restore_model"=>{
                if c.execute("UPDATE token_market_circuits SET until_ms=?2,touched_ms=?2 WHERE scope=?1 AND reason='model_denied' AND probe IS NULL",params![a.subject,ts])?==0{return Err(invalid("not a denied model"))}
            }
            _=>return Err(invalid("unknown market operation"))
        }
        audit(c, &u.user_id, &a.action, &a.subject, json!(a), ts)?;
        Ok(json!({"ok":true}))
    })?;
    drop(c);
    match a.action.as_str() {
        "mark_account" => {
            let kind = a.kind.as_deref().unwrap_or_default();
            panel::mark(&s, &a.subject, share, kind, a.reason.trim()).await?;
        }
        "dismiss_account_event" => {
            let id = a.subject.parse().unwrap_or_default();
            let store = s.metrics.store();
            if !store.dismiss_account_event(id, Some(now())).await? {
                return Err(invalid("unknown account event"));
            }
            s.metrics.review_buyers(now()).await?;
        }
        _ => {}
    }
    Ok(Json(response))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_tariff_blocks_only_publishing_or_editing_that_model() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let c = crate::test_support::database().unwrap();
        c.execute("INSERT INTO token_market_products VALUES('astra','absent',1,json_object('codex_oauth',null),1)",[]).unwrap();
        let product = supply::products(&c).unwrap().pop().unwrap();
        let check = |next: &Product, old: Option<&Product>| {
            check_product_price(&c, &store, next, old, 1800000000000)
        };
        assert!(supply::terms(&c, &store, &product, 1800000000000).is_err());
        check(&product, Some(&product)).unwrap();
        let mut other = product.clone();
        other.rates.insert("unrelated".into(), 200000);
        check(&other, Some(&product)).unwrap();
        other.rates.insert("codex_oauth".into(), 200000);
        // The supplier's shared discount moved, not this model's own row.
        check(&other, Some(&product)).unwrap();
        other.sources.insert("codex_oauth".into(), Some(200000));
        assert!(check(&other, Some(&product)).is_err());
        let mut rekeyed = product.clone();
        rekeyed.price_key = "also-absent".into();
        assert!(check(&rekeyed, Some(&product)).is_err());
        let mut closed = product.clone();
        closed.enabled = false;
        check(&closed, Some(&product)).unwrap();
        for old in [None, Some(&closed)] {
            let err = check(&product, old).unwrap_err();
            assert!(
                matches!(err, AppError::Coded { code: "market_price_unavailable",message,details,.. }
                if message.contains("astra") && details["model"]=="astra")
            );
        }
    }

    #[test]
    fn client_sale_uses_only_live_selected_prices_and_respects_pauses() {
        let ready = json!({"authorized":true,"selected":true,"matched":true,"reason":"busy","coefficientPpm":100000,"outputCost":"100000"});
        let other =
            json!({"authorized":true,"selected":false,"reason":"eligible","coefficientPpm":10000});
        let rows = [&ready, &other];
        let sale = sale_summary(&rows, true);
        assert_eq!(sale["status"], "active");
        assert_eq!(sale["coefficientPpm"], 100000);
        assert_eq!(sale_summary(&rows, false)["status"], "paused");
        let offline = json!({"authorized":true,"selected":true,"matched":false,"reason":"offline","coefficientPpm":100000,"outputCost":"100000"});
        let sale = sale_summary(&[&offline, &other], true);
        assert_eq!(sale["status"], "unavailable");
        assert_eq!(sale["blockedReason"], "offline");
        assert_eq!(sale_summary(&[&offline], false)["status"], "paused");
        let stopped = json!({"authorized":false,"stopped":true,"reason":"stopped"});
        assert_eq!(sale_summary(&[&stopped], true)["status"], "paused");
        let free = json!({"eligible":true,"reason":"eligible"});
        assert_eq!(sale_summary(&[&free], true)["canList"], true);
        assert_eq!(sale_summary(&[&free], false)["canList"], false);
    }

    #[test]
    fn client_picker_covers_every_family_and_respects_metering() {
        let catalog = supplier_catalog();
        let eligible = routes::available();
        for id in eligible.keys() {
            assert!(catalog.contains(id.as_str()), "{id}");
        }
        for id in [
            "claude_oauth",
            "devin_oauth",
            "codebuddy_oauth",
            "workbuddy_oauth",
            "muse_web",
        ] {
            assert!(catalog.contains(id), "{id}");
            assert!(eligible.contains_key(id));
        }
        for id in [
            "deepseek_account",
            "gemini_cli",
            "cursor_oauth",
            "agy_oauth",
            "custom_http",
        ] {
            assert!(!catalog.contains(id), "{id}");
        }
        let mut settings: Settings = serde_json::from_value(json!({
            "enabled": false, "revision": 1, "rightsConfirmed": false, "products": [], "apiRules": eligible,
            "suppliers": eligible.keys().map(|id| (id, 100000)).collect::<BTreeMap<_,_>>()
        }))
        .unwrap();
        let empty = BTreeMap::new();
        validate(&settings).unwrap();
        validate_suppliers(&settings, &empty, &[]).unwrap();
        settings.api_rules.remove("claude_oauth");
        assert!(validate_suppliers(&settings, &empty, &[]).is_err());
        validate_suppliers(&settings, &settings.suppliers, &[]).unwrap();
        settings.api_rules = eligible;
        settings.products.push(
            serde_json::from_value(json!({
                "model": "m", "priceKey": "m", "enabled": true,
                "sources": {"codex_oauth": null, "router_verified": null}
            }))
            .unwrap(),
        );
        validate_suppliers(&settings, &empty, &[]).unwrap();
        settings.suppliers.insert("cursor_oauth".into(), 100000);
        assert!(validate_suppliers(&settings, &empty, &[]).is_err());
        settings
            .api_rules
            .insert("cursor_oauth".into(), [Api::Chat].into());
        assert!(validate_suppliers(&settings, &empty, &[]).is_err());
        settings.api_rules.remove("cursor_oauth");
        settings.products[0]
            .sources
            .insert("cursor_oauth".into(), None);
        assert!(validate_suppliers(&settings, &empty, &[]).is_err());
        let old = settings.products.clone();
        validate_suppliers(&settings, &settings.suppliers, &old).unwrap();
        settings.products[0].model = "other".into();
        assert!(validate_suppliers(&settings, &settings.suppliers, &old).is_err());
        settings.products.clear();
        settings.suppliers.insert("unknown".into(), 100000);
        assert!(validate_suppliers(&settings, &empty, &[]).is_err());
        validate_suppliers(&settings, &settings.suppliers, &[]).unwrap();
    }

    #[test]
    fn preview_is_required_even_if_an_edit_also_switches_the_market() {
        let c = crate::test_support::database().unwrap();
        let rates = supply::suppliers(&c).unwrap();
        let current = supply::products(&c).unwrap();
        let mut cfg: Settings = serde_json::from_value(json!({
            "enabled": true, "revision": 1, "rightsConfirmed": true, "products": current,
            "apiRules": saved_rules(&c,&rates).unwrap(), "suppliers": rates
        }))
        .unwrap();
        c.execute("UPDATE token_market_settings SET enabled=0", [])
            .unwrap();
        assert!(only_switch(&c, &cfg, &current, &rates).unwrap());
        cfg.suppliers.insert("other".into(), 100000);
        assert!(!only_switch(&c, &cfg, &current, &rates).unwrap());
        cfg.suppliers = rates.clone();
        cfg.api_rules.insert("other".into(), Default::default());
        assert!(!only_switch(&c, &cfg, &current, &rates).unwrap());
    }
    #[test]
    fn hourly_windows_keep_busy_and_missing_samples_separate() {
        let c = crate::test_support::database().unwrap();
        let ts = now();
        let m = ts / 60000;
        c.execute("INSERT INTO token_market_availability VALUES(?1,'m','s',0,1,'responses'),(?2,'m','s',1,1,'responses'),(?3,'m','s',0,0,'responses'),(?4,'m','s',0,1,'responses')",params![m,m-1,m-2,m-60]).unwrap();
        let h = hours(&c, "m", "s", Api::Responses, ts).unwrap();
        assert!(h[0].is_none());
        let busy = h[22].as_ref().unwrap();
        assert_eq!((busy.ready, busy.busy, busy.samples), (0, 1, 1));
        let mixed = h[23].as_ref().unwrap();
        assert_eq!((mixed.ready, mixed.busy, mixed.samples), (1, 1, 3));
        c.execute("WITH RECURSIVE minutes(t) AS (SELECT ?1-1439 UNION ALL SELECT t+1 FROM minutes WHERE t<?1)
            INSERT INTO token_market_availability SELECT t,'m','busy',0,1,'responses' FROM minutes",params![m]).unwrap();
        let full = hours(&c, "m", "busy", Api::Responses, ts).unwrap();
        assert_eq!(full.len(), 24);
        assert!(full.iter().all(|h| {
            h.as_ref()
                .is_some_and(|h| h.samples == 60 && h.busy == 60 && h.ready == 0)
        }));
    }
}
