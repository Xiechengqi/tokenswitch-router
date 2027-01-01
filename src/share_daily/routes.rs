//! `/v1/share-daily`. Buyers and sellers reach only their own objects; an
//! object of someone else answers like one that does not exist.
use super::*;
use crate::{
    ServerState, market_providers::public_seller_profiles, models::AuthSession,
    store::share_value_quotas::owner_prices::EffectivePrices,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, header},
    response::Response,
    routing::{get, post, put},
};
use serde::Deserialize;

pub(crate) fn router() -> Router<ServerState> {
    Router::new()
        .merge(Share.routes())
        .route(
            "/v1/installations/market-sales",
            get(market_sales).layer(axum::middleware::map_response(private)),
        )
        .route("/v1/share-daily/catalog", get(catalog))
        .route(
            "/v1/share-daily/me/usual",
            get(usual).layer(axum::middleware::map_response(private)),
        )
        .route("/v1/share-daily/quotes", post(quote))
        .route("/v1/share-daily/subscriptions", post(purchase))
        .route("/v1/share-daily/trials", post(trial))
        .route(
            "/v1/share-daily/me/subscriptions",
            get(mine).layer(axum::middleware::map_response(private)),
        )
        .route(
            "/v1/share-daily/me/subscriptions/:id",
            get(detail).layer(axum::middleware::map_response(private)),
        )
        .route(
            "/v1/share-daily/me/subscriptions/:id/calls",
            get(calls).layer(axum::middleware::map_response(private)),
        )
        .route(
            "/v1/share-daily/me/subscriptions/:id/usage",
            get(day_usage).layer(axum::middleware::map_response(private)),
        )
        .route(
            "/v1/share-daily/me/subscriptions/:id/expansion-quotes",
            post(expansion_quote),
        )
        .route(
            "/v1/share-daily/me/subscriptions/:id/expansions",
            post(expand),
        )
        .route("/v1/share-daily/me/subscriptions/:id/next", put(next))
        .route(
            "/v1/share-daily/me/subscriptions/:id/overflow",
            put(overflow),
        )
        .route(
            "/v1/share-daily/me/subscriptions/:id/confirm-renewal",
            post(confirm),
        )
        .route("/v1/share-daily/me/subscriptions/:id/exit", post(exit))
        .route(
            "/v1/share-daily/me/subscriptions/:id/cancel-start",
            post(cancel_start),
        )
        .route(
            "/v1/share-daily/me/subscriptions/:id/switch-quotes",
            post(switch_quote),
        )
        .route("/v1/share-daily/me/subscriptions/:id/switch", post(switch))
        .route("/v1/share-daily/me/subscriptions/:id/claims", post(claim))
        .route(
            "/v1/share-daily/me/subscriptions/:id/decline-renewal",
            put(decline),
        )
        .route("/v1/share-daily/pools", get(pool_list))
        .route("/v1/share-daily/pools/:id/quotes", post(pool_quote))
        .route("/v1/share-daily/pools/:id/join", post(pool_join))
        .route("/v1/share-daily/pools/:id/leave", post(pool_leave))
        .route("/v1/share-daily/me/pools", post(pool_create))
        .route("/v1/share-daily/me/pools/:id/cancel", post(pool_cancel))
        .route("/v1/share-daily/me/pools/:id/bind", post(pool_bind))
        .route("/v1/share-daily/me/candidates", get(candidates))
        .route(
            "/v1/share-daily/me/spare",
            get(spare).layer(axum::middleware::map_response(private)),
        )
        .route("/v1/share-daily/me/offers", get(selling).post(create))
        .route(
            "/v1/share-daily/me/offers/:id",
            get(selling_detail).patch(update),
        )
        .route("/v1/share-daily/me/offers/:id/:action", post(status))
        .route("/v1/admin/share-daily", get(admin))
        .route("/v1/admin/share-daily/policy", put(set_policy))
        .route("/v1/admin/share-daily/subscriptions/:id", get(evidence))
        .route("/v1/admin/share-daily/claims/:id/resolve", post(resolve))
        .route(
            "/v1/admin/share-daily/private-use/:id/decide",
            post(decide_private_use),
        )
}

type Answer = Result<Json<Value>>;

pub(super) async fn private(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
    response
}

pub(super) async fn session(state: &ServerState, headers: &HeaderMap) -> Result<AuthSession> {
    crate::api::resolve_router_session(state, headers)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))
}

fn buyer(session: &AuthSession) -> orders::Buyer {
    orders::Buyer {
        id: session.user_id.clone(),
        email: session.email.trim().to_ascii_lowercase(),
    }
}

/// One write, then the queue is asked to deliver what it left for the Client.
async fn write<T>(state: &ServerState, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let value = {
        let c = state.store.conn.lock().await;
        atomic(&c, f)?
    };
    crate::share_market::daily::deliver(state).await;
    Ok(value)
}

/// An answer that may show daily products: says which custom sources were checked.
fn shown(state: &ServerState, c: &Connection, mut view: Value) -> Answer {
    source::attach(c, &state.store.market_email, &mut view, now())?;
    Ok(Json(view))
}

async fn subscription(state: &ServerState, user: &str, id: &str) -> Answer {
    let c = state.store.conn.lock().await;
    shown(state, &c, views::buyer_detail(&c, user, id, now())?)
}

impl views::SellerPage {
    // Enrich GET responses only. Look up current names and visibility even
    // when the anonymous shop reuses a cached page.
    async fn with_profiles(mut self, state: &ServerState) -> Value {
        let profiles =
            public_seller_profiles(state, self.sellers.values().map(String::as_str)).await;
        let attach = |item: &mut Value| {
            if let Some(seller) = item["id"].as_str().and_then(|id| self.sellers.get(id))
                && let Some(profile) = profiles.get(seller)
            {
                let target = if item["seller"].is_object() {
                    &mut item["seller"]
                } else {
                    item
                };
                target["sellerProfile"] = json!(profile);
            }
        };
        if let Some(items) = self.view.get_mut("items").and_then(Value::as_array_mut) {
            items.iter_mut().for_each(attach);
        } else {
            attach(&mut self.view);
        }
        self.view
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CatalogQuery {
    daily: Option<i64>,
    provider: Option<String>,
}

async fn catalog(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<CatalogQuery>,
) -> Answer {
    let session = crate::api::resolve_router_session(&state, &headers).await?;
    let wanted = query.daily.unwrap_or(30);
    if !(STEP_USD..=100_000).contains(&wanted) || wanted % STEP_USD != 0 {
        return Err(invalid(
            "DAILY_QUOTA_INVALID",
            "Daily quota must be a multiple of $5",
            json!({"stepUsd": STEP_USD}),
        ));
    }
    let provider = query.provider.filter(|p| !p.is_empty());
    Ok(Json(
        catalog_page(&state, session.as_ref().map(buyer), wanted, provider).await?,
    ))
}

pub(super) async fn catalog_page(
    state: &ServerState,
    who: Option<orders::Buyer>,
    wanted: i64,
    provider: Option<String>,
) -> Result<Value> {
    let store = &state.store;
    let slot = if who.is_none() {
        let mut cache = store.share_daily_catalog.lock().await;
        cache.retain(|_, cell| match cell.get() {
            Some((at, _)) => at.elapsed() < std::time::Duration::from_secs(5),
            None => std::sync::Arc::strong_count(cell) > 1,
        });
        Some(cache.entry((wanted, provider.clone())).or_default().clone())
    } else {
        None
    };
    let cache = store.clone();
    let build = || {
        store.read(move |c| {
            let ts = now();
            let hourly = guidance::cached(&cache, ts);
            let mut models = guidance::Capabilities::new();
            let mut page = views::catalog_with_models(
                c,
                who.as_ref(),
                wanted,
                provider.as_deref(),
                ts,
                (!hourly.is_empty()).then_some(&mut models),
            )?;
            for item in page.view["items"].as_array_mut().into_iter().flatten() {
                if let Some(name) = item["shareName"].as_str().filter(|name| name.contains('@')) {
                    item["shareName"] = json!(crate::market_providers::public_share_name(
                        item["id"].as_str().unwrap_or_default(),
                        name,
                    ));
                }
            }
            source::attach(c, &cache.market_email, &mut page.view, now())?;
            guidance::attach(&mut page.view, hourly, models);
            Ok(page)
        })
    };
    let Some(slot) = slot else {
        return Ok(build().await?.with_profiles(state).await);
    };
    let (_, view) = slot
        .get_or_try_init(|| async {
            let value = build().await?;
            Ok::<_, AppError>((std::time::Instant::now(), value))
        })
        .await?;
    Ok(view.clone().with_profiles(state).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Start {
    Now,
    Next,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QuoteInput {
    offer_id: String,
    daily_usd: i64,
    start: Option<Start>,
    days: Option<i64>,
}

async fn quote(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<QuoteInput>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    let c = state.store.conn.lock().await;
    let quote = atomic(&c, |c| {
        orders::quote(
            c,
            &who,
            &input.offer_id,
            input.daily_usd,
            input.days.unwrap_or(PERIOD_DAYS),
            matches!(input.start, Some(Start::Next)),
            now(),
        )
    })?;
    shown(&state, &c, json!(quote))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Order {
    quote_id: String,
    request_key: String,
}

async fn purchase(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<Order>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    let id = write(&state, |c| {
        orders::purchase(c, &who, &input.quote_id, &input.request_key, now())
    })
    .await?;
    subscription(&state, &who.id, &id).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TrialInput {
    offer_id: String,
}

async fn trial(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<TrialInput>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    let id = write(&state, |c| orders::trial(c, &who, &input.offer_id, now())).await?;
    subscription(&state, &who.id, &id).await
}

async fn usual(State(state): State<ServerState>, headers: HeaderMap) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    let prices = state.store.pricing_catalog();
    let view = guidance::usual(&state.store.conn, &prices, &who, now())
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "daily quota history unavailable");
            json!({})
        });
    Ok(Json(view))
}

async fn mine(State(state): State<ServerState>, headers: HeaderMap) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    let market = state.store.market_email.clone();
    let page = state
        .store
        .read(move |c| {
            let mut page = views::mine_page(c, &who, now())?;
            source::attach(c, &market, &mut page.view, now())?;
            Ok(page)
        })
        .await?;
    Ok(Json(page.with_profiles(&state).await))
}

async fn detail(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    let who = session(&state, &headers).await?;
    let page = {
        let c = state.store.conn.lock().await;
        let mut page = views::buyer_page(&c, &who.user_id, &id, now())?;
        source::attach(&c, &state.store.market_email, &mut page.view, now())?;
        page
    };
    Ok(Json(page.with_profiles(&state).await))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CallsQuery {
    /// Left out by the first request, which only asks for the server's clock.
    since_ms: Option<i64>,
}

async fn calls(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<CallsQuery>,
) -> Answer {
    let who = session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    let ts = now();
    let since = query.since_ms.unwrap_or(ts);
    Ok(Json(views::calls(&c, &who.user_id, &id, since, ts)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DayQuery {
    day: i64,
}

async fn day_usage(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<DayQuery>,
) -> Answer {
    let who = crate::api::resolve_router_session(&state, &headers).await?;
    let day = {
        let c = state.store.conn.lock().await;
        breakdown::Day::read(
            &c,
            who.as_ref().map(|u| u.user_id.as_str()),
            &id,
            query.day,
            now(),
            i64::from(state.config.request_log_retention_days),
        )?
    };
    if day.expired {
        return Ok(Json(day.expired_view()));
    }
    let book = state.store.price_book(&day.sub.installation).await?;
    let c = state.store.conn.lock().await;
    Ok(Json(day.view_for(&c, |supplier, model, at| {
        book.for_supplier(supplier, model, at)
    })?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExpansionInput {
    to_daily_usd: i64,
}

async fn expansion_quote(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ExpansionInput>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    let c = state.store.conn.lock().await;
    let quote = atomic(&c, |c| {
        orders::expansion_quote(c, &who, &id, input.to_daily_usd, now())
    })?;
    shown(&state, &c, json!(quote))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExpansionOrder {
    quote_id: String,
    request_key: String,
    next_period_days: Option<i64>,
}

async fn expand(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ExpansionOrder>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    write(&state, |c| {
        orders::expand(
            c,
            &who,
            &id,
            &input.quote_id,
            &input.request_key,
            input.next_period_days,
            now(),
        )
    })
    .await?;
    subscription(&state, &who.id, &id).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NextInput {
    daily_usd: i64,
    days: Option<i64>,
    revision: i64,
}

async fn overflow(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<crate::token_market::overflow::Setting>,
) -> Answer {
    use crate::market_finance_auth as auth;
    let who = auth::write_session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    atomic(&c, |c| {
        let ts = now();
        auth::require_live_session_tx(c, &who, &time(ts)?)?;
        let s = views::buyer_sub(c, &who.user_id, &id)?;
        if !s.can_continue(ts) {
            return Err(missing("active daily subscription"));
        }
        crate::token_market::overflow::configure_tx(
            c,
            &state.store.token_market_keys,
            &s.buyer,
            &id,
            s.overflow_key.as_deref(),
            input,
            ts,
        )
    })?;
    shown(
        &state,
        &c,
        views::buyer_detail(&c, &who.user_id, &id, now())?,
    )
}

async fn next(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<NextInput>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    write(&state, |c| {
        orders::set_next(
            c,
            &who,
            &id,
            input.daily_usd,
            input.days,
            input.revision,
            now(),
        )
    })
    .await?;
    subscription(&state, &who.id, &id).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConfirmInput {
    days: Option<i64>,
    revision: Option<i64>,
    rate_milli: i64,
    #[serde(default)]
    changes: Vec<content::Change>,
}

async fn confirm(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ConfirmInput>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    write(&state, |c| {
        orders::confirm_renewal(
            c,
            &who,
            &id,
            input.rate_milli,
            &input.changes,
            input.days.zip(input.revision),
            now(),
        )
    })
    .await?;
    subscription(&state, &who.id, &id).await
}

async fn cancel_start(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    write(&state, |c| starts::cancel(c, &who, &id, now())).await?;
    subscription(&state, &who.id, &id).await
}

async fn exit(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    write(&state, |c| settle::exit(c, &who, &id, now())).await?;
    subscription(&state, &who.id, &id).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SwitchInput {
    days: Option<i64>,
    offer_id: String,
    daily_usd: i64,
}

async fn switch_quote(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<SwitchInput>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    let c = state.store.conn.lock().await;
    let quote = switch::quote(
        &c,
        &who,
        &id,
        &input.offer_id,
        input.daily_usd,
        input.days,
        now(),
    )?;
    shown(&state, &c, json!(quote))
}

/// Answers with the new subscription.
async fn switch(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Order>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    let new = write(&state, |c| {
        switch::order(c, &who, &id, &input.quote_id, &input.request_key, now())
    })
    .await?;
    subscription(&state, &who.id, &new).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ClaimInput {
    day: i64,
    #[serde(default = "market_claims::other")]
    problem: String,
    #[serde(default)]
    reason: String,
}

async fn claim(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ClaimInput>,
) -> Answer {
    use crate::market_finance_auth as auth;
    let who = auth::write_session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    atomic(&c, |c| {
        let ts = now();
        auth::require_live_session_tx(c, &who, &time(ts)?)?;
        claims::open(
            c,
            &buyer(&who),
            &id,
            input.day,
            &input.problem,
            &input.reason,
            ts,
        )
    })?;
    shown(
        &state,
        &c,
        views::buyer_detail(&c, &who.user_id, &id, now())?,
    )
}

pub(super) fn seller(session: &AuthSession) -> offers::Seller {
    offers::Seller {
        id: session.user_id.clone(),
        email: session.email.trim().to_ascii_lowercase(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeclineInput {
    declined: bool,
}

async fn decline(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<DeclineInput>,
) -> Answer {
    let who = session(&state, &headers).await?;
    write(&state, |c| {
        renewal::decline(c, &who.user_id, &id, input.declined, now())
    })
    .await?;
    Ok(Json(json!({"ok": true, "declined": input.declined})))
}

/// Models with a platform price. A Share whose models are unknown, because it
/// passes everything through, is judged request by request instead.
fn priced(
    prices: &EffectivePrices,
    catalog: &crate::model_price_catalog::PricingCatalog,
    candidate: &mut views::Candidate,
) -> Vec<String> {
    let models: Vec<_> = candidate
        .models
        .iter()
        .filter(|model| match candidate.supplier.as_deref() {
            Some(s) => {
                catalog
                    .supplier_price(s, model, chrono::Utc::now().timestamp())
                    .is_some()
                    || prices.platform_mapping(model)
            }
            None => matches!(prices.resolve(model), Some((_, false))),
        })
        .cloned()
        .collect();
    if models.is_empty()
        && !candidate.models.is_empty()
        && candidate.view["blockedReason"].is_null()
    {
        candidate.view["blockedReason"] = json!("no_priced_model");
    }
    models
}

fn page_pricing<'a>(
    c: &'a Connection,
    state: &ServerState,
) -> impl FnMut(&mut views::Candidate) -> Result<Vec<String>> + use<'a> {
    let catalog = state.store.pricing_catalog();
    let mut clients = std::collections::HashMap::new();
    move |item| {
        let prices = match clients.entry(item.installation.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(EffectivePrices::read(c, &item.installation, &catalog)?)
            }
        };
        Ok(priced(prices, &catalog, item))
    }
}

async fn candidates(State(state): State<ServerState>, headers: HeaderMap) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    state
        .store
        .clone()
        .read(move |c| {
            let (policy, ts) = (policy(c)?, now());
            let accounts = spare::accounts(c, &who, &state.store.subscription_usage, &policy, ts)?;
            let found = views::candidates(c, &who.email, None, ts)?;
            let mut prices = page_pricing(c, &state);
            // Added here and not in the view, which also feeds what Clients get.
            let spares: std::collections::HashMap<&str, spare::Spare> = accounts
                .iter()
                .flat_map(|a| a.shares.iter().map(|id| (id.as_str(), a.spare)))
                .filter_map(|(id, spare)| Some((id, spare?)))
                .collect();
            let mut items = Vec::new();
            for mut candidate in found {
                candidate.view["spare"] = json!(spares.get(candidate.share.as_str()));
                candidate.view["pricedModels"] = json!(prices(&mut candidate)?);
                candidate.view["models"] = json!(candidate.models);
                items.push(candidate.view);
            }
            shown(&state, c, json!({"policy": policy, "items": items}))
        })
        .await
}

/// How many of the owner's accounts could sell something today, and what they
/// leave unused together. Accounts with a listing are left out.
async fn spare(State(state): State<ServerState>, headers: HeaderMap) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    state
        .store
        .clone()
        .read(move |c| {
            let ts = now();
            let policy = policy(c)?;
            let mut idle = Vec::new();
            if policy.sales_enabled {
                for account in
                    spare::accounts(c, &who, &state.store.subscription_usage, &policy, ts)?
                {
                    let Some(spare) = account
                        .spare
                        .filter(|s| s.suggest_daily_usd > 0 && !account.listed)
                    else {
                        continue;
                    };
                    let mut shares = Vec::new();
                    for id in account.shares {
                        shares.extend(
                            views::candidate(c, id, false, ts)?
                                .filter(|found| found.view["blockedReason"].is_null()),
                        );
                    }
                    idle.push((spare, shares));
                }
            }
            let mut prices = page_pricing(c, &state);
            let (mut accounts, mut daily) = (0, 0i64);
            let mut most: Option<(i64, String)> = None;
            for (spare, shares) in idle {
                for mut found in shares {
                    prices(&mut found)?;
                    if found.view["blockedReason"].is_null() {
                        let usd = spare.spare_daily_usd;
                        accounts += 1;
                        daily = daily.saturating_add(usd);
                        if most.as_ref().is_none_or(|(best, _)| usd > *best) {
                            most = Some((usd, found.share));
                        }
                        break;
                    }
                }
            }
            Ok(Json(json!({
                "accounts": accounts,
                "dailyUsd": daily,
                "shareId": most.map(|(_, share)| share),
            })))
        })
        .await
}

async fn market_sales(
    State(state): State<ServerState>,
    Query(query): Query<crate::models::SignedInstallationQuery>,
) -> Answer {
    let owner = {
        let c = state.store.conn.lock().await;
        let installation =
            crate::store::signed_installation(&c, &query, "get_installation_market_sales")?;
        let owner = crate::store::verified_installation_owner_email(&installation)?;
        crate::online_client_market::share_owner(&c, &query.installation_id, &owner)?
    };
    let id = &query.installation_id;
    let mut tokens = crate::token_market::control::installation_sales(&state, id, &owner).await?;
    let mut items = serde_json::Map::new();
    if !tokens.is_empty() {
        let prices = state.store.installation_effective_prices(id).await?;
        let c = state.store.conn.lock().await;
        let policy = policy(&c)?;
        for mut candidate in views::candidates(&c, &owner, Some(id), now())? {
            if let Some(token) = tokens.remove(&candidate.share) {
                priced(&prices, &state.store.pricing_catalog(), &mut candidate);
                let mut sale = views::client_sale(&c, &candidate, &policy)?;
                sale["token"] = token;
                items.insert(candidate.share, sale);
            }
        }
    }
    Ok(Json(json!({"items": items})))
}

fn show_listings(state: &ServerState, c: &Connection, mut view: Value) -> Answer {
    let ts = now();
    let items = match view.get_mut("items") {
        Some(Value::Array(items)) => items.as_mut_slice(),
        _ => std::slice::from_mut(&mut view),
    };
    for item in items {
        if item["status"] != "closed"
            && let Some(id) = item["shareId"].as_str()
            && let Some(at) = crate::store::market_restore_by_tx(c, &state.config, id, ts)?
        {
            item["restoreByMs"] = json!(at);
        }
    }
    shown(state, c, view)
}

async fn selling(State(state): State<ServerState>, headers: HeaderMap) -> Answer {
    let who = session(&state, &headers).await?;
    let seller = who.user_id.clone();
    let reader = state.clone();
    let mut response = state
        .store
        .read(move |c| show_listings(&reader, c, views::selling(c, &who.user_id, now())?))
        .await?;
    if let Some(profile) = public_seller_profiles(&state, [seller.as_str()])
        .await
        .get(&seller)
    {
        response.0["sellerProfile"] = json!(profile);
    }
    Ok(response)
}

async fn offer_detail(state: &ServerState, who: &AuthSession, id: &str) -> Answer {
    let c = state.store.conn.lock().await;
    let o = offers::owned(&c, &who.user_id, id)?;
    show_listings(state, &c, views::selling_offer(&c, &o, now())?)
}

async fn selling_detail(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    let who = session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    let o = offers::owned(&c, &who.user_id, &id)?;
    show_listings(&state, &c, views::selling_detail(&c, &o, now())?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateInput {
    share_id: String,
    terms: offers::Terms,
}

/// Prices are looked up outside the database lock.
async fn require_priced(state: &ServerState, who: &AuthSession, share: &str) -> Result<()> {
    let mut found = {
        let c = state.store.conn.lock().await;
        views::candidates(&c, &who.email, None, now())?
            .into_iter()
            .find(|candidate| candidate.share == share)
            .ok_or_else(|| missing("Share"))?
    };
    if found.models.is_empty() {
        return Ok(());
    }
    let prices = state
        .store
        .installation_effective_prices(&found.installation)
        .await?;
    if priced(&prices, &state.store.pricing_catalog(), &mut found).is_empty() {
        return Err(conflict(
            "DAILY_NO_PRICED_MODEL",
            "None of this Share's models has a platform price",
            json!({"models": found.models}),
        ));
    }
    Ok(())
}

async fn create(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<CreateInput>,
) -> Answer {
    let who = session(&state, &headers).await?;
    // Nothing of a whole Share is metered against a quota.
    if !input.terms.whole {
        require_priced(&state, &who, &input.share_id).await?;
    }
    let id = write(&state, |c| {
        offers::create(c, &seller(&who), &input.share_id, &input.terms, now())
    })
    .await?;
    offer_detail(&state, &who, &id).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateInput {
    terms: offers::Terms,
    revision: i64,
}

async fn update(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<UpdateInput>,
) -> Answer {
    let who = session(&state, &headers).await?;
    write(&state, |c| {
        offers::update(c, &who.user_id, &id, &input.terms, input.revision, now())
    })
    .await?;
    offer_detail(&state, &who, &id).await
}

async fn status(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
) -> Answer {
    let to = match action.as_str() {
        "pause" => "paused",
        "resume" => "active",
        "close" => "closed",
        _ => return Err(missing("action")),
    };
    let who = session(&state, &headers).await?;
    write(&state, |c| {
        offers::set_status(c, &who.user_id, &id, to, now())
    })
    .await?;
    offer_detail(&state, &who, &id).await
}

async fn pool(state: &ServerState, who: &AuthSession, id: &str) -> Answer {
    let c = state.store.conn.lock().await;
    Ok(Json(pools::one(&c, &buyer(who), id)?))
}

async fn pool_list(State(state): State<ServerState>, headers: HeaderMap) -> Answer {
    let session = crate::api::resolve_router_session(&state, &headers).await?;
    let page = state
        .store
        .read(move |c| pools::list_page(c, session.as_ref().map(buyer).as_ref(), now()))
        .await?;
    Ok(Json(page.with_profiles(&state).await))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PoolQuoteInput {
    daily_usd: i64,
}

async fn pool_quote(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<PoolQuoteInput>,
) -> Answer {
    let who = buyer(&session(&state, &headers).await?);
    let c = state.store.conn.lock().await;
    Ok(Json(pools::quote(&c, &who, &id, input.daily_usd, now())?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PoolJoinInput {
    daily_usd: i64,
    request_key: String,
}

async fn pool_join(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<PoolJoinInput>,
) -> Answer {
    let who = session(&state, &headers).await?;
    write(&state, |c| {
        pools::join(
            c,
            &buyer(&who),
            &id,
            input.daily_usd,
            &input.request_key,
            now(),
        )
    })
    .await?;
    pool(&state, &who, &id).await
}

async fn pool_leave(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    let who = session(&state, &headers).await?;
    write(&state, |c| pools::leave(c, &buyer(&who), &id, now())).await?;
    pool(&state, &who, &id).await
}

async fn pool_create(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<pools::Input>,
) -> Answer {
    let who = session(&state, &headers).await?;
    let id = write(&state, |c| pools::create(c, &seller(&who), &input, now())).await?;
    pool(&state, &who, &id).await
}

async fn pool_cancel(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    let who = session(&state, &headers).await?;
    write(&state, |c| pools::cancel(c, &who.user_id, &id, now())).await?;
    pool(&state, &who, &id).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PoolBindInput {
    share_id: String,
    allow_web_search: Option<bool>,
}

async fn pool_bind(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<PoolBindInput>,
) -> Answer {
    let who = session(&state, &headers).await?;
    require_priced(&state, &who, &input.share_id).await?;
    write(&state, |c| {
        pools::bind(
            c,
            &seller(&who),
            &id,
            &input.share_id,
            input.allow_web_search,
            now(),
        )
    })
    .await?;
    pool(&state, &who, &id).await
}

async fn admin(State(state): State<ServerState>, headers: HeaderMap) -> Answer {
    crate::api::require_admin_session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    Ok(Json(views::admin(&c)?))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct PolicyInput {
    pub version: i64,
    pub sales_enabled: bool,
    pub min_daily_usd: i64,
    pub max_buyers: i64,
    pub max_parallel: i64,
    pub outage_minutes: i64,
    pub outage_failures: i64,
    pub trial_usd_micros: i64,
    pub trial_hours: i64,
}

pub(super) fn save_policy(c: &Connection, admin: &str, p: &PolicyInput, ts: i64) -> Result<()> {
    let sound = p.min_daily_usd >= STEP_USD
        && p.min_daily_usd % STEP_USD == 0
        && p.min_daily_usd <= 1000
        && (1..=100).contains(&p.max_buyers)
        && (4..=10).contains(&p.max_parallel)
        && (1..=60).contains(&p.outage_minutes)
        && (1..=100).contains(&p.outage_failures)
        && (10_000..=100_000_000).contains(&p.trial_usd_micros)
        && (1..=168).contains(&p.trial_hours);
    if !sound {
        return Err(invalid(
            "DAILY_POLICY_INVALID",
            "A setting is outside its allowed range",
            json!({}),
        ));
    }
    let changed = c.execute(
        "UPDATE share_daily_policy SET version=version+1,sales_enabled=?2,min_daily_usd=?3,max_buyers=?4,max_parallel=?5,
         outage_minutes=?6,outage_failures=?7,trial_usd_micros=?8,trial_hours=?9,updated_ms=?10 WHERE id=1 AND version=?1",
        params![
            p.version,
            p.sales_enabled,
            p.min_daily_usd,
            p.max_buyers,
            p.max_parallel,
            p.outage_minutes,
            p.outage_failures,
            p.trial_usd_micros,
            p.trial_hours,
            ts
        ],
    )?;
    if changed != 1 {
        return Err(conflict(
            "DAILY_REVISION_CHANGED",
            "The settings changed; reload and retry",
            json!({"version": policy(c)?.version}),
        ));
    }
    event(c, "policy", admin, "policy_updated", json!(policy(c)?), ts)
}

async fn set_policy(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<PolicyInput>,
) -> Answer {
    let who = crate::api::require_admin_session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    atomic(&c, |c| save_policy(c, &who.user_id, &input, now()))?;
    Ok(Json(json!(policy(&c)?)))
}

async fn evidence(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    crate::api::require_admin_session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    shown(&state, &c, views::evidence(&c, &id, now())?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResolveInput {
    response: String,
    refund: bool,
    #[serde(default)]
    note: String,
}

async fn resolve(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ResolveInput>,
) -> Answer {
    use crate::market_finance_auth as auth;
    let who = auth::write_admin_session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    atomic(&c, |c| {
        let ts = now();
        auth::require_live_session_tx(c, &who, &time(ts)?)?;
        claims::resolve(
            c,
            &who.user_id,
            &id,
            input.refund,
            &input.note,
            &input.response,
            ts,
        )
    })?;
    Ok(Json(views::admin(&c)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PrivateUseInput {
    confirm: bool,
    #[serde(default)]
    note: String,
}

async fn decide_private_use(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<PrivateUseInput>,
) -> Answer {
    let who = crate::api::require_admin_session(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    atomic(&c, |c| {
        whole::decide(c, &who.user_id, &id, input.confirm, &input.note, now())
    })?;
    Ok(Json(views::admin(&c)?))
}
